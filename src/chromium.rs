//! Standard on-demand browser for sites whose login cannot run in WebView2.
//! An application-owned profile and loopback-only DevTools connection are used;
//! personal browser profiles, cookies and credentials are never imported/exported.
use crate::{config::Paths, platform::wide, process::ProcessJob};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows::{core::*, Win32::Networking::WinHttp::*};

struct Internet(*mut c_void);
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
struct Cdp {
    socket: Internet,
    _connection: Internet,
    _session: Internet,
    next: u64,
}
impl Cdp {
    fn connect(port: u16, path: &str) -> Result<Self> {
        unsafe {
            let session = Internet(WinHttpOpen(
                PCWSTR(wide(crate::config::USER_AGENT).as_ptr()),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                None,
                None,
                0,
            ));
            if session.0.is_null() {
                bail!("浏览器连接初始化失败");
            }
            WinHttpSetTimeouts(session.0, 3000, 3000, 10000, 10000)?;
            let connection = Internet(WinHttpConnect(session.0, w!("127.0.0.1"), port, 0));
            if connection.0.is_null() {
                bail!("无法连接本机浏览器");
            }
            let request = Internet(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                PCWSTR(wide(path).as_ptr()),
                None,
                None,
                std::ptr::null(),
                WINHTTP_OPEN_REQUEST_FLAGS(0),
            ));
            if request.0.is_null() {
                bail!("浏览器连接创建失败");
            }
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, None)?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
            let socket = Internet(WinHttpWebSocketCompleteUpgrade(request.0, None));
            if socket.0.is_null() {
                bail!("浏览器连接升级失败");
            }
            // Upgraded WebSocket handles are independent of the HTTP request.
            Ok(Self {
                socket,
                _connection: connection,
                _session: session,
                next: 0,
            })
        }
    }
    fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<u64> {
        self.next += 1;
        let mut request = json!({"id":self.next,"method":method,"params":params});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        let bytes = serde_json::to_vec(&request)?;
        let error = unsafe {
            WinHttpWebSocketSend(
                self.socket.0,
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                Some(&bytes),
            )
        };
        if error != 0 {
            bail!("浏览器连接已关闭（{error}）");
        }
        Ok(self.next)
    }
    fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let id = self.send(method, params, session)?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let mut message = Vec::new();
            loop {
                let mut bytes = [0u8; 16384];
                let mut read = 0;
                let mut kind = WINHTTP_WEB_SOCKET_BUFFER_TYPE::default();
                let error = unsafe {
                    WinHttpWebSocketReceive(
                        self.socket.0,
                        bytes.as_mut_ptr().cast(),
                        bytes.len() as u32,
                        &mut read,
                        &mut kind,
                    )
                };
                if error != 0 {
                    bail!("浏览器未响应（{error}）");
                }
                if kind == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE {
                    bail!("浏览器已关闭");
                }
                message.extend_from_slice(&bytes[..read as usize]);
                if message.len() > 8 * 1024 * 1024 {
                    bail!("浏览器返回数据超过上限");
                }
                if kind == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE {
                    break;
                }
                if kind != WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE {
                    bail!("浏览器返回无效消息");
                }
            }
            let value: Value = serde_json::from_slice(&message)?;
            if value["id"].as_u64() == Some(id) {
                if value.get("error").is_some() {
                    bail!("浏览器请求失败：{method}");
                }
                return Ok(value["result"].clone());
            }
        }
        bail!("浏览器请求超时")
    }
}

pub fn open_in_chrome(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).context("原网页地址无效")?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        bail!("原网页必须是 HTTPS");
    }
    let exe = chrome_executable().context("未找到 Chrome")?;
    Command::new(exe)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("无法打开 Chrome")?;
    Ok(())
}
fn chrome_executable() -> Option<PathBuf> {
    for (variable, relative) in [
        ("ProgramFiles", "Google/Chrome/Application/chrome.exe"),
        ("ProgramFiles(x86)", "Google/Chrome/Application/chrome.exe"),
        ("LOCALAPPDATA", "Google/Chrome/Application/chrome.exe"),
    ] {
        if let Some(base) = std::env::var_os(variable) {
            let path = PathBuf::from(base).join(relative);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}
fn executable() -> Result<PathBuf> {
    for (variable, relative) in [
        ("ProgramFiles(x86)", "Microsoft/Edge/Application/msedge.exe"),
        ("ProgramFiles", "Microsoft/Edge/Application/msedge.exe"),
        ("ProgramFiles", "Google/Chrome/Application/chrome.exe"),
        ("LOCALAPPDATA", "Google/Chrome/Application/chrome.exe"),
    ] {
        if let Some(base) = std::env::var_os(variable) {
            let path = PathBuf::from(base).join(relative);
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    bail!("请先安装 Microsoft Edge 或 Google Chrome，再连接 Grok")
}
pub(crate) fn endpoint(text: &str) -> Result<(u16, String)> {
    let mut lines = text.lines();
    let port: u16 = lines.next().context("浏览器端口尚未就绪")?.parse()?;
    let path = lines.next().context("浏览器连接尚未就绪")?;
    if port == 0 || !path.starts_with("/devtools/browser/") || path.contains(['?', '#', '\r', '\n'])
    {
        bail!("无效的本机浏览器地址");
    }
    Ok((port, path.into()))
}
pub fn snapshot(paths: &Paths, url: &str, script: &str, login: bool) -> Result<Value> {
    snapshot_named(paths, "grok-browser", url, script, login)
}
pub fn snapshot_named(
    paths: &Paths,
    profile_name: &str,
    url: &str,
    script: &str,
    login: bool,
) -> Result<Value> {
    let parsed = url::Url::parse(url)?;
    if parsed.scheme() != "https"
        || !matches!(
            parsed.host_str(),
            Some("grok.com" | "chatgpt.com" | "claude.ai" | "github.com")
        )
    {
        bail!("账户连接仅支持内置供应商的 HTTPS 页面");
    }
    // The Grok login stays in this data-directory profile across program updates.
    let profile = paths.profile(profile_name);
    fs::create_dir_all(&profile)?;
    let _lock = crate::process::UpdateLock::acquire(&profile)
        .context("Grok 浏览器正在使用，请先完成登录并关闭连接窗口")?;
    let active_port = profile.join("DevToolsActivePort");
    if active_port.exists() {
        fs::remove_file(&active_port)?;
    }
    let mut command = Command::new(executable()?);
    command
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-mode",
            "--disable-session-crashed-bubble",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if login {
        // No automation/debugging switches during interactive authentication.
        command.args(["--new-window", url]);
    } else {
        command.args([
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--start-minimized",
            "about:blank",
        ]);
    }
    let mut child = command.spawn().context("无法启动 Grok 浏览器")?;
    let job = match ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let result = (|| -> Result<Value> {
        let start = Instant::now();
        if login {
            while start.elapsed() < Duration::from_secs(600) {
                if let Some(status) = child.try_wait()? {
                    if !status.success() {
                        bail!("Grok 浏览器异常退出，请更新 Edge 或 Chrome 后重试");
                    }
                    return Ok(json!({"login_window_closed":true}));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            bail!("Grok 登录窗口已超时，请重新连接");
        }
        let (port, path) = loop {
            if child.try_wait()?.is_some() {
                bail!("Grok 浏览器启动失败");
            }
            if let Ok(text) = fs::read_to_string(&active_port) {
                if let Ok(endpoint) = endpoint(&text) {
                    break endpoint;
                }
            }
            if start.elapsed() > Duration::from_secs(25) {
                bail!("Grok 浏览器启动超时");
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let mut cdp = Cdp::connect(port, &path)?;
        let result = (|| -> Result<Value> {
            let target = cdp.call(
                "Target.createTarget",
                json!({"url":url,"background":true}),
                None,
            )?;
            let attached = cdp.call(
                "Target.attachToTarget",
                json!({"targetId":target["targetId"],"flatten":true}),
                None,
            )?;
            let session = attached["sessionId"]
                .as_str()
                .context("浏览器页面创建失败")?;
            let start = Instant::now();
            let mut latest = Value::Null;
            // Execute only on the account site, never on OAuth/password pages.
            let allowed_host = url::Url::parse(url)?
                .host_str()
                .context("账户网址缺少主机")?
                .to_string();
            let expression = format!(
                "location.hostname==={}?({script}):({{ready:false,login:!!location.hostname}})",
                serde_json::to_string(&allowed_host)?
            );
            while start.elapsed() < Duration::from_secs(35) {
                let result = cdp.call(
                    "Runtime.evaluate",
                    json!({"expression":expression,"returnByValue":true,"awaitPromise":true}),
                    Some(session),
                )?;
                if result.get("exceptionDetails").is_some() {
                    bail!("Grok 页面读取失败");
                }
                latest = result["result"]["value"].clone();
                if latest["ready"] == true || latest["login"] == true {
                    return Ok(latest);
                }
                std::thread::sleep(Duration::from_millis(700));
            }
            if latest.is_null() {
                bail!("Grok 页面未加载");
            }
            Ok(latest)
        })();
        let _ = cdp.send("Browser.close", json!({}), None);
        let closing = Instant::now();
        while closing.elapsed() < Duration::from_secs(4) && child.try_wait()?.is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        result
    })();
    job.terminate();
    let _ = child.wait();
    let _ = fs::remove_file(active_port);
    result
}
