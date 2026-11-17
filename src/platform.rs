use anyhow::{bail, Context, Result};
use std::{fs, path::Path};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Security::Cryptography::*,
        System::{Registry::*, SystemInformation::*},
        UI::Input::KeyboardAndMouse::*,
    },
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
/// Shared resource handles live with the executable; no image decoder or file
/// lookup is needed while the app is running.
pub fn app_icon(
    instance: HINSTANCE,
    small: bool,
) -> Result<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let (x, y) = if small {
            (SM_CXSMICON, SM_CYSMICON)
        } else {
            (SM_CXICON, SM_CYICON)
        };
        Ok(HICON(
            LoadImageW(
                Some(instance),
                PCWSTR(crate::config::APP_ICON_RESOURCE_ID as usize as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(x),
                GetSystemMetrics(y),
                LR_SHARED,
            )?
            .0,
        ))
    }
}
pub fn parse_hotkey(text: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = MOD_NOREPEAT;
    let mut key = None;
    for s in text.split('+').map(|s| s.trim().to_uppercase()) {
        match s.as_str() {
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL,
            "ALT" => modifiers |= MOD_ALT,
            "SHIFT" => modifiers |= MOD_SHIFT,
            x if x.len() == 1 && x.as_bytes()[0].is_ascii_alphanumeric() => {
                if key.replace(x.as_bytes()[0] as u32).is_some() {
                    bail!("快捷键只能包含一个字母或数字");
                }
            }
            _ => bail!("快捷键格式应为 Ctrl+Alt+C"),
        }
    }
    let key = key.context("快捷键缺少按键")?;
    if modifiers == MOD_NOREPEAT {
        bail!("全局快捷键至少需要一个修饰键");
    }
    Ok((modifiers, key))
}
pub fn replace_file(from: &Path, to: &Path) -> Result<()> {
    use windows::Win32::Storage::FileSystem::*;
    unsafe {
        MoveFileExW(
            PCWSTR(wide(&from.to_string_lossy()).as_ptr()),
            PCWSTR(wide(&to.to_string_lossy()).as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )?;
    }
    Ok(())
}
pub fn protect(paths: &crate::config::Paths, secret: &str) -> Result<()> {
    seal(paths.secret(), secret, "Sifmo DeepSeek")
}
pub fn unprotect(paths: &crate::config::Paths) -> Result<String> {
    unseal(&paths.secret()).context("请先在设置中保存 DeepSeek API Key")
}
pub fn seal(path: impl AsRef<Path>, secret: &str, description: &str) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = secret.as_bytes();
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let wide_description = wide(description);
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR(wide_description.as_ptr()),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = fs::write(path, bytes);
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut _)));
        result?;
    }
    Ok(())
}
pub fn unseal(path: &Path) -> Result<String> {
    let mut data = fs::read(path)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = String::from_utf8(bytes.to_vec());
        std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut _)));
        data.fill(0);
        Ok(result?)
    }
}
pub fn startup(enabled: bool) -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let name = wide(crate::config::APP_NAME);
        let result = if enabled {
            let exe = std::env::current_exe()?;
            let value = wide(&format!("\"{}\" --startup", exe.display()));
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            RegSetValueExW(key, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(bytes)).ok()
        } else {
            let status = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            if status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                status.ok()
            }
        };
        // Remove the previous startup entry only after the new registration
        // succeeds, so an upgrade cannot launch both names after login.
        let result = result.and_then(|()| {
            let legacy = wide(crate::config::LEGACY_APP_NAME);
            let status = RegDeleteValueW(key, PCWSTR(legacy.as_ptr()));
            if status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                status.ok()
            }
        });
        let _ = RegCloseKey(key);
        result?;
    }
    Ok(())
}
pub fn boot_identity() -> String {
    unsafe {
        let mut value = 0u32;
        let mut size = 4u32;
        let result=RegGetValueW(HKEY_LOCAL_MACHINE,w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters"),w!("BootId"),RRF_RT_REG_DWORD,None,Some(&mut value as *mut _ as *mut _),Some(&mut size));
        if result.is_ok() {
            return format!("windows-boot:{value}");
        }
    }
    // This monotonic boot identifier survives app restarts, logoff, and sleep.
    // Round to a minute to absorb wall-clock call latency; keep the persisted
    // uptime to distinguish a genuine reboot even near the minute boundary.
    let uptime = unsafe { GetTickCount64() } / 1000;
    ((chrono::Utc::now().timestamp() - uptime as i64) / 60).to_string()
}
pub fn log(paths: &crate::config::Paths, message: &str) {
    use std::io::Write;
    let file = paths.root.join("logs").join("sifmo.log");
    if fs::metadata(&file).is_ok_and(|m| m.len() > 256 * 1024) {
        let previous = paths.root.join("logs").join("sifmo.previous.log");
        let _ = fs::remove_file(&previous);
        let _ = fs::rename(&file, previous);
    }
    if let Ok(mut f) = fs::OpenOptions::new().append(true).create(true).open(file) {
        let _ = writeln!(f, "{} {}", chrono::Utc::now().to_rfc3339(), message);
    }
}
