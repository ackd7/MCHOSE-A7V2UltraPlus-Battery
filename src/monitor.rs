use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::hid::battery::{read_battery, BatteryInfo, ChargeState};
use crate::hid::native::HidSession;
use crate::hid::protocol::{discover, FEATURE_LEN, RID_PUSH};
use crate::logging::app_log;

pub const WM_APP_BATTERY_UPDATED: u32 = 0x8000 + 11;

const CHARGE_STEP_DURATION: Duration = Duration::from_secs(60);
const PUSH_COOLDOWN: Duration = Duration::from_millis(2500);

/// Monotonic-clock charging voltage spike smoother (Bug Fix #5: immune to NTP / wall-clock jumps).
pub struct ChargeSmoother {
    last_displayed: Option<i32>,
    last_state: ChargeState,
    last_step_at: Instant,
}

impl ChargeSmoother {
    pub fn new(now: Instant) -> Self {
        Self {
            last_displayed: None,
            last_state: ChargeState::Discharging,
            last_step_at: now,
        }
    }

    pub fn apply(&mut self, mut reading: BatteryInfo, now: Instant) -> BatteryInfo {
        let raw_pct = reading.raw_percent.clamp(0, 100);
        let entering_charging = self.last_state != ChargeState::Charging;

        let display_pct = match self.last_displayed {
            None => {
                self.last_step_at = now;
                raw_pct
            }
            Some(_) if reading.charge_state == ChargeState::Full => {
                self.last_step_at = now;
                100
            }
            Some(prev_pct) if reading.charge_state == ChargeState::Charging => {
                if raw_pct > prev_pct + 2 {
                    if entering_charging {
                        // Just plugged in: never credit pre-charge idle/sleep time
                        self.last_step_at = now;
                        prev_pct
                    } else {
                        let elapsed = now.saturating_duration_since(self.last_step_at);
                        let allowed_steps =
                            (elapsed.as_secs() / CHARGE_STEP_DURATION.as_secs()) as i32;
                        if allowed_steps > 0 {
                            let next = (prev_pct + allowed_steps).min(raw_pct);
                            let used = (next - prev_pct).max(0) as u64;
                            self.last_step_at = if next >= raw_pct {
                                now
                            } else {
                                (self.last_step_at + CHARGE_STEP_DURATION * (used as u32)).min(now)
                            };
                            next
                        } else {
                            prev_pct
                        }
                    }
                } else if raw_pct < prev_pct {
                    // Prevent downward voltage jitter while charging
                    if entering_charging {
                        self.last_step_at = now;
                    }
                    prev_pct
                } else {
                    if entering_charging || raw_pct != prev_pct {
                        self.last_step_at = now;
                    }
                    raw_pct
                }
            }
            Some(_) => {
                // Discharging: always report true hardware percentage
                self.last_step_at = now;
                raw_pct
            }
        };

        self.last_displayed = Some(display_pct);
        self.last_state = reading.charge_state;
        reading.percent = display_pct;
        reading.raw_percent = raw_pct;
        reading
    }
}

/// Low-battery toast state machine (Bug Fix #7: re-arms immediately on Charging/Full as well as > threshold + 5).
pub struct LowBatteryAlertState {
    pub armed: bool,
}

impl Default for LowBatteryAlertState {
    fn default() -> Self {
        Self { armed: true }
    }
}

impl LowBatteryAlertState {
    pub fn evaluate(&mut self, enabled: bool, info: &BatteryInfo, threshold: i32) -> bool {
        if !info.success {
            return false;
        }
        if info.charging() || info.is_full() {
            self.armed = true;
            return false;
        }
        if info.stale || !(0..=100).contains(&info.percent) {
            return false;
        }
        if info.percent > threshold + 5 {
            self.armed = true;
            return false;
        }
        if enabled && self.armed && info.percent <= threshold {
            self.armed = false;
            return true;
        }
        false
    }
}

struct SharedState {
    interval_sec: u32,
    wake_requested: bool,
    stopping: bool,
    notify_hwnd: isize,
    current: BatteryInfo,
    last_good: Option<BatteryInfo>,
    last_logged_brief: String,
}

pub struct BatteryMonitor {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    busy: Arc<AtomicBool>,
    smoother: Arc<Mutex<ChargeSmoother>>,
    poll_thread: Option<JoinHandle<()>>,
    push_thread: Option<JoinHandle<()>>,
}

impl BatteryMonitor {
    pub fn new(initial_interval_sec: u32, notify_hwnd: HWND) -> Self {
        let shared = Arc::new((
            Mutex::new(SharedState {
                interval_sec: initial_interval_sec.clamp(5, 900),
                wake_requested: true,
                stopping: false,
                notify_hwnd: notify_hwnd.0 as isize,
                current: BatteryInfo::default(),
                last_good: None,
                last_logged_brief: String::new(),
            }),
            Condvar::new(),
        ));
        let busy = Arc::new(AtomicBool::new(false));
        let smoother = Arc::new(Mutex::new(ChargeSmoother::new(Instant::now())));

        let poll_shared = Arc::clone(&shared);
        let poll_busy = Arc::clone(&busy);
        let poll_smoother = Arc::clone(&smoother);
        let poll_thread = thread::Builder::new()
            .name("mchose-battery-poll".into())
            .spawn(move || poll_loop(poll_shared, poll_busy, poll_smoother))
            .ok();

        let push_shared = Arc::clone(&shared);
        let push_thread = thread::Builder::new()
            .name("mchose-report13-push".into())
            .spawn(move || push_listener_loop(push_shared))
            .ok();

        Self {
            shared,
            busy,
            smoother,
            poll_thread,
            push_thread,
        }
    }

    pub fn set_interval(&self, seconds: u32) {
        let next = seconds.clamp(5, 900);
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.interval_sec != next {
            st.interval_sec = next;
            cvar.notify_all();
        }
    }

    pub fn request_refresh(&self) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.wake_requested = true;
        cvar.notify_all();
    }

    pub fn snapshot(&self) -> BatteryInfo {
        let (lock, _) = &*self.shared;
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.current.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.stopping = true;
            cvar.notify_all();
        }
        if let Some(h) = self.poll_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.push_thread.take() {
            let _ = h.join();
        }
        let _ = &self.smoother;
    }
}

impl Drop for BatteryMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn poll_loop(
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    busy: Arc<AtomicBool>,
    smoother: Arc<Mutex<ChargeSmoother>>,
) {
    let (lock, cvar) = &*shared;
    loop {
        let preferred_path = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !st.stopping && !st.wake_requested {
                let wait_dur = Duration::from_secs(st.interval_sec as u64);
                let (guard, timeout) = cvar
                    .wait_timeout(st, wait_dur)
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                if timeout.timed_out() {
                    break;
                }
            }
            if st.stopping {
                return;
            }
            st.wake_requested = false;
            st.current.last_path.clone()
        };

        if busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
            .is_err()
        {
            continue;
        }

        let raw = read_battery(&preferred_path);
        let processed = if raw.success {
            let mut sm = smoother.lock().unwrap_or_else(|e| e.into_inner());
            sm.apply(raw, Instant::now())
        } else {
            raw
        };

        let hwnd_val = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            let effective = if processed.success {
                st.last_good = Some(processed.clone());
                processed.clone()
            } else if let Some(mut last) = st.last_good.clone() {
                last.stale = true;
                last.error = processed.error.clone();
                last.charge_state = ChargeState::Discharging;
                last
            } else {
                processed.clone()
            };

            let brief = format!(
                "ok={} stale={} pct={} rawPct={} chg={:?} mode={:?} err={}",
                processed.success,
                effective.stale,
                effective.percent,
                effective.raw_percent,
                effective.charge_state,
                effective.mode,
                processed.error
            );
            if brief != st.last_logged_brief {
                st.last_logged_brief = brief.clone();
                app_log(&format!("读数: {brief}"));
            }

            st.current = effective;
            st.notify_hwnd
        };

        busy.store(false, Ordering::SeqCst);

        if hwnd_val != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_val as *mut _),
                    WM_APP_BATTERY_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

fn push_listener_loop(shared: Arc<(Mutex<SharedState>, Condvar)>) {
    let (lock, cvar) = &*shared;
    let mut last_sig: i32 = -1;
    let mut last_trigger: Option<Instant> = None;

    let is_stopping = || {
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopping
    };
    let sleep_interruptible = |dur: Duration| -> bool {
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.stopping {
            return true;
        }
        let (guard, _) = cvar
            .wait_timeout(st, dur)
            .unwrap_or_else(|e| e.into_inner());
        guard.stopping
    };

    while !is_stopping() {
        let devices = discover();
        let preferred = lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .last_path
            .clone();

        let target = devices
            .iter()
            .find(|d| !preferred.is_empty() && d.path.eq_ignore_ascii_case(&preferred))
            .or_else(|| devices.first())
            .cloned();

        let Some(dev) = target else {
            if sleep_interruptible(Duration::from_secs(5)) {
                return;
            }
            continue;
        };

        let mut disconnected = false;
        match HidSession::open(&dev.path, dev.input_report_len.max(FEATURE_LEN), true) {
            Ok(mut session) => {
                while !is_stopping() {
                    let active_path = lock
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .current
                        .last_path
                        .clone();
                    if !active_path.is_empty() && !active_path.eq_ignore_ascii_case(&dev.path) {
                        break;
                    }

                    let Some(pkt) = session.read(450) else {
                        if session.is_disconnected() {
                            disconnected = true;
                            break;
                        }
                        continue;
                    };

                    if pkt.len() < 6 || pkt[0] != RID_PUSH {
                        continue;
                    }
                    let sub_type = pkt[1] ^ 0xFF;
                    if sub_type != 0xE2 && sub_type != 0x1D {
                        continue;
                    }
                    let charge_byte = (pkt[4] ^ 0xFF) as i32;
                    let level_byte = (pkt[5] ^ 0xFF) as i32;
                    if !(1..=100).contains(&level_byte) {
                        continue;
                    }

                    let now = Instant::now();
                    let sig = (charge_byte << 8) | level_byte;
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let cur_charge = match st.current.charge_state {
                        ChargeState::Charging => 1,
                        ChargeState::Full => 2,
                        ChargeState::Discharging => 0,
                    };
                    let already_synced = st.current.success
                        && !st.current.stale
                        && st.current.raw_percent == level_byte
                        && cur_charge == charge_byte;
                    let cooldown_ok = last_trigger
                        .map(|t| now.saturating_duration_since(t) >= PUSH_COOLDOWN)
                        .unwrap_or(true);

                    if !already_synced
                        && (sig != last_sig || st.current.stale || !st.current.success)
                        && cooldown_ok
                    {
                        last_sig = sig;
                        last_trigger = Some(now);
                        st.wake_requested = true;
                        cvar.notify_all();
                    } else {
                        last_sig = sig;
                    }
                }
            }
            Err(_) => {
                if sleep_interruptible(Duration::from_secs(3)) {
                    return;
                }
            }
        }

        if disconnected && !is_stopping() {
            last_sig = -1;
            if sleep_interruptible(Duration::from_millis(1500)) {
                return;
            }
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.wake_requested = true;
            cvar.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_smoother_prevents_instant_voltage_jump_and_steps_per_minute() {
        let t0 = Instant::now();
        let mut sm = ChargeSmoother::new(t0);

        // Baseline discharging at 87%
        let base = BatteryInfo {
            success: true,
            percent: 87,
            raw_percent: 87,
            charge_state: ChargeState::Discharging,
            ..Default::default()
        };
        let r0 = sm.apply(base.clone(), t0);
        assert_eq!(r0.percent, 87);

        // Plugged in after 2 hours idle: raw jumps to 100%, must NOT credit idle time -> stays 87%
        let spike = BatteryInfo {
            raw_percent: 100,
            percent: 100,
            charge_state: ChargeState::Charging,
            ..base.clone()
        };
        let t_plug = t0 + Duration::from_secs(7200);
        let r1 = sm.apply(spike.clone(), t_plug);
        assert_eq!(r1.percent, 87);
        assert_eq!(r1.raw_percent, 100);
        assert!(r1.smoothed());

        // 125 seconds later -> +2% (89%)
        let r2 = sm.apply(spike.clone(), t_plug + Duration::from_secs(125));
        assert_eq!(r2.percent, 89);

        // Firmware reports Full -> immediate 100%
        let full = BatteryInfo {
            charge_state: ChargeState::Full,
            ..spike
        };
        let r3 = sm.apply(full, t_plug + Duration::from_secs(140));
        assert_eq!(r3.percent, 100);
    }

    #[test]
    fn low_battery_alert_rearms_on_charging_and_hysteresis() {
        let mut alert = LowBatteryAlertState::default();
        let mut info = BatteryInfo {
            success: true,
            percent: 25,
            raw_percent: 25,
            charge_state: ChargeState::Discharging,
            stale: false,
            ..Default::default()
        };
        // Fires once at 25% <= 30%
        assert!(alert.evaluate(true, &info, 30));
        assert!(!alert.evaluate(true, &info, 30));

        // Brief charge to 28% re-arms immediately (Bug Fix #7)
        info.charge_state = ChargeState::Charging;
        info.percent = 28;
        assert!(!alert.evaluate(true, &info, 30));
        assert!(alert.armed);

        // Unplugged at 28% -> alerts again properly
        info.charge_state = ChargeState::Discharging;
        assert!(alert.evaluate(true, &info, 30));
    }
}
