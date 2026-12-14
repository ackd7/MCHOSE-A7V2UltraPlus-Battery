use serde_json::Value;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

pub const REPO_LATEST_URL: &str =
    "https://github.com/ackd7/MCHOSE-A7V2UltraPlus-Battery/releases/latest";

#[derive(Clone, Debug, Default)]
pub struct UpdateInfo {
    pub available: bool,
    pub latest_version: String,
    pub html_url: String,
    pub body: String,
    pub published: String,
    pub error: String,
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_semver(latest) > parse_semver(current)
}

fn parse_semver(ver: &str) -> [u64; 3] {
    let clean = ver
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    ]
}

struct WinHttpHandle(*mut core::ffi::c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub fn check_for_updates(current_version: &str) -> UpdateInfo {
    let mut info = UpdateInfo::default();
    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            w!("MCHOSE-A7V2UltraPlus-Battery-Updater"),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            None,
            None,
            0,
        ));
        if session.0.is_null() {
            info.error = "WinHttpOpen 失败".into();
            return info;
        }
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 8000, 8000);

        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            w!("api.github.com"),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            info.error = "连接 api.github.com 失败".into();
            return info;
        }

        let request = WinHttpHandle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            w!("/repos/ackd7/MCHOSE-A7V2UltraPlus-Battery/releases/latest"),
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            info.error = "创建请求失败".into();
            return info;
        }

        let headers = w!(
            "User-Agent: MCHOSE-A7V2UltraPlus-Battery-Updater\r\nAccept: application/vnd.github+json\r\n"
        );
        let _ = WinHttpAddRequestHeaders(
            request.0,
            headers.as_wide(),
            WINHTTP_ADDREQ_FLAG_ADD,
        );

        if WinHttpSendRequest(request.0, None, None, 0, 0, 0).is_err()
            || WinHttpReceiveResponse(request.0, std::ptr::null_mut()).is_err()
        {
            info.error = "网络请求超时或失败".into();
            return info;
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .is_ok()
            && !(200..=299).contains(&status_code)
        {
            info.error = format!("HTTP {status_code}");
            return info;
        }

        let mut body_bytes = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        loop {
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .is_err()
                || read == 0
            {
                break;
            }
            body_bytes.extend_from_slice(&chunk[..read as usize]);
            if body_bytes.len() > 512 * 1024 {
                break;
            }
        }

        match serde_json::from_slice::<Value>(&body_bytes) {
            Ok(root) => {
                info.latest_version = root
                    .get("tag_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                info.html_url = root
                    .get("html_url")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(REPO_LATEST_URL)
                    .to_string();
                info.body = root
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                info.published = root
                    .get("published_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                info.available = is_newer(&info.latest_version, current_version);
            }
            Err(e) => {
                info.error = format!("JSON 解析失败: {e}");
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison() {
        assert!(is_newer("v5.0.0", "4.2.1"));
        assert!(is_newer("V4.2.2-beta.1", "4.2.1"));
        assert!(!is_newer("v4.2.1+build2", "4.2.1"));
        assert!(!is_newer("", "5.0.0"));
    }
}
