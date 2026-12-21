//! Minimal synchronous HTTPS client on WinHTTP, the Windows HTTP stack.
//!
//! Used for cloud sync instead of a pure-Rust client so the app reaches the
//! internet the same way Edge does on a corporate PC:
//! - the Windows proxy settings are used automatically (manual proxy, PAC
//!   script or auto-detect: `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`);
//! - a proxy that asks for Windows sign-in (NTLM/Kerberos) gets the logged-in
//!   user's credentials (autologon policy LOW);
//! - TLS goes through SChannel and the Windows certificate store, so a
//!   TLS-inspecting proxy trusted by the PC is trusted here too.

use std::fmt;

/// Why a request could not be completed (no HTTP status was received).
#[derive(Debug, Clone, PartialEq)]
pub struct NetError {
    pub code: u32,
    pub reason: String,
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason)
    }
}

/// Human reason for a WinHTTP / Win32 error code.
pub fn reason_for(code: u32) -> String {
    match code {
        12007 => "the cloud server name could not be resolved".into(),
        12029 | 12030 => "could not connect (firewall or proxy?)".into(),
        12002 => "timed out".into(),
        12175 | 12045 | 12044 | 12169 | 12037 | 12038 | 12057 => "secure connection failed (certificate not trusted)".into(),
        12180 | 12167 | 12166 | 12178 => "proxy auto-configuration failed".into(),
        PROXY_AUTH_FAILED => "the proxy refused this PC's Windows sign-in".into(),
        c => format!("network error {c}"),
    }
}

/// Pseudo-code for "407 after the credential retry".
pub const PROXY_AUTH_FAILED: u32 = 407_407;

fn net_error(code: u32) -> NetError {
    NetError { code, reason: reason_for(code) }
}

/// `https://host[:port]/path?query` -> (host, port, "/path?query"). Only https.
pub fn split_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, 443),
    };
    if host.is_empty() || host.contains(['@', ' ']) {
        return None;
    }
    Some((host.to_string(), port, path.to_string()))
}

#[cfg(windows)]
mod imp {
    use super::{net_error, split_url, NetError, PROXY_AUTH_FAILED};
    use std::ffi::c_void;
    use std::time::Duration;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::*;

    /// Owns one WinHTTP handle.
    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    // WinHTTP handles may be used from any thread (one thread at a time here).
    unsafe impl Send for Handle {}

    fn last_error() -> NetError {
        net_error(unsafe { GetLastError().0 })
    }

    fn win_error(e: windows::core::Error) -> NetError {
        // HRESULT_FROM_WIN32: the Win32 code is the low 16 bits.
        net_error((e.code().0 as u32) & 0xFFFF)
    }

    fn handle(p: *mut c_void) -> Result<Handle, NetError> {
        if p.is_null() { Err(last_error()) } else { Ok(Handle(p)) }
    }

    pub struct Session {
        session: Handle,
    }

    impl Session {
        pub fn new(user_agent: &str, timeout: Duration) -> Result<Session, NetError> {
            let session = unsafe {
                handle(WinHttpOpen(&HSTRING::from(user_agent), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?
            };
            let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
            unsafe { WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(win_error)? };
            Ok(Session { session })
        }

        /// Sends one request and returns the status and body.
        pub fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Result<(u16, Vec<u8>), NetError> {
            let (host, port, path) = split_url(url).ok_or_else(|| NetError { code: 0, reason: "invalid URL".into() })?;
            unsafe {
                let connect = handle(WinHttpConnect(self.session.0, &HSTRING::from(host.as_str()), port, 0))?;
                let request = handle(WinHttpOpenRequest(
                    connect.0,
                    &HSTRING::from(method),
                    &HSTRING::from(path.as_str()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                // Let WinHTTP answer NTLM/Negotiate challenges (proxy sign-in) with the
                // logged-in user's credentials.
                let policy = WINHTTP_AUTOLOGON_SECURITY_LEVEL_LOW.to_ne_bytes();
                let _ = WinHttpSetOption(Some(request.0), WINHTTP_OPTION_AUTOLOGON_POLICY, Some(&policy));
                let mut text = String::new();
                for (k, v) in headers {
                    text.push_str(k);
                    text.push_str(": ");
                    text.push_str(v);
                    text.push_str("\r\n");
                }
                if !text.is_empty() {
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    WinHttpAddRequestHeaders(request.0, &wide, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE).map_err(win_error)?;
                }
                let data = body.unwrap_or(&[]);
                let len = u32::try_from(data.len()).map_err(|_| NetError { code: 0, reason: "request too large".into() })?;
                for attempt in 0..2 {
                    let ptr = if data.is_empty() { None } else { Some(data.as_ptr() as *const c_void) };
                    WinHttpSendRequest(request.0, None, ptr, len, len, 0).map_err(win_error)?;
                    WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(win_error)?;
                    let status = status_code(&request)?;
                    if status == 407 {
                        if attempt == 0 && set_proxy_credentials(&request) {
                            drain(&request)?;
                            continue;
                        }
                        return Err(net_error(PROXY_AUTH_FAILED));
                    }
                    return Ok((status, read_body(&request)?));
                }
                Err(net_error(PROXY_AUTH_FAILED))
            }
        }
    }

    unsafe fn status_code(request: &Handle) -> Result<u16, NetError> {
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(win_error)?;
        Ok(status as u16)
    }

    /// Picks Negotiate or NTLM for the proxy with the logged-in user (NULL
    /// user name = default credentials). False when neither is offered.
    unsafe fn set_proxy_credentials(request: &Handle) -> bool {
        let (mut supported, mut first, mut target) = (0u32, 0u32, 0u32);
        if WinHttpQueryAuthSchemes(request.0, &mut supported, &mut first, &mut target).is_err() {
            return false;
        }
        let scheme = [WINHTTP_AUTH_SCHEME_NEGOTIATE.0, WINHTTP_AUTH_SCHEME_NTLM.0].into_iter().find(|s| supported & s != 0);
        match scheme {
            Some(s) => WinHttpSetCredentials(request.0, WINHTTP_AUTH_TARGET_PROXY, s, PCWSTR::null(), PCWSTR::null(), std::ptr::null_mut()).is_ok(),
            None => false,
        }
    }

    unsafe fn read_body(request: &Handle) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        loop {
            let mut available: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut available).map_err(win_error)?;
            if available == 0 {
                return Ok(out);
            }
            let start = out.len();
            out.resize(start + available as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(request.0, out[start..].as_mut_ptr() as *mut c_void, available, &mut read).map_err(win_error)?;
            out.truncate(start + read as usize);
            if read == 0 {
                return Ok(out);
            }
            if out.len() > 16 * 1024 * 1024 {
                return Err(NetError { code: 0, reason: "response too large".into() });
            }
        }
    }

    /// Reads and discards a response body before the request is resent.
    unsafe fn drain(request: &Handle) -> Result<(), NetError> {
        read_body(request).map(|_| ())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::NetError;
    use std::time::Duration;

    pub struct Session;

    impl Session {
        pub fn new(_: &str, _: Duration) -> Result<Session, NetError> {
            Err(NetError { code: 0, reason: "cloud sync needs Windows".into() })
        }
        pub fn request(&self, _: &str, _: &str, _: &[(&str, &str)], _: Option<&[u8]>) -> Result<(u16, Vec<u8>), NetError> {
            Err(NetError { code: 0, reason: "cloud sync needs Windows".into() })
        }
    }
}

pub use imp::Session;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_split() {
        assert_eq!(split_url("https://abc.supabase.co/rest/v1/x?select=a"), Some(("abc.supabase.co".into(), 443, "/rest/v1/x?select=a".into())));
        assert_eq!(split_url("https://relay.example:8443"), Some(("relay.example".into(), 8443, "/".into())));
        assert_eq!(split_url("http://abc.supabase.co/"), None);
        assert_eq!(split_url("https:///x"), None);
    }

    #[test]
    fn reasons_are_readable() {
        assert_eq!(reason_for(12007), "the cloud server name could not be resolved");
        assert_eq!(reason_for(12029), "could not connect (firewall or proxy?)");
        assert!(reason_for(12175).contains("certificate"));
        assert!(reason_for(PROXY_AUTH_FAILED).contains("proxy"));
        assert_eq!(reason_for(1), "network error 1");
    }

    /// Needs the network stack (not the internet): `cargo test -- --ignored net_`.
    #[test]
    #[ignore]
    fn net_unknown_host_gives_a_readable_reason() {
        let s = Session::new("sap-launcher-test", std::time::Duration::from_secs(10)).unwrap();
        let e = s.request("GET", "https://sap-launcher-test.invalid/", &[], None).unwrap_err();
        assert_eq!(e.reason, "the cloud server name could not be resolved", "{e:?}");
    }
}
