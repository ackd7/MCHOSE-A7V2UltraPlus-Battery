use std::sync::{Mutex, OnceLock};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetManufacturerString,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidD_SetOutputReport,
    HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

#[derive(Clone, Debug, Default)]
pub struct HidDeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: usize,
    pub output_report_len: usize,
    pub feature_report_len: usize,
    pub path: String,
    pub product_name: String,
    pub manufacturer: String,
}

/// Serializes Feature Report sessions across battery polling and mouse config reads/writes.
pub fn with_device_lock<T>(f: impl FnOnce() -> T) -> T {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    f()
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

pub fn enumerate() -> Vec<HidDeviceInfo> {
    let mut result = Vec::new();
    let hid_guid = GUID::from_values(
        0x4D1E55B2,
        0xF16F,
        0x11CF,
        [0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30],
    );

    unsafe {
        let Ok(dev_info) = SetupDiGetClassDevsW(
            Some(&hid_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return result;
        };
        if dev_info.is_invalid() {
            return result;
        }

        let mut index = 0u32;
        loop {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(dev_info, None, &hid_guid, index, &mut iface).is_err() {
                break;
            }
            index += 1;

            let mut required = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface,
                None,
                0,
                Some(&mut required),
                None,
            );
            if required < 8 {
                continue;
            }

            let mut detail_buf = vec![0u8; required as usize];
            let detail_ptr = detail_buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail_ptr).cbSize = if std::mem::size_of::<usize>() == 8 {
                8
            } else {
                6
            };

            if SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface,
                Some(detail_ptr),
                required,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }

            // DevicePath starts at byte offset 4 (immediately after 4-byte DWORD cbSize)
            let wchar_slice = std::slice::from_raw_parts(
                detail_buf.as_ptr().add(4).cast::<u16>(),
                (required as usize - 4) / 2,
            );
            let path = from_wide_nul(wchar_slice);
            if path.is_empty() {
                continue;
            }

            let path_w = to_wide(&path);
            let Ok(h) = CreateFileW(
                PCWSTR(path_w.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) else {
                continue;
            };
            if h == INVALID_HANDLE_VALUE {
                continue;
            }

            let mut attrs = HIDD_ATTRIBUTES {
                Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if !HidD_GetAttributes(h, &mut attrs).as_bool() {
                let _ = CloseHandle(h);
                continue;
            }

            let mut preparsed = PHIDP_PREPARSED_DATA::default();
            let mut caps = HIDP_CAPS::default();
            let mut caps_ok = false;
            if HidD_GetPreparsedData(h, &mut preparsed).as_bool() {
                if HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS {
                    caps_ok = true;
                }
                let _ = HidD_FreePreparsedData(preparsed);
            }
            if !caps_ok {
                let _ = CloseHandle(h);
                continue;
            }

            let mut prod_buf = [0u16; 256];
            let product_name = if HidD_GetProductString(
                h,
                prod_buf.as_mut_ptr().cast(),
                ((prod_buf.len() - 1) * 2) as u32,
            )
            .as_bool()
            {
                from_wide_nul(&prod_buf)
            } else {
                String::new()
            };

            let mut mfg_buf = [0u16; 256];
            let manufacturer = if HidD_GetManufacturerString(
                h,
                mfg_buf.as_mut_ptr().cast(),
                ((mfg_buf.len() - 1) * 2) as u32,
            )
            .as_bool()
            {
                from_wide_nul(&mfg_buf)
            } else {
                String::new()
            };

            let _ = CloseHandle(h);

            result.push(HidDeviceInfo {
                vendor_id: attrs.VendorID,
                product_id: attrs.ProductID,
                usage_page: caps.UsagePage,
                usage: caps.Usage,
                input_report_len: caps.InputReportByteLength as usize,
                output_report_len: caps.OutputReportByteLength as usize,
                feature_report_len: caps.FeatureReportByteLength as usize,
                path,
                product_name,
                manufacturer,
            });
        }

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
    }

    result
}

/// Overlapped Win32 HID session with persistent heap-pinned read buffer and safe `CancelIoEx` teardown.
pub struct HidSession {
    handle: HANDLE,
    event: HANDLE,
    read_buf: Box<[u8]>,
    overlapped: Box<OVERLAPPED>,
    disconnected: bool,
}

impl HidSession {
    pub fn open(path: &str, input_len: usize, read_only: bool) -> Result<Self, String> {
        let path_w = to_wide(path);
        let access = if read_only {
            GENERIC_READ.0
        } else {
            (GENERIC_READ | GENERIC_WRITE).0
        };
        unsafe {
            let handle = CreateFileW(
                PCWSTR(path_w.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
            .map_err(|e| format!("无法打开 HID 设备: {e}"))?;
            if handle == INVALID_HANDLE_VALUE {
                return Err("无法打开 HID 设备（INVALID_HANDLE_VALUE）".into());
            }

            let event = match CreateEventW(None, true, false, None) {
                Ok(ev) if !ev.is_invalid() => ev,
                Err(e) => {
                    let _ = CloseHandle(handle);
                    return Err(format!("创建重叠 I/O 事件失败: {e}"));
                }
                _ => {
                    let _ = CloseHandle(handle);
                    return Err("创建重叠 I/O 事件失败".into());
                }
            };

            let buf_len = input_len.max(65);
            Ok(Self {
                handle,
                event,
                read_buf: vec![0u8; buf_len].into_boxed_slice(),
                overlapped: Box::new(OVERLAPPED::default()),
                disconnected: false,
            })
        }
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    pub fn set_feature(&self, report: &[u8]) -> bool {
        unsafe {
            HidD_SetFeature(
                self.handle,
                report.as_ptr().cast(),
                report.len() as u32,
            )
            .as_bool()
        }
    }

    pub fn get_feature(&self, report: &mut [u8]) -> bool {
        unsafe {
            HidD_GetFeature(
                self.handle,
                report.as_mut_ptr().cast(),
                report.len() as u32,
            )
            .as_bool()
        }
    }

    #[allow(dead_code)]
    pub fn set_output_report(&self, report: &[u8]) -> bool {
        unsafe {
            HidD_SetOutputReport(
                self.handle,
                report.as_ptr().cast(),
                report.len() as u32,
            )
            .as_bool()
        }
    }

    pub fn read(&mut self, timeout_ms: u32) -> Option<Vec<u8>> {
        if self.disconnected {
            return None;
        }
        unsafe {
            let _ = ResetEvent(self.event);
            *self.overlapped = OVERLAPPED::default();
            self.overlapped.hEvent = self.event;

            let ov_ptr: *mut OVERLAPPED = &mut *self.overlapped;
            let read_res = ReadFile(
                self.handle,
                Some(&mut self.read_buf),
                None,
                Some(ov_ptr),
            );

            if read_res.is_err() {
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    self.disconnected = true;
                    return None;
                }
                let wait = WaitForSingleObject(self.event, timeout_ms);
                if wait != WAIT_OBJECT_0 {
                    // Timeout: cancel pending kernel IRP and wait synchronously until kernel releases read_buf
                    let _ = CancelIoEx(self.handle, Some(ov_ptr));
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(self.handle, ov_ptr, &mut dummy, true);
                    return None;
                }
            }

            let mut transferred = 0u32;
            if GetOverlappedResult(self.handle, ov_ptr, &mut transferred, true).is_err() {
                self.disconnected = true;
                return None;
            }
            let n = (transferred as usize).min(self.read_buf.len());
            if n == 0 {
                return None;
            }
            Some(self.read_buf[..n].to_vec())
        }
    }

    pub fn flush(&mut self, idle_ms: u32) {
        for _ in 0..24 {
            if self.read(idle_ms).is_none() {
                break;
            }
        }
    }
}

impl Drop for HidSession {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_invalid() {
                let _ = CancelIoEx(self.handle, None);
                let _ = CloseHandle(self.handle);
            }
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
        }
    }
}
