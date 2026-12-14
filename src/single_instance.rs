use std::fs;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::thread;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, RegisterWindowMessageW, HWND_BROADCAST,
};

use std::os::windows::ffi::OsStrExt;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, LockFileEx, UnlockFileEx, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::OVERLAPPED;

pub const HOST_WINDOW_CLASS_WIDE: PCWSTR = w!("MchoseA7V2HostWindow");

pub fn wake_message_id() -> u32 {
    unsafe { RegisterWindowMessageW(w!("MCHOSE_A7V2_WAKE_MSG")) }
}

pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

pub fn try_acquire(notify_if_running: bool) -> Option<SingleInstanceGuard> {
    unsafe {
        let handle = CreateMutexW(
            None,
            false,
            w!("Local\\MCHOSE-A7V2UltraPlus-Battery-Instance"),
        )
        .ok()?;

        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            if notify_if_running {
                notify_existing_instance();
            }
            return None;
        }

        // Only treat legacy JVM v4.x as running if `%LOCALAPPDATA%\...\instance.lock` is actively OS-locked.
        // Never trust an unlocked `instance.port` alone (prevents false-positive port reuse after reboot).
        if is_legacy_file_locked() {
            if notify_if_running {
                let _ = try_wake_legacy_tcp_instance();
            }
            let _ = CloseHandle(handle);
            return None;
        } else {
            let dir = crate::logging::app_data_dir();
            let _ = fs::remove_file(dir.join("instance.port"));
            let _ = fs::remove_file(dir.join("instance.lock"));
        }

        Some(SingleInstanceGuard { handle })
    }
}

fn is_legacy_file_locked() -> bool {
    let lock_path = crate::logging::app_data_dir().join("instance.lock");
    if !lock_path.exists() {
        return false;
    }
    unsafe {
        let wide: Vec<u16> = lock_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let Ok(h) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return true;
        };
        let mut ov = OVERLAPPED::default();
        let locked_by_other = LockFileEx(
            h,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            u32::MAX,
            &mut ov,
        )
        .is_err();
        if !locked_by_other {
            let _ = UnlockFileEx(h, 0, u32::MAX, u32::MAX, &mut ov);
        }
        let _ = CloseHandle(h);
        locked_by_other
    }
}

fn notify_existing_instance() {
    let msg = wake_message_id();
    unsafe {
        let mut sent = false;
        for _ in 0..5 {
            if let Ok(hwnd) = FindWindowW(HOST_WINDOW_CLASS_WIDE, None) {
                if !hwnd.0.is_null() {
                    let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
                    sent = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(40));
        }
        if !sent && msg != 0 {
            let _ = PostMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0));
        }
    }
    let _ = try_wake_legacy_tcp_instance();
}

fn try_wake_legacy_tcp_instance() -> bool {
    let port_file = crate::logging::app_data_dir().join("instance.port");
    let Ok(text) = fs::read_to_string(&port_file) else {
        return false;
    };
    let Ok(port) = text.trim().parse::<u16>() else {
        return false;
    };
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
        if stream.write_all(b"SHOW\n").is_ok() {
            return true;
        }
    }
    // Stale port file from a dead legacy JVM instance — clean it up
    let _ = fs::remove_file(&port_file);
    false
}
