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
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("LightCalendarWebSession");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("日历 · 账户连接（完成登录后关闭窗口）"),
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
        if login {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let result = (|| -> Result<serde_json::Value> {
            if !pump_until(&rx, Duration::from_secs(45))? {
                bail!("页面无法加载，请检查网络");
            }
            if login {
                let start = Instant::now();
                while IsWindow(Some(hwnd)).as_bool() && start.elapsed() < Duration::from_secs(600) {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
                }
                return Ok(serde_json::json!({"login_window_closed":true}));
            }
            // Poll the bounded helper's DOM while an SPA hydrates; never poll from the resident widget.
            // Use only the scoped session's CSRF value; never return cookies to stdout or the model.
            let script = if profile == "mooc" && url.starts_with("https://www.icourse163.org/") {
                format!(
                    "window.__calendarCsrf={};\n{}",
                    serde_json::to_string(&mooc_csrf(&web).unwrap_or_default())?,
                    script
                )
            } else {
                script.to_string()
            };
            let start = Instant::now();
            let mut latest = serde_json::Value::Null;
            while start.elapsed() < Duration::from_secs(30) {
                let (tx, rx) = mpsc::channel();
                web.ExecuteScript(
                    PCWSTR(wide(&script).as_ptr()),
                    &ExecuteScriptCompletedHandler::create(Box::new(move |hr, s| {
                        let _ = tx.send((hr, s.to_string()));
                        Ok(())
                    })),
                )?;
                let (hr, text) = pump_until(&rx, Duration::from_secs(10))?;
                hr?;
                latest = serde_json::from_str(&text).context("页面返回无效数据")?;
                if latest.get("ready").and_then(|x| x.as_bool()) == Some(true) {
                    return Ok(latest);
                }
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(700));
                    let _ = tx.send(());
                });
                pump_until(&rx, Duration::from_secs(2))?;
            }
            Ok(latest)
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

pub fn run(paths: &Paths, profile: &str, url: &str, script: &str) -> Result<serde_json::Value> {
    let exe = std::env::current_exe()?;
    let bytes = crate::process::bounded(
        &exe,
        &["--web-snapshot".into(), profile.into(), url.into()],
        &paths.root,
        &[],
        Some(script.into()),
        Duration::from_secs(110),
        8 * 1024 * 1024,
    )?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    if let Some(e) = value.get("error").and_then(|e| e.as_str()) {
        bail!("{e}");
    }
    Ok(value)
}
