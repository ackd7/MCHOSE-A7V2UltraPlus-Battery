use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

use crate::hid::battery::read_battery;
use crate::hid::config::{rate_label, read_mouse_config};
use crate::hid::native::enumerate;
use crate::hid::protocol::{discover, MCHOSE_VID};
use crate::logging::APP_VERSION;
use crate::updater::check_for_updates;

/// Read-only CLI diagnostic (`MCHOSE-A7V2UltraPlus-Battery.exe --diag`).
/// Never mutates mouse DPI, polling rate, or user settings.
pub fn run_cli_diag() -> i32 {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }

    println!("=== 更新检查 ===");
    let upd = check_for_updates(APP_VERSION);
    println!(
        "当前={} latest={} available={} err={}",
        APP_VERSION, upd.latest_version, upd.available, upd.error
    );

    println!("\n=== HID 设备枚举 ===");
    let all = enumerate();
    println!("共 {} 个 HID 接口", all.len());
    for d in all.iter().filter(|d| d.vendor_id == MCHOSE_VID) {
        println!(
            "  {:04X}:{:04X} page=0x{:04X} usage=0x{:04X} in={} out={} feature={} mfg='{}' name='{}'",
            d.vendor_id,
            d.product_id,
            d.usage_page,
            d.usage,
            d.input_report_len,
            d.output_report_len,
            d.feature_report_len,
            d.manufacturer,
            d.product_name
        );
    }

    let matched = discover();
    println!("匹配厂商通道 {} 个:", matched.len());
    for m in &matched {
        println!("  -> {}", m.path);
    }

    println!("\n=== 读取电量（只读）===");
    let info = read_battery("");
    println!(
        "success={} percent={} rawPercent={} chargeState={:?} linked={} mode={:?}",
        info.success, info.percent, info.raw_percent, info.charge_state, info.linked, info.mode
    );
    println!("raw={}", info.raw);
    println!("error={}", info.error);

    println!("\n=== 读取鼠标配置（只读）===");
    let cfg = read_mouse_config();
    println!(
        "success={} activeDpiIndex={} activeRate={} (wireless={}, usb={}) dpi={:?}",
        cfg.success,
        cfg.active_dpi_index_for(info.mode),
        rate_label(cfg.active_rate_index(info.mode)),
        rate_label(cfg.wireless_rate_index),
        rate_label(cfg.usb_rate_index),
        cfg.dpi_stages
    );
    println!("raw={}", cfg.raw);
    println!("error={}", cfg.error);

    0
}
