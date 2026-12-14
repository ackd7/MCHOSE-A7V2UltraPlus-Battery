use windows::core::w;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::logging::app_log;

pub fn is_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut len = 0u32;
        let ok = RegQueryValueExW(
            hkey,
            w!("MCHOSE-A7V2UltraPlus-Battery"),
            None,
            None,
            None,
            Some(&mut len),
        )
        .is_ok()
            && len > 2;
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_enabled(enabled: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return;
        }
        // Always clean up legacy v3 registry key to prevent duplicate startup entries
        let _ = RegDeleteValueW(hkey, w!("A7Battery"));

        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let exe_str = exe.to_string_lossy();
                let lower = exe_str.to_ascii_lowercase();
                if !lower.contains("\\deps\\")
                    && !lower.contains("\\target\\debug\\")
                    && !lower.contains("\\target\\release\\")
                {
                    let cmd = format!("\"{exe_str}\" --minimized");
                    let wide: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
                    let bytes =
                        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
                    let _ = RegSetValueExW(
                        hkey,
                        w!("MCHOSE-A7V2UltraPlus-Battery"),
                        0,
                        REG_SZ,
                        Some(bytes),
                    );
                } else {
                    app_log(&format!("跳过写入开机自启（测试进程: {exe_str}）"));
                }
            }
        } else {
            let _ = RegDeleteValueW(hkey, w!("MCHOSE-A7V2UltraPlus-Battery"));
        }
        let _ = RegCloseKey(hkey);
    }
}
