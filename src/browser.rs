//! The WebView2 host exists only inside a bounded helper process.
use crate::{config::Paths, platform::wide};
use anyhow::{bail, Context, Result};
use std::{
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::{Com::*, LibraryLoader::*},
        UI::WindowsAndMessaging::*,
    },
};

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        let _ = DestroyWindow(hwnd);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
}
unsafe fn eval_script(web: &ICoreWebView2, script: &str) -> Result<serde_json::Value> {
    let (tx, rx) = mpsc::channel();
    web.ExecuteScript(
        PCWSTR(wide(script).as_ptr()),
        &ExecuteScriptCompletedHandler::create(Box::new(move |hr, text| {
            let _ = tx.send((hr, text.to_string()));
            Ok(())
        })),
    )?;
    let (hr, text) = pump_until(&rx, Duration::from_secs(10))?;
    hr?;
    serde_json::from_str(&text).context("页面返回无效数据")
}
fn session_ready(profile: &str, value: &serde_json::Value) -> bool {
    if value["ready"] != true || value["login"] == true {
        return false;
    }
    match profile {
        "syxt" => {
            let body = value["body"].as_str().unwrap_or("").trim_start();
            body.starts_with('{') || body.starts_with('[')
        }
        "jwxt" => value["term"]
            .as_str()
            .is_some_and(|term| !term.trim().is_empty()),
        _ => false,
    }
}
struct Secret(String);
impl Drop for Secret {
    fn drop(&mut self) {
        crate::syxt::wipe_secret(&mut self.0);
    }
}
fn wipe_login(captured: &mut Option<(String, String)>) {
    if let Some((_, password)) = captured.as_mut() {
        crate::syxt::wipe_secret(password);
    }
    *captured = None;
}
unsafe fn store_saved_session(
    paths: &Paths,
    web: &ICoreWebView2,
    profile: &str,
    value: &serde_json::Value,
    mut captured: Option<(String, String)>,
) {
    // A leftover WebVPN ticket is not a finished login. Seal it only after todos load.
    if !session_ready(profile, value) {
        wipe_login(&mut captured);
        return;
    }
    if profile == "syxt" {
        if let Some((username, password)) = captured.as_ref() {
            let _ = crate::syxt::seal_saved_login(paths, username, password);
        }
    }
    wipe_login(&mut captured);
    let (file, host, label) = match profile {
        "syxt" => (
            crate::syxt::session_file(paths),
            crate::syxt::COOKIE_HOST,
            "Sifmo Syxt",
        ),
        "jwxt" => (
            crate::jwxt::session_file(paths),
            crate::jwxt::COOKIE_HOST,
            "Sifmo Jwxt",
        ),
        _ => return,
    };
    let text = if profile == "syxt" {
        let Ok(cookies) = read_cookies(web, "") else {
            return;
        };
        let cookies: Vec<_> = cookies
            .into_iter()
            .filter_map(|cookie| {
                crate::syxt::SavedCookie::try_new(
                    cookie.name,
                    cookie.value,
                    cookie.domain,
                    cookie.path,
                    cookie.secure,
                    cookie.http_only,
                    cookie.expires,
                    cookie.same_site,
                )
            })
            .collect();
        let Some(text) = crate::syxt::encode_saved_cookies(&cookies) else {
            return;
        };
        text
    } else {
        let url = format!("https://{host}/");
        let Ok(cookies) = read_cookies(web, &url) else {
            return;
        };
        let shared: Vec<_> = cookies
            .iter()
            .filter_map(|cookie| {
                crate::syxt::SavedCookie::try_new(
                    cookie.name.clone(),
                    cookie.value.clone(),
                    cookie.domain.clone(),
                    cookie.path.clone(),
                    cookie.secure,
                    cookie.http_only,
                    cookie.expires,
                    cookie.same_site,
                )
            })
            .collect();
        // The shared jar stays JSON. The jwxt file keeps the header used for the next read.
        crate::syxt::merge_shared_session(paths, &shared);
        let pairs: Vec<_> = cookies
            .iter()
            .map(|cookie| (cookie.name.clone(), cookie.value.clone()))
            .collect();
        let Some(text) = crate::syxt::cookie_header(&pairs) else {
            return;
        };
        text
    };
    let _ = crate::platform::seal(file, &text, label);
}
pub fn snapshot_failure(value: &serde_json::Value) -> Option<&str> {
    value
        .get("error")
        .and_then(|item| item.as_str())
        .filter(|text| !text.is_empty())
}
unsafe fn install_saved_cookies(paths: &Paths, web: &ICoreWebView2, profile: &str) -> Vec<String> {
    let (file, legacy_domain) = match profile {
        "syxt" => (crate::syxt::session_file(paths), crate::syxt::COOKIE_HOST),
        "jwxt" => (crate::jwxt::session_file(paths), crate::jwxt::COOKIE_HOST),
        _ => return Vec::new(),
    };
    let Ok(text) = crate::platform::unseal(&file) else {
        return Vec::new();
    };
    let cookies = crate::syxt::decode_saved_cookies(&text, legacy_domain);
    let Ok(manager) = web
        .cast::<ICoreWebView2_2>()
        .and_then(|view| view.CookieManager())
    else {
        return Vec::new();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let mut names = Vec::new();
    for cookie in cookies {
        let name_w = wide(&cookie.name);
        let value_w = wide(&cookie.value);
        let domain_w = wide(&cookie.domain);
        let path_w = wide(&cookie.path);
        let Ok(created) = manager.CreateCookie(
            PCWSTR(name_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            PCWSTR(domain_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
        ) else {
            continue;
        };
        let expiry = crate::syxt::persisted_cookie_expiry(now, true, cookie.expires)
            .unwrap_or(cookie.expires);
        if expiry > 0.0 && created.SetExpires(expiry).is_err() {
            continue;
        }
        let _ = created.SetIsSecure(true);
        let _ = created.SetIsHttpOnly(cookie.http_only);
        let kind = match cookie.same_site {
            0 => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
            2 => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
            _ => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
        };
        let _ = created.SetSameSite(kind);
        if manager.AddOrUpdateCookie(&created).is_ok() && cookie.domain == legacy_domain {
            names.push(cookie.name);
        }
    }
    names
}
struct ReadCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    secure: bool,
    http_only: bool,
    expires: f64,
    same_site: i32,
}
unsafe fn read_cookies(web: &ICoreWebView2, url: &str) -> Result<Vec<ReadCookie>> {
    read_cookies_ext(web, url, true)
}
unsafe fn read_cookies_ext(
    web: &ICoreWebView2,
    url: &str,
    extend_session: bool,
) -> Result<Vec<ReadCookie>> {
    let manager = web.cast::<ICoreWebView2_2>()?.CookieManager()?;
    let (tx, rx) = mpsc::channel();
    let url = wide(url);
    manager.GetCookies(
        PCWSTR(url.as_ptr()),
        &GetCookiesCompletedHandler::create(Box::new(move |hr, cookies| {
            let _ = tx.send((hr, cookies));
            Ok(())
        })),
    )?;
    let (hr, cookies) = pump_until(&rx, Duration::from_secs(5))?;
    hr?;
    let Some(cookies) = cookies else {
        return Ok(Vec::new());
    };
    let mut count = 0;
    cookies.Count(&mut count)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let mut found = Vec::new();
    for i in 0..count {
        if found.len() == 128 {
            break;
        }
        let cookie = cookies.GetValueAtIndex(i)?;
        let mut session = BOOL(0);
        cookie.IsSession(&mut session)?;
        let mut expires = 0f64;
        cookie.Expires(&mut expires)?;
        if extend_session {
            if let Some(expiry) =
                crate::syxt::persisted_cookie_expiry(now, session.as_bool(), expires)
            {
                if cookie.SetExpires(expiry).is_ok() {
                    let _ = manager.AddOrUpdateCookie(&cookie);
                    expires = expiry;
                }
            }
        }
        let name = take_pwstr(|slot| unsafe { cookie.Name(slot) })?;
        let value = take_pwstr(|slot| unsafe { cookie.Value(slot) })?;
        let domain = take_pwstr(|slot| unsafe { cookie.Domain(slot) })?;
        let path = take_pwstr(|slot| unsafe { cookie.Path(slot) })?;
        let mut secure = BOOL(0);
        cookie.IsSecure(&mut secure)?;
        let mut http_only = BOOL(0);
        cookie.IsHttpOnly(&mut http_only)?;
        let mut same_site = COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX;
        cookie.SameSite(&mut same_site)?;
        found.push(ReadCookie {
            name,
            value,
            domain,
            path,
            secure: secure.as_bool(),
            http_only: http_only.as_bool(),
            expires,
            same_site: same_site.0,
        });
    }
    if found.len() > 32 {
        found.sort_by_key(|cookie| usize::from(!is_vpn_ticket(&cookie.name)));
        found.truncate(32);
    }
    Ok(found)
}
fn is_vpn_ticket(name: &str) -> bool {
    name.to_ascii_lowercase().contains("wengine_vpn_ticket")
}
/// Host-only WebVPN tickets are stored on `webvpn.xjtu.edu.cn` with path `/`.
/// An empty domain does not match that row.
pub(crate) fn vpn_ticket_delete_keys(domain: &str, path: &str) -> Vec<(String, String)> {
    let host = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if host != "webvpn.xjtu.edu.cn" {
        return Vec::new();
    }
    let path = if path.is_empty() { "/" } else { path };
    vec![
        (host.clone(), path.to_string()),
        (format!(".{host}"), path.to_string()),
    ]
}
/// Delete a leftover WebVPN ticket before the WebView process loads the jar.
/// A later in-process delete does not stop that process from sending the row
/// it already read.
pub(crate) fn purge_stale_vpn_tickets(profile_dir: &std::path::Path) -> rusqlite::Result<usize> {
    let mut deleted = 0;
    for db in [
        profile_dir
            .join("EBWebView")
            .join("Default")
            .join("Network")
            .join("Cookies"),
        profile_dir
            .join("EBWebView")
            .join("Default")
            .join("Cookies"),
    ] {
        if !db.is_file() {
            continue;
        }
        let conn = rusqlite::Connection::open(&db)?;
        conn.busy_timeout(Duration::from_millis(500))?;
        deleted += conn.execute(
            "DELETE FROM cookies WHERE host_key IN (?1, ?2) AND name LIKE '%wengine_vpn_ticket%'",
            ["webvpn.xjtu.edu.cn", ".webvpn.xjtu.edu.cn"],
        )?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    Ok(deleted)
}
unsafe fn delete_vpn_ticket(manager: &ICoreWebView2CookieManager, cookie: &ReadCookie) {
    let name = wide(&cookie.name);
    let uri = wide("https://webvpn.xjtu.edu.cn/");
    let _ = manager.DeleteCookies(PCWSTR(name.as_ptr()), PCWSTR(uri.as_ptr()));
    for (domain, path) in vpn_ticket_delete_keys(&cookie.domain, &cookie.path) {
        let domain_w = wide(&domain);
        let path_w = wide(&path);
        let _ = manager.DeleteCookiesWithDomainAndPath(
            PCWSTR(name.as_ptr()),
            PCWSTR(domain_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
        );
        let value = wide("x");
        if let Ok(created) = manager.CreateCookie(
            PCWSTR(name.as_ptr()),
            PCWSTR(value.as_ptr()),
            PCWSTR(domain_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
        ) {
            let _ = manager.DeleteCookie(&created);
        }
    }
}
unsafe fn clear_host_cookies(web: &ICoreWebView2, host: &str) {
    let Ok(manager) = web
        .cast::<ICoreWebView2_2>()
        .and_then(|view| view.CookieManager())
    else {
        return;
    };
    let Ok(mut cookies) = read_cookies_ext(web, &format!("https://{host}/"), false) else {
        return;
    };
    for cookie in &mut cookies {
        let domain = cookie
            .domain
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if domain == host || domain.ends_with(&format!(".{host}")) {
            let name = wide(&cookie.name);
            let domain_w = wide(&cookie.domain);
            let path = if cookie.path.is_empty() {
                "/"
            } else {
                cookie.path.as_str()
            };
            let path_w = wide(path);
            let _ = manager.DeleteCookiesWithDomainAndPath(
                PCWSTR(name.as_ptr()),
                PCWSTR(domain_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
            );
        }
        crate::syxt::wipe_secret(&mut cookie.value);
    }
}
unsafe fn clear_vpn_tickets(web: &ICoreWebView2) {
    let Ok(manager) = web
        .cast::<ICoreWebView2_2>()
        .and_then(|view| view.CookieManager())
    else {
        return;
    };
    // about:blank opens the jar without sending the ticket to WebVPN.
    let _ = navigate_to(web, "about:blank", Duration::from_secs(5));
    let start = Instant::now();
    let mut saw_store = false;
    while start.elapsed() < Duration::from_secs(2) {
        let Ok(cookies) = read_cookies_ext(web, "", false) else {
            return;
        };
        if cookies
            .iter()
            .any(|cookie| cookie.domain.contains("xjtu.edu.cn"))
        {
            saw_store = true;
        }
        let tickets: Vec<_> = cookies
            .into_iter()
            .filter(|cookie| is_vpn_ticket(&cookie.name))
            .collect();
        if tickets.is_empty() && saw_store {
            return;
        }
        for cookie in &tickets {
            delete_vpn_ticket(&manager, cookie);
        }
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send(());
        });
        let _ = pump_until(&rx, Duration::from_millis(200));
    }
}
unsafe fn take_pwstr(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> Result<String> {
    let mut slot = PWSTR::null();
    read(&mut slot)?;
    let text = slot.to_string().unwrap_or_default();
    if !slot.0.is_null() {
        CoTaskMemFree(Some(slot.0 as *const _));
    }
    Ok(text)
}
unsafe fn page_url(web: &ICoreWebView2) -> String {
    take_pwstr(|slot| unsafe { web.Source(slot) }).unwrap_or_default()
}
unsafe fn install_document_script(web: &ICoreWebView2, script: &str) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    web.AddScriptToExecuteOnDocumentCreated(
        PCWSTR(wide(script).as_ptr()),
        &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |hr, _id| {
            let _ = tx.send(hr);
            Ok(())
        })),
    )?;
    pump_until(&rx, Duration::from_secs(5))?
        .ok()
        .context("登录脚本没有装上")?;
    Ok(())
}
unsafe fn post_saved_login(
    web: &ICoreWebView2,
    username: &str,
    password: &str,
    submit: bool,
) -> Result<()> {
    let payload = serde_json::json!({
        "sifmo": "syxt-fill",
        "username": username,
        "password": password,
        "submit": submit,
    });
    let mut text = payload.to_string();
    let mut units = wide(&text);
    let result = web.PostWebMessageAsJson(PCWSTR(units.as_ptr()));
    units.fill(0);
    crate::syxt::wipe_secret(&mut text);
    result.map_err(Into::into)
}
fn sealed_replay_header(paths: &Paths, url: &str) -> Option<String> {
    let text = crate::platform::unseal(&crate::syxt::session_file(paths)).ok()?;
    let cookies = crate::syxt::decode_saved_cookies(&text, crate::syxt::COOKIE_HOST);
    crate::syxt::cookies_for_url(&cookies, url)
}
fn sealed_session_present(paths: &Paths, profile: &str) -> bool {
    let file = if profile == "syxt" {
        crate::syxt::session_file(paths)
    } else if profile == "jwxt" {
        crate::jwxt::session_file(paths)
    } else {
        return false;
    };
    crate::platform::unseal(&file)
        .ok()
        .is_some_and(|text| !text.trim().is_empty())
}
unsafe fn navigate_to(web: &ICoreWebView2, url: &str, timeout: Duration) -> Result<bool> {
    let (tx, rx) = mpsc::channel();
    let mut token = 0i64;
    web.add_NavigationCompleted(
        &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let mut success = BOOL(0);
            if let Some(args) = args {
                unsafe { args.IsSuccess(&mut success)? };
            }
            let _ = tx.send(success.as_bool());
            Ok(())
        })),
        &mut token,
    )?;
    let started = web.Navigate(PCWSTR(wide(url).as_ptr()));
    let result = if let Err(error) = started {
        Err(anyhow::Error::from(error))
    } else {
        pump_until(&rx, timeout)
    };
    let _ = web.remove_NavigationCompleted(token);
    result
}
unsafe fn cookies_landed(web: &ICoreWebView2, url: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if let Ok(found) = read_cookies(web, url) {
            if names
                .iter()
                .any(|name| found.iter().any(|cookie| cookie.name == *name))
            {
                return true;
            }
        }
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send(());
        });
        let _ = pump_until(&rx, Duration::from_millis(200));
    }
    false
}
fn pump_until<T>(rx: &mpsc::Receiver<T>, timeout: Duration) -> Result<T> {
    let start = Instant::now();
    loop {
        match rx.try_recv() {
            Ok(v) => return Ok(v),
            Err(mpsc::TryRecvError::Disconnected) => bail!("浏览器回调已断开"),
            _ => {}
        }
        if start.elapsed() > timeout {
            bail!("页面加载超时");
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = MsgWaitForMultipleObjects(None, false, 30, QS_ALLINPUT);
        }
    }
}
unsafe fn mooc_csrf(web: &ICoreWebView2) -> Result<String> {
    let manager = web.cast::<ICoreWebView2_2>()?.CookieManager()?;
    let (tx, rx) = mpsc::channel();
    manager.GetCookies(
        w!("https://www.icourse163.org/"),
        &GetCookiesCompletedHandler::create(Box::new(move |hr, cookies| {
            let _ = tx.send((hr, cookies));
            Ok(())
        })),
    )?;
    let (hr, cookies) = pump_until(&rx, Duration::from_secs(5))?;
    hr?;
    if let Some(cookies) = cookies {
        let mut count = 0;
        cookies.Count(&mut count)?;
        for i in 0..count {
            let cookie = cookies.GetValueAtIndex(i)?;
            let mut name = PWSTR::null();
            cookie.Name(&mut name)?;
            let name_text = name.to_string().unwrap_or_default();
            CoTaskMemFree(Some(name.0 as *const _));
            if name_text != "NTESSTUDYSI" {
                continue;
            }
            let mut value = PWSTR::null();
            cookie.Value(&mut value)?;
            let text = value.to_string().unwrap_or_default();
            CoTaskMemFree(Some(value.0 as *const _));
            return Ok(text);
        }
    }
    Ok(String::new())
}
pub fn snapshot(
    paths: &Paths,
    profile: &str,
    url: &str,
    script: &str,
    login: bool,
    quiet_login: bool,
    autofill: bool,
) -> Result<serde_json::Value> {
    if profile == "grok" {
        return crate::chromium::snapshot(paths, url, script, login);
    }
    if profile.starts_with("subscription-") || profile == "codex-billing" {
        return crate::chromium::snapshot_named(paths, profile, url, script, login);
    }
    let mut saved_username = String::new();
    let mut saved_password = String::new();
    if autofill {
        let mut text = crate::platform::unseal(&crate::syxt::credentials_file(paths))?;
        let decoded = crate::syxt::decode_saved_login(&text);
        crate::syxt::wipe_secret(&mut text);
        let Some((username, password)) = decoded else {
            bail!("NeedsLogin: 请在设置中连接思源学堂");
        };
        saved_username = username;
        saved_password = password;
    }
    let saved_password = Secret(saved_password);
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class_name = wide(crate::config::WEB_SESSION_CLASS);
        let class = PCWSTR(class_name.as_ptr());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: crate::platform::app_icon(instance, false)?,
            hIconSm: crate::platform::app_icon(instance, true)?,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            if profile == "syxt" {
                w!("Sifmo · 思源学堂")
            } else if profile == "jwxt" {
                w!("Sifmo · 本研课表")
            } else {
                w!("Sifmo · 账户连接（完成登录后关闭窗口）")
            },
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1080,
            780,
            None,
            None,
            Some(instance),
            None,
        )?;
        // Login cookies stay in this data-directory profile across program updates.
        let user_dir = paths.profile(profile);
        std::fs::create_dir_all(&user_dir)?;
        if profile == "syxt" && (login || autofill) {
            // Drop the ticket row before this process reads the cookie store.
            let _ = purge_stale_vpn_tickets(&user_dir);
        }
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentWithOptions(
            None,
            PCWSTR(wide(&user_dir.to_string_lossy()).as_ptr()),
            None,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                let _ = tx.send((hr, env));
                Ok(())
            })),
        )?;
        let (hr, env) = pump_until(&rx, Duration::from_secs(30))?;
        hr?;
        let env = env.context("WebView2 Runtime 不可用")?;
        let (tx, rx) = mpsc::channel();
        env.CreateCoreWebView2Controller(
            hwnd,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, c| {
                let _ = tx.send((hr, c));
                Ok(())
            })),
        )?;
        let (hr, c) = pump_until(&rx, Duration::from_secs(30))?;
        hr?;
        let controller = c.context("浏览器创建失败")?;
        let web = controller.CoreWebView2()?;
        controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: 1040,
            bottom: 700,
        })?;
        controller.SetIsVisible(true)?;
        web.Settings()?.SetAreDevToolsEnabled(false)?;
        if profile == "syxt" || autofill {
            let _ = web.Settings()?.SetIsWebMessageEnabled(true);
        }
        let captured = Arc::new(Mutex::new(None));
        let mut message_token = None;
        if profile == "syxt" {
            let _ = install_document_script(&web, include_str!("../assets/syxt_login_capture.js"));
            let captured_for_page = captured.clone();
            let mut token = 0i64;
            if web
                .add_WebMessageReceived(
                    &WebMessageReceivedEventHandler::create(Box::new(move |_view, args| {
                        if let Some(args) = args {
                            let mut raw =
                                take_pwstr(|slot| args.WebMessageAsJson(slot)).unwrap_or_default();
                            let source = take_pwstr(|slot| args.Source(slot)).unwrap_or_default();
                            if let Some(login) = crate::syxt::saved_login_from_page(&source, &raw) {
                                if let Ok(mut slot) = captured_for_page.lock() {
                                    *slot = Some(login);
                                }
                            }
                            crate::syxt::wipe_secret(&mut raw);
                        }
                        Ok(())
                    })),
                    &mut token,
                )
                .is_ok()
            {
                message_token = Some(token);
            }
        }
        if autofill {
            let _ = install_document_script(&web, include_str!("../assets/syxt_login_fill.js"));
        }
        let mut replay_token = None;
        // Interactive login must use the jar the portal just set. Forcing an older
        // Cookie header here consumes the one-time login and the portal asks again.
        // Automatic sign-in also skips the old ticket; it is already rejected.
        if profile == "syxt" && !login && !autofill {
            if let Some(header) = sealed_replay_header(paths, url) {
                let filter = wide("https://webvpn.xjtu.edu.cn/*");
                web.AddWebResourceRequestedFilter(
                    PCWSTR(filter.as_ptr()),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                )?;
                let mut token = 0i64;
                web.add_WebResourceRequested(
                    &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                        if let Some(args) = args {
                            if let Ok(request) = args.Request() {
                                if let Ok(headers) = request.Headers() {
                                    let value = wide(&header);
                                    let _ = headers.SetHeader(w!("Cookie"), PCWSTR(value.as_ptr()));
                                }
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
                replay_token = Some(token);
            }
        }
        let mut ticket_landed = false;
        if profile == "jwxt" {
            // Reuse the sealed 思源 WebVPN jar. Do not purge its ticket: this window
            // is the same portal, and --login on the syxt profile would delete it.
            // Opening the host first lets the portal mint an anonymous ticket.
            // That ticket is sent together with the sealed one and the timetable
            // is bounced to the portal login. Remove the anonymous jar, then install.
            let have_syxt = sealed_session_present(paths, "syxt");
            let have_jwxt = !login && !autofill && sealed_session_present(paths, "jwxt");
            if have_syxt || have_jwxt {
                if let Some(header) = sealed_replay_header(paths, url) {
                    let filter = wide("https://webvpn.xjtu.edu.cn/*");
                    if web
                        .AddWebResourceRequestedFilter(
                            PCWSTR(filter.as_ptr()),
                            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                        )
                        .is_ok()
                    {
                        let mut token = 0i64;
                        if web
                            .add_WebResourceRequested(
                                &WebResourceRequestedEventHandler::create(Box::new(
                                    move |_, args| {
                                        if let Some(args) = args {
                                            if let Ok(request) = args.Request() {
                                                if let Ok(headers) = request.Headers() {
                                                    let value = wide(&header);
                                                    let _ = headers.SetHeader(
                                                        w!("Cookie"),
                                                        PCWSTR(value.as_ptr()),
                                                    );
                                                }
                                            }
                                        }
                                        Ok(())
                                    },
                                )),
                                &mut token,
                            )
                            .is_ok()
                        {
                            replay_token = Some(token);
                        }
                    }
                }
                let host = format!("https://{}/", crate::syxt::COOKIE_HOST);
                let _ = navigate_to(&web, &host, Duration::from_secs(8));
                clear_host_cookies(&web, crate::syxt::COOKIE_HOST);
                let mut names = if have_syxt {
                    install_saved_cookies(paths, &web, "syxt")
                } else {
                    Vec::new()
                };
                if have_jwxt {
                    names.extend(install_saved_cookies(paths, &web, "jwxt"));
                }
                let tickets: Vec<_> = names
                    .into_iter()
                    .filter(|name| is_vpn_ticket(name))
                    .collect();
                ticket_landed = cookies_landed(&web, url, &tickets);
                if ticket_landed {
                    if let Some(token) = replay_token.take() {
                        let _ = web.remove_WebResourceRequested(token);
                    }
                }
            }
        } else if !login && !autofill && profile == "syxt" && sealed_session_present(paths, profile)
        {
            // A cookie written before its host has been opened is dropped. Open the host,
            // put the sealed ticket back, and only then request the signed-in page.
            let _ = navigate_to(
                &web,
                &format!("https://{}/", crate::syxt::COOKIE_HOST),
                Duration::from_secs(8),
            );
            let names = install_saved_cookies(paths, &web, profile);
            // Once the jar has the ticket, stop replacing Cookie. A hop can rotate it,
            // and the sealed header would otherwise overwrite that new value.
            if cookies_landed(&web, url, &names) {
                if let Some(token) = replay_token.take() {
                    let _ = web.remove_WebResourceRequested(token);
                }
            }
        }
        if profile == "syxt" && (login || autofill) {
            // A leftover ticket makes the portal stay on /login instead of
            // forwarding to 统一身份认证. Drop it, then submit only on that form.
            clear_vpn_tickets(&web);
        }
        if login && !autofill && profile != "jwxt" {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let result = (|| -> Result<serde_json::Value> {
            if !navigate_to(&web, url, Duration::from_secs(45))? {
                bail!("页面无法加载，请检查网络");
            }
            let value = if login && script.is_empty() {
                let start = Instant::now();
                while IsWindow(Some(hwnd)).as_bool() && start.elapsed() < Duration::from_secs(600) {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
                }
                serde_json::json!({"login_window_closed":true})
            } else {
                // Poll the bounded helper's DOM while an SPA hydrates; never poll from the resident widget.
                // Use only the scoped session's CSRF value; never return cookies to stdout or the model.
                let script = if profile == "mooc" && url.starts_with("https://www.icourse163.org/")
                {
                    format!(
                        "window.__sifmoCsrf={};\n{}",
                        serde_json::to_string(&mooc_csrf(&web).unwrap_or_default())?,
                        script
                    )
                } else {
                    script.to_string()
                };
                let mut limit = if profile == "jwxt" && login {
                    Duration::from_secs(600)
                } else if autofill {
                    Duration::from_secs(crate::config::SYXT_BROWSER_TIMEOUT_SECONDS)
                } else {
                    snapshot_poll_limit(login, profile, url)
                };
                let pause = if login || autofill { 1000 } else { 400 };
                let start = Instant::now();
                let mut latest = serde_json::Value::Null;
                let mut posts = 0u32;
                let mut first_post: Option<Instant> = None;
                let mut submit_at: Option<Instant> = None;
                let mut cleared_jwxt_ticket = false;
                while start.elapsed() < limit && IsWindow(Some(hwnd)).as_bool() {
                    match eval_script(&web, &script) {
                        Ok(value) => latest = value,
                        Err(_) if login || autofill => {}
                        Err(error) => return Err(error),
                    }
                    let page = page_url(&web);
                    if ticket_landed
                        && jwxt_ticket_on_login(
                            profile,
                            &page,
                            latest["login"] == true,
                            cleared_jwxt_ticket,
                        ) == JwxtTicket::ClearOnce
                    {
                        // Only the portal login means this ticket was rejected.
                        // A proxied CAS page still needs it. Dropping it there
                        // sends the next navigation back to the portal login.
                        clear_vpn_tickets(&web);
                        cleared_jwxt_ticket = true;
                        let _ = navigate_to(&web, url, Duration::from_secs(45));
                    } else if autofill {
                        let filled = latest["filled"].as_str().unwrap_or("");
                        if filled == "submit" && submit_at.is_none() {
                            submit_at = Some(Instant::now());
                        }
                        let waited_ms = if filled == "submit" {
                            submit_at
                                .map(|at| at.elapsed().as_millis() as u64)
                                .unwrap_or(0)
                        } else {
                            first_post
                                .map(|at| at.elapsed().as_millis() as u64)
                                .unwrap_or(0)
                        };
                        let on_cas = crate::syxt::cas_credential_page(&page);
                        let action = crate::syxt::login_fill(
                            on_cas,
                            latest["challenge"] == true,
                            filled,
                            posts,
                            waited_ms,
                        );
                        if matches!(
                            action,
                            crate::syxt::LoginFill::Submit | crate::syxt::LoginFill::FillOnly
                        ) && on_cas
                        {
                            let _ = post_saved_login(
                                &web,
                                &saved_username,
                                &saved_password.0,
                                action == crate::syxt::LoginFill::Submit,
                            );
                            posts = posts.saturating_add(1);
                            if first_post.is_none() {
                                first_post = Some(Instant::now());
                            }
                        }
                        if matches!(
                            action,
                            crate::syxt::LoginFill::Reveal | crate::syxt::LoginFill::FillOnly
                        ) || (profile == "jwxt"
                            && latest["login"] == true
                            && !on_cas
                            && !webvpn_portal_login(&page))
                        {
                            let _ = ShowWindow(hwnd, SW_SHOW);
                            if autofill {
                                limit = Duration::from_secs(600);
                            }
                        }
                    } else if !quiet_login
                        && (profile == "jwxt" || profile == "syxt")
                        && latest["login"] == true
                    {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                    if latest["ready"] == true && (!login || latest["login"] != true) {
                        break;
                    }
                    if quiet_login && latest["login"] == true {
                        break;
                    }
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(pause));
                        let _ = tx.send(());
                    });
                    let _ = pump_until(&rx, Duration::from_secs(2));
                }
                if (login || autofill)
                    && !IsWindow(Some(hwnd)).as_bool()
                    && !(latest["ready"] == true && latest["login"] != true)
                {
                    serde_json::json!({"login_window_closed":true})
                } else {
                    latest
                }
            };
            if profile == "syxt" || profile == "jwxt" {
                let taken = captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take();
                store_saved_session(paths, &web, profile, &value, taken);
            }
            Ok(value)
        })();
        if let Some(token) = message_token {
            let _ = web.remove_WebMessageReceived(token);
        }
        if let Some((_, mut password)) = captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            crate::syxt::wipe_secret(&mut password);
        }
        if let Some(token) = replay_token {
            let _ = web.remove_WebResourceRequested(token);
        }
        let _ = controller.Close();
        drop(web);
        drop(controller);
        drop(env);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        // Allow the runtime to finish normal shutdown before this isolated host exits.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        CoUninitialize();
        result
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JwxtTicket {
    Keep,
    ClearOnce,
}

/// Drop a rejected ticket only on the WebVPN portal login.
/// The proxied 统一身份认证 page is still `webvpn.xjtu.edu.cn` and needs that ticket.
/// 思源 login has its own purge and is left alone here.
pub(crate) fn jwxt_ticket_on_login(
    profile: &str,
    page: &str,
    asks_login: bool,
    cleared: bool,
) -> JwxtTicket {
    if profile == "jwxt" && asks_login && !cleared && webvpn_portal_login(page) {
        JwxtTicket::ClearOnce
    } else {
        JwxtTicket::Keep
    }
}

fn webvpn_portal_login(page: &str) -> bool {
    let Ok(url) = url::Url::parse(page) else {
        return false;
    };
    if url.scheme() != "https" || url.host_str() != Some(crate::syxt::COOKIE_HOST) {
        return false;
    }
    let path = url.path();
    path == "/login" || path.starts_with("/login/")
}

/// Course outline calls often return just after the generic page budget.
/// Login waits for the person. Catalogue and other pages keep the short poll.
pub(crate) fn snapshot_poll_limit(login: bool, profile: &str, url: &str) -> Duration {
    if login {
        Duration::from_secs(600)
    } else if profile == "mooc" && (url.contains("/learn/") || url.contains("/spoc/learn/")) {
        Duration::from_secs(45)
    } else {
        Duration::from_secs(20)
    }
}
pub fn run(paths: &Paths, profile: &str, url: &str, script: &str) -> Result<serde_json::Value> {
    run_timed(paths, profile, url, script, Duration::from_secs(110), false)
}
pub fn replay_saved_login(paths: &Paths) -> Result<serde_json::Value> {
    let exe = std::env::current_exe()?;
    let bytes = crate::process::bounded(
        &exe,
        &["--syxt-relogin".into()],
        &paths.root,
        &[],
        None,
        Duration::from_secs(660),
        8 * 1024 * 1024,
    )?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    if let Some(error) = snapshot_failure(&value) {
        bail!("{error}");
    }
    Ok(value)
}
pub fn run_timed(
    paths: &Paths,
    profile: &str,
    url: &str,
    script: &str,
    timeout: Duration,
    quiet_login: bool,
) -> Result<serde_json::Value> {
    let exe = std::env::current_exe()?;
    let mut args = vec!["--web-snapshot".into(), profile.into(), url.into()];
    if quiet_login {
        args.push("quiet".into());
    }
    let bytes = crate::process::bounded(
        &exe,
        &args,
        &paths.root,
        &[],
        Some(script.into()),
        timeout,
        8 * 1024 * 1024,
    )?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    if let Some(e) = snapshot_failure(&value) {
        bail!("{e}");
    }
    Ok(value)
}
