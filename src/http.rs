use crate::platform::wide;
use anyhow::{bail, Context, Result};
use windows::{core::*, Win32::Networking::WinHttp::*};

struct Internet(*mut std::ffi::c_void);
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
pub struct Response {
    pub status: u32,
    pub bytes: Vec<u8>,
    pub location: String,
    pub grpc_status: Option<i64>,
    pub grpc_message: String,
    pub set_cookies: Vec<String>,
}
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: &[u8],
    timeout: u32,
    limit: usize,
) -> Result<Response> {
    request_inner(method, url, headers, body, timeout, limit, true)
}
/// A caller that sends its own `Cookie` header uses this so the cookie cannot
/// follow a redirect onto another host.
pub fn request_without_redirect(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: &[u8],
    timeout: u32,
    limit: usize,
) -> Result<Response> {
    request_inner(method, url, headers, body, timeout, limit, false)
}
fn request_inner(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: &[u8],
    timeout: u32,
    limit: usize,
    follow_redirects: bool,
) -> Result<Response> {
    let u = url::Url::parse(url)?;
    if u.scheme() != "https" {
        bail!("仅支持 HTTPS 请求");
    }
    let host = wide(u.host_str().context("URL 缺少主机")?);
    let path = wide(&format!(
        "{}{}",
        u.path(),
        u.query().map(|s| format!("?{s}")).unwrap_or_default()
    ));
    unsafe {
        let session = Internet(WinHttpOpen(
            PCWSTR(wide(crate::config::USER_AGENT).as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ));
        if session.0.is_null() {
            bail!("WinHTTP 初始化失败");
        }
        WinHttpSetTimeouts(
            session.0,
            10000,
            10000,
            timeout as i32 * 1000,
            timeout as i32 * 1000,
        )?;
        let connect = Internet(WinHttpConnect(
            session.0,
            PCWSTR(host.as_ptr()),
            u.port_or_known_default().unwrap_or(443),
            0,
        ));
        if connect.0.is_null() {
            bail!("HTTP 连接失败");
        }
        let req = Internet(WinHttpOpenRequest(
            connect.0,
            PCWSTR(wide(method).as_ptr()),
            PCWSTR(path.as_ptr()),
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            bail!("HTTP 请求创建失败");
        }
        // Credentials must never follow a redirect to a different endpoint.
        if !follow_redirects
            || headers
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case("Authorization"))
        {
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            WinHttpSetOption(
                Some(req.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy.to_le_bytes()),
            )?;
        }
        let header_text = wide(
            &headers
                .iter()
                .map(|(k, v)| format!("{k}: {v}\r\n"))
                .collect::<String>(),
        );
        WinHttpSendRequest(
            req.0,
            Some(&header_text[..header_text.len() - 1]),
            if body.is_empty() {
                None
            } else {
                Some(body.as_ptr() as *const _)
            },
            body.len() as u32,
            body.len() as u32,
            0,
        )?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())?;
        let mut status = 0u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some(&mut status as *mut _ as *mut _),
            &mut size,
            std::ptr::null_mut(),
        )?;
        let mut bytes = Vec::new();
        loop {
            let mut avail = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail)?;
            if avail == 0 {
                break;
            }
            if bytes.len() + avail as usize > limit {
                bail!("HTTP 响应超过配置上限");
            }
            let offset = bytes.len();
            bytes.resize(offset + avail as usize, 0);
            let mut read = 0;
            WinHttpReadData(
                req.0,
                bytes[offset..].as_mut_ptr() as *mut _,
                avail,
                &mut read,
            )?;
            bytes.truncate(offset + read as usize);
            if read == 0 {
                break;
            }
        }
        let header = |name: &str| -> String {
            let mut buffer = vec![0u16; 2048];
            let mut size = (buffer.len() * 2) as u32;
            if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CUSTOM,
                PCWSTR(wide(name).as_ptr()),
                Some(buffer.as_mut_ptr() as *mut _),
                &mut size,
                std::ptr::null_mut(),
            )
            .is_err()
            {
                return String::new();
            }
            String::from_utf16_lossy(
                &buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len())],
            )
        };
        Ok(Response {
            status,
            bytes,
            location: known_header(req.0, WINHTTP_QUERY_LOCATION),
            grpc_status: header("grpc-status").parse().ok(),
            grpc_message: header("grpc-message"),
            set_cookies: set_cookie_headers(req.0),
        })
    }
}
fn known_header(request: *mut std::ffi::c_void, query: u32) -> String {
    let mut buffer = vec![0u16; 2048];
    let mut size = (buffer.len() * 2) as u32;
    let result = unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            None,
            Some(buffer.as_mut_ptr() as *mut _),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    if result.is_err() {
        return String::new();
    }
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
fn set_cookie_headers(request: *mut std::ffi::c_void) -> Vec<String> {
    let mut values = Vec::new();
    let mut index = 0u32;
    while values.len() < 32 {
        let mut buffer = vec![0u16; 4096];
        let mut size = (buffer.len() * 2) as u32;
        let result = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_SET_COOKIE,
                None,
                Some(buffer.as_mut_ptr() as *mut _),
                &mut size,
                &mut index,
            )
        };
        if result.is_err() {
            break;
        }
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..end]);
        if text.is_empty() {
            break;
        }
        values.push(text);
    }
    values
}
pub fn json(
    settings: &crate::config::Settings,
    path: &str,
    value: &serde_json::Value,
    key: &str,
) -> Result<serde_json::Value> {
    let response = request(
        "POST",
        &format!(
            "{}{}",
            settings.deepseek.base_url.trim_end_matches('/'),
            path
        ),
        &[
            ("Content-Type", "application/json".into()),
            ("Authorization", format!("Bearer {key}")),
        ],
        &serde_json::to_vec(value)?,
        settings.request_timeout_seconds,
        settings.max_response_bytes,
    )?;
    if !(200..300).contains(&response.status) {
        bail!(
            "DeepSeek HTTP {}（请检查 API Key、余额与模型设置）",
            response.status
        );
    }
    Ok(serde_json::from_slice(&response.bytes)?)
}
