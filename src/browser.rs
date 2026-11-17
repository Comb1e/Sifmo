//! The WebView2 host exists only inside a bounded helper process.
use crate::{config::Paths, platform::wide};
use anyhow::{bail, Context, Result};
use std::{
    sync::mpsc,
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
unsafe fn store_saved_session(
    paths: &Paths,
    web: &ICoreWebView2,
    profile: &str,
    value: &serde_json::Value,
) {
    if !session_ready(profile, value) {
        return;
    }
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
    let url = format!("https://{host}/");
    let Ok(header) = host_cookies(web, &url) else {
        return;
    };
    let Some(header) = crate::syxt::cookie_header(&header) else {
        return;
    };
    let _ = crate::platform::seal(file, &header, label);
}
pub fn snapshot_failure(value: &serde_json::Value) -> Option<&str> {
    value
        .get("error")
        .and_then(|item| item.as_str())
        .filter(|text| !text.is_empty())
}
unsafe fn install_saved_cookies(paths: &Paths, web: &ICoreWebView2, profile: &str) {
    let (file, host) = match profile {
        "syxt" => (crate::syxt::session_file(paths), crate::syxt::COOKIE_HOST),
        "jwxt" => (crate::jwxt::session_file(paths), crate::jwxt::COOKIE_HOST),
        _ => return,
    };
    let Ok(header) = crate::platform::unseal(&file) else {
        return;
    };
    let Ok(manager) = web
        .cast::<ICoreWebView2_2>()
        .and_then(|view| view.CookieManager())
    else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let Some(expiry) = crate::syxt::persisted_cookie_expiry(now, true, 0.0) else {
        return;
    };
    let domain = wide(host);
    let path = wide("/");
    for (name, value) in crate::syxt::cookie_pairs(&header) {
        let name_w = wide(&name);
        let value_w = wide(&value);
        let Ok(cookie) = manager.CreateCookie(
            PCWSTR(name_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            PCWSTR(domain.as_ptr()),
            PCWSTR(path.as_ptr()),
        ) else {
            continue;
        };
        if cookie.SetExpires(expiry).is_err() {
            continue;
        }
        let _ = cookie.SetIsSecure(true);
        let _ = manager.AddOrUpdateCookie(&cookie);
    }
}
unsafe fn host_cookies(web: &ICoreWebView2, url: &str) -> Result<Vec<(String, String)>> {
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
    let mut pairs = Vec::new();
    for i in 0..count {
        let cookie = cookies.GetValueAtIndex(i)?;
        let mut session = BOOL(0);
        cookie.IsSession(&mut session)?;
        let mut expires = 0f64;
        cookie.Expires(&mut expires)?;
        if let Some(expiry) = crate::syxt::persisted_cookie_expiry(now, session.as_bool(), expires)
        {
            if cookie.SetExpires(expiry).is_ok() {
                let _ = manager.AddOrUpdateCookie(&cookie);
            }
        }
        let mut name = PWSTR::null();
        cookie.Name(&mut name)?;
        let name_text = name.to_string().unwrap_or_default();
        CoTaskMemFree(Some(name.0 as *const _));
        let mut value = PWSTR::null();
        cookie.Value(&mut value)?;
        let value_text = value.to_string().unwrap_or_default();
        CoTaskMemFree(Some(value.0 as *const _));
        pairs.push((name_text, value_text));
    }
    Ok(pairs)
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
) -> Result<serde_json::Value> {
    if profile == "grok" {
        return crate::chromium::snapshot(paths, url, script, login);
    }
    if profile.starts_with("subscription-") || profile == "codex-billing" {
        return crate::chromium::snapshot_named(paths, profile, url, script, login);
    }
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
        if profile == "syxt" || profile == "jwxt" {
            // The profile directory survives an exe update, but the login ticket is a
            // session cookie and a normal close deletes it. Put the saved ticket back
            // before navigation so this process is already logged in.
            install_saved_cookies(paths, &web, profile);
        }
        let (tx, rx) = mpsc::channel();
        let mut token = 0;
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut success = BOOL(0);
                if let Some(a) = args {
                    a.IsSuccess(&mut success)?;
                }
                let _ = tx.send(success.as_bool());
                Ok(())
            })),
            &mut token,
        )?;
        web.Navigate(PCWSTR(wide(url).as_ptr()))?;
        if login && profile != "jwxt" {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let result = (|| -> Result<serde_json::Value> {
            if !pump_until(&rx, Duration::from_secs(45))? {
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
                let limit = snapshot_poll_limit(login, profile, url);
                let pause = if login { 1000 } else { 400 };
                let start = Instant::now();
                let mut latest = serde_json::Value::Null;
                while start.elapsed() < limit && (!login || IsWindow(Some(hwnd)).as_bool()) {
                    match eval_script(&web, &script) {
                        Ok(value) => latest = value,
                        Err(_) if login => {}
                        Err(error) => return Err(error),
                    }
                    if profile == "jwxt" && latest["login"] == true {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                    if latest["ready"] == true && (!login || latest["login"] != true) {
                        break;
                    }
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(pause));
                        let _ = tx.send(());
                    });
                    let _ = pump_until(&rx, Duration::from_secs(2));
                }
                if login
                    && !IsWindow(Some(hwnd)).as_bool()
                    && !(latest["ready"] == true && latest["login"] != true)
                {
                    serde_json::json!({"login_window_closed":true})
                } else {
                    latest
                }
            };
            if profile == "syxt" || profile == "jwxt" {
                store_saved_session(paths, &web, profile, &value);
            }
            Ok(value)
        })();
        let _ = web.remove_NavigationCompleted(token);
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
    run_timed(paths, profile, url, script, Duration::from_secs(110))
}
pub fn run_timed(
    paths: &Paths,
    profile: &str,
    url: &str,
    script: &str,
    timeout: Duration,
) -> Result<serde_json::Value> {
    let exe = std::env::current_exe()?;
    let bytes = crate::process::bounded(
        &exe,
        &["--web-snapshot".into(), profile.into(), url.into()],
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
