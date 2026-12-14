use std::thread;
use std::time::Duration;

use crate::logging::local_hms_now;
use super::native::{with_device_lock, HidDeviceInfo, HidSession};
use super::protocol::{
    build_frame, decode_feature_bank, discover, hex_dump, wait_ack, CMD_BOND, CMD_OST, FEATURE_LEN,
    MCHOSE_VID, RID_SHORT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConnectionMode {
    #[default]
    Unknown,
    Usb,
    Radio24G,
    Bluetooth,
}

impl ConnectionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB 有线连接",
            Self::Radio24G => "2.4GHz 无线接收器",
            Self::Bluetooth => "蓝牙连接",
            Self::Unknown => "等待设备连接",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Usb => "USB 有线",
            Self::Radio24G => "2.4G 无线",
            Self::Bluetooth => "蓝牙",
            Self::Unknown => "未知",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ChargeState {
    #[default]
    Discharging,
    Charging,
    Full,
}

#[derive(Clone, Debug)]
pub struct BatteryInfo {
    pub success: bool,
    pub percent: i32,
    pub raw_percent: i32,
    pub charge_state: ChargeState,
    pub mode: ConnectionMode,
    pub linked: bool,
    pub device_name: String,
    pub vendor_id: String,
    pub product_id: String,
    pub raw: String,
    pub error: String,
    pub updated_hms: String,
    pub last_path: String,
    pub stale: bool,
}

impl Default for BatteryInfo {
    fn default() -> Self {
        Self {
            success: false,
            percent: -1,
            raw_percent: -1,
            charge_state: ChargeState::Discharging,
            mode: ConnectionMode::Unknown,
            linked: true,
            device_name: String::new(),
            vendor_id: String::new(),
            product_id: String::new(),
            raw: String::new(),
            error: String::new(),
            updated_hms: String::new(),
            last_path: String::new(),
            stale: false,
        }
    }
}

impl BatteryInfo {
    pub fn charging(&self) -> bool {
        self.charge_state == ChargeState::Charging
    }

    pub fn is_full(&self) -> bool {
        self.charge_state == ChargeState::Full
    }

    pub fn smoothed(&self) -> bool {
        self.success
            && (0..=100).contains(&self.raw_percent)
            && (0..=100).contains(&self.percent)
            && self.raw_percent != self.percent
    }
}

pub fn parse_ost_payload(
    payload: &[u8; FEATURE_LEN - 2],
    dev: &HidDeviceInfo,
    updated_hms: String,
) -> Result<BatteryInfo, String> {
    let vid = u16::from_le_bytes([payload[0], payload[1]]);
    let flags = payload[8];
    let level = payload[9] as i32;
    let charge_raw = payload[10];

    let mode = match flags & 0x07 {
        0 | 4 => ConnectionMode::Usb,
        1 => ConnectionMode::Radio24G,
        2 => ConnectionMode::Bluetooth,
        _ => ConnectionMode::Unknown,
    };
    let linked = (flags & 0x08) != 0;

    if mode == ConnectionMode::Radio24G && !linked {
        return Err("鼠标离线或休眠中（linked=0）".into());
    }

    if vid != MCHOSE_VID || !(1..=100).contains(&level) {
        return Err(format!("设备休眠或数据无效 raw={}", hex_dump(payload, 16)));
    }

    let charge_state = match charge_raw {
        1 => ChargeState::Charging,
        2 => ChargeState::Full,
        _ => ChargeState::Discharging,
    };

    let device_name = if dev.product_name.trim().is_empty() {
        format!("MCHOSE {:04X}:{:04X}", dev.vendor_id, dev.product_id)
    } else {
        dev.product_name.clone()
    };

    Ok(BatteryInfo {
        success: true,
        percent: level,
        raw_percent: level,
        charge_state,
        mode,
        linked,
        device_name,
        vendor_id: format!("{:04X}", dev.vendor_id),
        product_id: format!("{:04X}", dev.product_id),
        raw: hex_dump(payload, 16),
        error: String::new(),
        updated_hms,
        last_path: dev.path.clone(),
        stale: false,
    })
}

pub fn read_battery(preferred_path: &str) -> BatteryInfo {
    with_device_lock(|| {
        let mut result = BatteryInfo {
            updated_hms: local_hms_now(),
            last_path: preferred_path.to_string(),
            ..Default::default()
        };

        let mut devices = discover();
        if devices.is_empty() {
            result.error =
                "未找到迈从设备的 HID 通道（请确认鼠标已连接，或切换到 2.4G/有线模式）".into();
            return result;
        }

        if !preferred_path.is_empty() {
            devices.sort_by_key(|d| {
                if d.path.eq_ignore_ascii_case(preferred_path) {
                    0usize
                } else {
                    1usize
                }
            });
        }

        let mut last_err = String::new();
        for dev in &devices {
            let r = read_one_device(dev);
            if r.success {
                return r;
            }
            if !r.raw.is_empty() {
                result.raw = r.raw;
            }
            if !r.error.is_empty() {
                last_err = r.error;
            }
        }

        result.error = if last_err.is_empty() {
            "读取失败：设备可能处于深度休眠，请轻动鼠标后重试".into()
        } else {
            last_err
        };
        result
    })
}

fn samples_consistent(a: &BatteryInfo, b: &BatteryInfo) -> bool {
    a.raw_percent == b.raw_percent
        && a.charge_state == b.charge_state
        && a.mode == b.mode
        && a.linked == b.linked
}

fn read_one_device(dev: &HidDeviceInfo) -> BatteryInfo {
    let mut fallback = BatteryInfo {
        updated_hms: local_hms_now(),
        ..Default::default()
    };

    let input_len = dev.input_report_len.max(FEATURE_LEN);
    let mut session = match HidSession::open(&dev.path, input_len, false) {
        Ok(s) => s,
        Err(e) => {
            fallback.error = e;
            return fallback;
        }
    };

    let mut last_single_valid: Option<BatteryInfo> = None;

    for cycle in 0..3 {
        if cycle > 0 {
            thread::sleep(Duration::from_millis(150));
        }

        session.flush(20);

        // 1) Bond wake-up (ACK consumed best-effort)
        let bond_frame = build_frame(RID_SHORT, CMD_BOND, &[]);
        let _ = session.set_feature(&bond_frame);
        thread::sleep(Duration::from_millis(120));
        let _ = wait_ack(&mut session, CMD_BOND, 500);

        // 2) Two-sample consistency debounce within the SAME cycle (Bug Fix #3)
        let mut cycle_candidate: Option<BatteryInfo> = None;
        for round in 0..2 {
            let ost_frame = build_frame(RID_SHORT, CMD_OST, &[]);
            let _ = session.set_feature(&ost_frame);
            let Some(sample) = poll_ost_payload(&mut session, dev, &mut fallback) else {
                break;
            };
            if let Some(prev) = &cycle_candidate {
                if samples_consistent(prev, &sample) {
                    return sample;
                }
            }
            last_single_valid = Some(sample.clone());
            cycle_candidate = Some(sample);
            if round == 0 {
                thread::sleep(Duration::from_millis(80));
            }
        }

        // If device woke briefly for only 1 sample across 2+ cycles, safely fall back
        if cycle >= 1 {
            if let Some(valid) = last_single_valid.take() {
                return valid;
            }
        }
    }

    if let Some(valid) = last_single_valid {
        return valid;
    }

    if fallback.error.is_empty() {
        fallback.error = if fallback.raw.is_empty() {
            "未读到 feature 报告（设备可能深度休眠，轻动鼠标后重试）".into()
        } else {
            format!("设备休眠或数据无效 raw={}", fallback.raw)
        };
    }
    fallback
}

fn poll_ost_payload(
    session: &mut HidSession,
    dev: &HidDeviceInfo,
    fallback: &mut BatteryInfo,
) -> Option<BatteryInfo> {
    for _ in 0..8 {
        thread::sleep(Duration::from_millis(75));
        let _ = wait_ack(session, CMD_OST, 20);

        let mut gb = [0u8; FEATURE_LEN];
        gb[0] = RID_SHORT;
        if !session.get_feature(&mut gb) {
            continue;
        }
        let Some(payload) = decode_feature_bank(&gb, CMD_OST) else {
            continue;
        };
        fallback.raw = hex_dump(&payload, 16);

        match parse_ost_payload(&payload, dev, local_hms_now()) {
            Ok(info) => return Some(info),
            Err(err) => {
                fallback.error = err;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_24g_and_rejects_unlinked_receiver_cache() {
        let dev = HidDeviceInfo {
            vendor_id: MCHOSE_VID,
            product_id: 0x100B,
            product_name: "MCHOSE A7 V2 Ultra+".into(),
            path: "\\\\?\\hid#test".into(),
            ..Default::default()
        };
        let mut p = [0u8; FEATURE_LEN - 2];
        p[0] = 0x37;
        p[1] = 0x38;
        p[8] = 0x01 | 0x08; // Radio24G + linked=1
        p[9] = 85;
        p[10] = 0;

        let ok = parse_ost_payload(&p, &dev, "12:00:00".into()).unwrap();
        assert_eq!(ok.percent, 85);
        assert_eq!(ok.mode, ConnectionMode::Radio24G);
        assert!(ok.linked);
        assert_eq!(ok.charge_state, ChargeState::Discharging);

        // Unlinked 2.4G receiver cache must be rejected
        p[8] = 0x01;
        assert!(parse_ost_payload(&p, &dev, "12:00:00".into()).is_err());

        // USB mode (flags & 7 == 0 or 4) succeeds regardless of wireless link bit
        p[8] = 0x04;
        p[10] = 2;
        let usb_full = parse_ost_payload(&p, &dev, "12:00:01".into()).unwrap();
        assert_eq!(usb_full.mode, ConnectionMode::Usb);
        assert_eq!(usb_full.charge_state, ChargeState::Full);
    }
}
