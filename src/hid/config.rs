use std::thread;
use std::time::Duration;

use super::battery::ConnectionMode;
use super::native::{with_device_lock, HidDeviceInfo, HidSession};
use super::protocol::{
    build_frame, decode_feature_bank, discover, hex_dump, wait_ack, CMD_BOND, CMD_CONFIG_READ,
    CMD_DPI_WRITE, CMD_RATE_WRITE, FEATURE_LEN, RID_LONG, RID_SHORT,
};

pub const RATE_HZ: [i32; 6] = [125, 500, 1000, 2000, 4000, 8000];

pub fn rate_label(idx: i32) -> String {
    if (0..RATE_HZ.len() as i32).contains(&idx) {
        format!("{} Hz", RATE_HZ[idx as usize])
    } else {
        "未知".to_string()
    }
}

pub fn rate_index_from_hz(hz: i32) -> usize {
    RATE_HZ.iter().position(|&v| v == hz).unwrap_or(2)
}

#[derive(Clone, Debug)]
pub struct MouseConfig {
    pub success: bool,
    pub error: String,
    pub dpi_stages: [i32; 6],
    pub active_dpi_index: i32,
    pub usb_dpi_index: i32,
    pub wireless_dpi_index: i32,
    pub usb_rate_index: i32,
    pub wireless_rate_index: i32,
    pub raw: String,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            success: false,
            error: String::new(),
            dpi_stages: [0; 6],
            active_dpi_index: -1,
            usb_dpi_index: -1,
            wireless_dpi_index: -1,
            usb_rate_index: -1,
            wireless_rate_index: -1,
            raw: String::new(),
        }
    }
}

impl MouseConfig {
    pub fn active_rate_index(&self, mode: ConnectionMode) -> i32 {
        let valid = |i: i32| (0..RATE_HZ.len() as i32).contains(&i);
        match mode {
            ConnectionMode::Usb => {
                if valid(self.usb_rate_index) {
                    self.usb_rate_index
                } else if valid(self.wireless_rate_index) {
                    self.wireless_rate_index
                } else {
                    -1
                }
            }
            _ => {
                if valid(self.wireless_rate_index) {
                    self.wireless_rate_index
                } else if valid(self.usb_rate_index) {
                    self.usb_rate_index
                } else {
                    -1
                }
            }
        }
    }

    pub fn active_dpi_index_for(&self, mode: ConnectionMode) -> i32 {
        let valid = |i: i32| (0..=5).contains(&i);
        match mode {
            ConnectionMode::Usb => {
                if valid(self.usb_dpi_index) {
                    self.usb_dpi_index
                } else if valid(self.wireless_dpi_index) {
                    self.wireless_dpi_index
                } else {
                    self.active_dpi_index
                }
            }
            _ => {
                if valid(self.wireless_dpi_index) {
                    self.wireless_dpi_index
                } else if valid(self.usb_dpi_index) {
                    self.usb_dpi_index
                } else {
                    self.active_dpi_index
                }
            }
        }
    }
}

fn clamp_stage_idx(v: u8) -> i32 {
    if v < 6 {
        v as i32
    } else {
        -1
    }
}

pub fn is_plausible_stages(stages: &[i32; 6]) -> bool {
    stages.iter().all(|&v| (100..=42000).contains(&v) && v % 10 == 0)
}

/// Parses `0x12 0x67` full config payload:
/// - `byte[1]`: low nibble = `usbDpiIndex`, high nibble = `usbRateIndex`
/// - `byte[2]`: low nibble = `wirelessDpiIndex`, high nibble = `wirelessRateIndex`
/// - `byte[4..16]`: 6 × u16 LE DPI stage values
pub fn parse_full_config(p: &[u8; FEATURE_LEN - 2]) -> Option<MouseConfig> {
    let usb_dpi = clamp_stage_idx(p[1] & 0x0F);
    let usb_rate = clamp_stage_idx((p[1] >> 4) & 0x0F);
    let g_dpi = clamp_stage_idx(p[2] & 0x0F);
    let g_rate = clamp_stage_idx((p[2] >> 4) & 0x0F);

    let mut stages = [0i32; 6];
    for i in 0..6 {
        stages[i] = u16::from_le_bytes([p[4 + i * 2], p[5 + i * 2]]) as i32;
    }
    if !is_plausible_stages(&stages) {
        return None;
    }

    Some(MouseConfig {
        success: true,
        error: String::new(),
        dpi_stages: stages,
        active_dpi_index: if g_dpi >= 0 { g_dpi } else { usb_dpi },
        usb_dpi_index: usb_dpi,
        wireless_dpi_index: g_dpi,
        usb_rate_index: usb_rate,
        wireless_rate_index: g_rate,
        raw: hex_dump(p, 24),
    })
}

pub fn read_mouse_config() -> MouseConfig {
    with_device_lock(|| {
        let mut out = MouseConfig::default();
        let devices = discover();
        if devices.is_empty() {
            out.error = "未找到迈从设备 HID 通道（请先连接鼠标并轻动一下）".into();
            return out;
        }

        let mut last_err = String::new();
        for dev in &devices {
            let cfg = read_one_config(dev);
            if cfg.success {
                return cfg;
            }
            if !cfg.raw.is_empty() {
                out.raw = cfg.raw;
            }
            if !cfg.error.is_empty() {
                last_err = cfg.error;
            }
        }

        out.error = if last_err.is_empty() {
            "读取失败".into()
        } else {
            last_err
        };
        out
    })
}

fn read_one_config(dev: &HidDeviceInfo) -> MouseConfig {
    let mut out = MouseConfig::default();
    let input_len = dev.input_report_len.max(FEATURE_LEN);
    let mut session = match HidSession::open(&dev.path, input_len, false) {
        Ok(s) => s,
        Err(e) => {
            out.error = e;
            return out;
        }
    };

    for cycle in 0..3 {
        if cycle > 0 {
            thread::sleep(Duration::from_millis(180));
        }
        session.flush(15);

        let _ = session.set_feature(&build_frame(RID_SHORT, CMD_BOND, &[]));
        thread::sleep(Duration::from_millis(120));
        let _ = wait_ack(&mut session, CMD_BOND, 600);

        let _ = session.set_feature(&build_frame(RID_LONG, CMD_CONFIG_READ, &[]));
        thread::sleep(Duration::from_millis(100));
        let _ = wait_ack(&mut session, CMD_CONFIG_READ, 200);

        let Some(payload) = read_feature_echo(&mut session, RID_LONG, CMD_CONFIG_READ, 8) else {
            out.error = "配置读取无应答".into();
            continue;
        };
        out.raw = hex_dump(&payload, 24);
        if let Some(parsed) = parse_full_config(&payload) {
            return parsed;
        }
        out.error = format!("配置数据无效 raw={}", out.raw);
    }

    out
}

pub fn set_dpi(
    stages: &[i32; 6],
    active_index: usize,
    mode: ConnectionMode,
    known_usb_idx: Option<usize>,
    known_wireless_idx: Option<usize>,
) -> Result<(), String> {
    for (idx, &v) in stages.iter().enumerate() {
        if !(100..=42000).contains(&v) || v % 10 != 0 {
            return Err(format!(
                "档位 {} 的 DPI 需在 100–42000 之间且为 10 的整数倍",
                idx + 1
            ));
        }
    }
    let active = active_index.min(5);
    // Preserve the inactive channel's DPI stage index when known (Bug Fix #4)
    let (usb_idx, g_idx) = match mode {
        ConnectionMode::Usb => (active, known_wireless_idx.map(|i| i.min(5)).unwrap_or(active)),
        ConnectionMode::Radio24G => (known_usb_idx.map(|i| i.min(5)).unwrap_or(active), active),
        _ => (active, active),
    };

    let mut args = [0u8; 16];
    args[0] = usb_idx as u8;
    args[1] = g_idx as u8;
    args[2] = 0;
    let mut count = 0u8;
    for (i, &v) in stages.iter().enumerate() {
        let clamped = v.clamp(100, 42000) as u16;
        let le = clamped.to_le_bytes();
        args[3 + i * 2] = le[0];
        args[4 + i * 2] = le[1];
        if clamped > 0 {
            count += 1;
        }
    }
    args[15] = count;

    write_command(RID_SHORT, CMD_DPI_WRITE, &args)
}

pub fn set_rate(rate_index: usize) -> Result<(), String> {
    if rate_index >= RATE_HZ.len() {
        return Err("回报率档位无效".into());
    }
    let idx = rate_index as u8;
    write_command(RID_SHORT, CMD_RATE_WRITE, &[idx, idx])
}

fn write_command(rid: u8, cmd: u8, args: &[u8]) -> Result<(), String> {
    with_device_lock(|| {
        let devices = discover();
        if devices.is_empty() {
            return Err("未找到迈从设备 HID 通道".into());
        }

        let mut last_err = String::new();
        for dev in &devices {
            let input_len = dev.input_report_len.max(FEATURE_LEN);
            let mut session = match HidSession::open(&dev.path, input_len, false) {
                Ok(s) => s,
                Err(e) => {
                    last_err = e;
                    continue;
                }
            };

            session.flush(20);
            let _ = session.set_feature(&build_frame(RID_SHORT, CMD_BOND, &[]));
            thread::sleep(Duration::from_millis(120));
            let _ = wait_ack(&mut session, CMD_BOND, 600);

            if !session.set_feature(&build_frame(rid, cmd, args)) {
                last_err = "写入 Feature Report 失败".into();
                continue;
            }
            thread::sleep(Duration::from_millis(80));
            let _ = wait_ack(&mut session, cmd, 300);

            if read_feature_echo(&mut session, rid, cmd, 6).is_none() {
                last_err = "写入后未收到回显确认".into();
                continue;
            }
            thread::sleep(Duration::from_millis(240));
            return Ok(());
        }

        Err(if last_err.is_empty() {
            "写入失败".into()
        } else {
            last_err
        })
    })
}

fn read_feature_echo(
    session: &mut HidSession,
    rid: u8,
    expect_cmd: u8,
    retries: usize,
) -> Option<[u8; FEATURE_LEN - 2]> {
    for _ in 0..retries {
        let mut gb = [0u8; FEATURE_LEN];
        gb[0] = rid;
        if session.get_feature(&mut gb) {
            if let Some(decoded) = decode_feature_bank(&gb, expect_cmd) {
                return Some(decoded);
            }
        }
        thread::sleep(Duration::from_millis(60));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_a7_v2_ultra_plus_dual_channel_config() {
        // Real hardware capture: raw=00 22 32 -> USB 1000Hz/stage 2, Wireless 2000Hz/stage 2
        let mut p = [0u8; FEATURE_LEN - 2];
        p[0] = 0x00;
        p[1] = 0x22;
        p[2] = 0x32;
        let stages = [400u16, 800, 1600, 3200, 6400, 26000];
        for (i, s) in stages.iter().enumerate() {
            let le = s.to_le_bytes();
            p[4 + i * 2] = le[0];
            p[5 + i * 2] = le[1];
        }

        let cfg = parse_full_config(&p).unwrap();
        assert_eq!(cfg.usb_rate_index, 2); // 1000 Hz
        assert_eq!(cfg.wireless_rate_index, 3); // 2000 Hz
        assert_eq!(cfg.active_rate_index(ConnectionMode::Radio24G), 3);
        assert_eq!(cfg.active_rate_index(ConnectionMode::Usb), 2);
        assert_eq!(cfg.dpi_stages, [400, 800, 1600, 3200, 6400, 26000]);
    }
}
