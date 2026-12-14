use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::native::{enumerate, HidDeviceInfo, HidSession};

pub const MCHOSE_VID: u16 = 0x3837;
pub const PAGE_VENDOR: u16 = 0xFF01;
pub const FEATURE_LEN: usize = 65;

pub const RID_SHORT: u8 = 0x11;
pub const RID_LONG: u8 = 0x12;
pub const RID_PUSH: u8 = 0x13;

pub const CMD_BOND: u8 = 0x03;
pub const CMD_OST: u8 = 0x06;
pub const CMD_DPI_WRITE: u8 = 0x40;
pub const CMD_RATE_WRITE: u8 = 0x41;
pub const CMD_CONFIG_READ: u8 = 0x67;

/// Enumerate deduplicated MCHOSE vendor HID channels (`VID 0x3837`, `UsagePage 0xFF01`, `Feature 65`).
pub fn discover() -> Vec<HidDeviceInfo> {
    let mut seen = HashSet::new();
    enumerate()
        .into_iter()
        .filter(|d| {
            d.vendor_id == MCHOSE_VID
                && d.usage_page == PAGE_VENDOR
                && d.feature_report_len == FEATURE_LEN
                && seen.insert(d.path.to_ascii_lowercase())
        })
        .collect()
}

pub fn build_frame(rid: u8, cmd: u8, args: &[u8]) -> [u8; FEATURE_LEN] {
    let mut buf = [0xFFu8; FEATURE_LEN];
    buf[0] = rid;
    buf[1] = cmd ^ 0xFF;
    for (i, &b) in args.iter().take(FEATURE_LEN - 2).enumerate() {
        buf[2 + i] = b ^ 0xFF;
    }
    buf
}

pub fn decode_feature_bank(gb: &[u8; FEATURE_LEN], expect_cmd: u8) -> Option<[u8; FEATURE_LEN - 2]> {
    let xor_bank = (!gb[1]) == expect_cmd;
    let plain_bank = gb[1] == expect_cmd;
    if !xor_bank && !plain_bank {
        return None;
    }
    let mut payload = [0u8; FEATURE_LEN - 2];
    for i in 0..payload.len() {
        payload[i] = if xor_bank { gb[2 + i] ^ 0xFF } else { gb[2 + i] };
    }
    Some(payload)
}

/// Wait for firmware interrupt-IN ACK (`[rid, ~0xE5, ~cmd, ...]`) within a strict monotonic time budget.
pub fn wait_ack(session: &mut HidSession, cmd: u8, total_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(total_ms);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remain_ms = (deadline - now).as_millis().min(80) as u32;
        if remain_ms == 0 {
            return false;
        }
        let Some(pkt) = session.read(remain_ms) else {
            if session.is_disconnected() {
                return false;
            }
            continue;
        };
        if is_valid_ack_packet(&pkt, cmd) {
            return true;
        }
    }
}

pub fn is_valid_ack_packet(pkt: &[u8], expect_cmd: u8) -> bool {
    pkt.len() >= 3
        && (pkt[0] == RID_SHORT || pkt[0] == RID_LONG)
        && (pkt[1] ^ 0xFF) == 0xE5
        && (pkt[2] ^ 0xFF) == expect_cmd
}

pub fn hex_dump(bytes: &[u8], max_len: usize) -> String {
    bytes
        .iter()
        .take(max_len)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_and_dual_bank_decode() {
        let frame = build_frame(RID_SHORT, CMD_OST, &[0x37, 0x38, 0x55]);
        assert_eq!(frame[0], RID_SHORT);
        assert_eq!(frame[1], !CMD_OST);
        let decoded = decode_feature_bank(&frame, CMD_OST).unwrap();
        assert_eq!(&decoded[..3], &[0x37, 0x38, 0x55]);

        let mut plain = [0u8; FEATURE_LEN];
        plain[0] = RID_SHORT;
        plain[1] = CMD_OST;
        plain[2] = 0x37;
        plain[3] = 0x38;
        let decoded_plain = decode_feature_bank(&plain, CMD_OST).unwrap();
        assert_eq!(&decoded_plain[..2], &[0x37, 0x38]);
    }

    #[test]
    fn ack_packet_checks_report_id() {
        let good = [RID_SHORT, 0xE5 ^ 0xFF, CMD_OST ^ 0xFF, 0xFF];
        assert!(is_valid_ack_packet(&good, CMD_OST));
        // Push report 0x13 must never spoof a command ACK
        let bad_rid = [RID_PUSH, 0xE5 ^ 0xFF, CMD_OST ^ 0xFF, 0xFF];
        assert!(!is_valid_ack_packet(&bad_rid, CMD_OST));
    }
}
