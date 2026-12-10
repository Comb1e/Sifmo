//! 思源学堂 2.0 todos, read through the XJTU WebVPN session.
use crate::{config::SYXT_TODO_LIMIT, model::*};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

/// Published WebVPN host ciphertext for `lms.xjtu.edu.cn`.
/// The prefix is the hex IV `wrdvpnisthebest!`; the suffix is the ohmyXJTU test vector.
const LMS_CIPHER: &str = "77726476706e69737468656265737421fcfa52d23f3a7c45300d8db9d6562d";

pub fn login_url() -> String {
    proxied("/user/index")
}

pub fn todos_url() -> String {
    proxied("/api/todos?no-intercept=true")
}

fn proxied(path: &str) -> String {
    format!("https://webvpn.xjtu.edu.cn/https/{LMS_CIPHER}{path}")
}

const VPN_PREFIX: &str = "77726476706e69737468656265737421";
const VPN_KEY: &[u8; 16] = b"wrdvpnisthebest!";

/// Rewrite one school `http`/`https` URL onto `webvpn.xjtu.edu.cn`.
/// An address that is already on that host is returned unchanged.
/// The host cipher is AES-128-CFB with the public WebVPN key and IV.
pub fn webvpn_url(raw: &str) -> Result<String> {
    let parsed = url::Url::parse(raw).context("学校地址无法识别")?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("学校地址无法识别");
    }
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        bail!("学校地址无法识别");
    }
    let host = parsed
        .host_str()
        .context("学校地址无法识别")?
        .to_ascii_lowercase();
    if host == COOKIE_HOST {
        if scheme == "https" {
            return Ok(raw.to_string());
        }
        bail!("学校地址无法识别");
    }
    if !(host == "xjtu.edu.cn" || host.ends_with(".xjtu.edu.cn")) {
        bail!("学校地址无法识别");
    }
    let port = parsed
        .port()
        .map(|port| format!("-{port}"))
        .unwrap_or_default();
    let path = parsed.path().trim_start_matches('/');
    let query = parsed
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    let cipher = encrypt_host(&host)?;
    Ok(format!(
        "https://{COOKIE_HOST}/{scheme}{port}/{VPN_PREFIX}{cipher}/{path}{query}"
    ))
}

fn encrypt_host(host: &str) -> Result<String> {
    let plain = host.as_bytes();
    if plain.is_empty() || plain.len() > 253 {
        bail!("学校地址无法识别");
    }
    use windows::Win32::Security::Cryptography::{
        BCryptEncrypt, BCryptGenerateSymmetricKey, BCryptGetProperty, BCryptOpenAlgorithmProvider,
        BCryptSetProperty, BCRYPT_AES_ALGORITHM, BCRYPT_ALG_HANDLE, BCRYPT_CHAINING_MODE,
        BCRYPT_CHAIN_MODE_ECB, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_OBJECT_LENGTH,
    };
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        let status =
            BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_AES_ALGORITHM, None, Default::default());
        if status.0 != 0 {
            bail!("WebVPN 地址无法生成");
        }
        let alg = CloseAlg(alg);
        let mode = wide_property(BCRYPT_CHAIN_MODE_ECB);
        let status = BCryptSetProperty((*alg).into(), BCRYPT_CHAINING_MODE, &mode, 0);
        if status.0 != 0 {
            bail!("WebVPN 地址无法生成");
        }
        let mut len_buf = [0u8; 4];
        let mut written = 0u32;
        let status = BCryptGetProperty(
            (*alg).into(),
            BCRYPT_OBJECT_LENGTH,
            Some(&mut len_buf),
            &mut written,
            0,
        );
        if status.0 != 0 || written != 4 {
            bail!("WebVPN 地址无法生成");
        }
        let object_len = usize::try_from(u32::from_le_bytes(len_buf)).unwrap_or(0);
        if object_len == 0 || object_len > 1_048_576 {
            bail!("WebVPN 地址无法生成");
        }
        let mut object = vec![0u8; object_len];
        let mut key = BCRYPT_KEY_HANDLE::default();
        let status = BCryptGenerateSymmetricKey(*alg, &mut key, Some(&mut object), VPN_KEY, 0);
        if status.0 != 0 {
            bail!("WebVPN 地址无法生成");
        }
        let key = CloseKey(key);
        let mut shift = *VPN_KEY;
        let mut out = Vec::with_capacity(plain.len());
        let mut offset = 0;
        while offset < plain.len() {
            let mut keystream = [0u8; 16];
            let mut out_len = 0u32;
            let status = BCryptEncrypt(
                *key,
                Some(&shift),
                None,
                None,
                Some(&mut keystream),
                &mut out_len,
                BCRYPT_FLAGS(0),
            );
            if status.0 != 0 || out_len != 16 {
                bail!("WebVPN 地址无法生成");
            }
            let n = (plain.len() - offset).min(16);
            let mut next = [0u8; 16];
            for (i, plain_byte) in plain[offset..offset + n].iter().enumerate() {
                let cipher = plain_byte ^ keystream[i];
                out.push(cipher);
                next[i] = cipher;
            }
            if n == 16 {
                shift = next;
            }
            offset += n;
        }
        drop(key);
        drop(object);
        Ok(out.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

struct CloseAlg(windows::Win32::Security::Cryptography::BCRYPT_ALG_HANDLE);
impl Drop for CloseAlg {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() {
                let _ =
                    windows::Win32::Security::Cryptography::BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}
impl std::ops::Deref for CloseAlg {
    type Target = windows::Win32::Security::Cryptography::BCRYPT_ALG_HANDLE;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
struct CloseKey(windows::Win32::Security::Cryptography::BCRYPT_KEY_HANDLE);
impl Drop for CloseKey {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() {
                let _ = windows::Win32::Security::Cryptography::BCryptDestroyKey(self.0);
            }
        }
    }
}
impl std::ops::Deref for CloseKey {
    type Target = windows::Win32::Security::Cryptography::BCRYPT_KEY_HANDLE;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn wide_property(value: windows::core::PCWSTR) -> Vec<u8> {
    let mut count = 0usize;
    unsafe {
        while count < 64 && *value.0.add(count) != 0 {
            count += 1;
        }
        std::slice::from_raw_parts(value.0, count + 1)
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }
}

/// Fold cookies captured on a school page into the shared WebVPN jar.
/// A raw cookie header is never written over that JSON.
pub(crate) fn merge_shared_session(paths: &crate::config::Paths, incoming: &[SavedCookie]) {
    if incoming.is_empty() {
        return;
    }
    let path = session_file(paths);
    let sealed = crate::platform::unseal(&path).unwrap_or_default();
    let mut cookies = decode_saved_cookies(&sealed, COOKIE_HOST);
    let before = encode_saved_cookies(&cookies);
    for cookie in incoming {
        let Some(cookie) = SavedCookie::try_new(
            cookie.name.clone(),
            cookie.value.clone(),
            cookie.domain.clone(),
            cookie.path.clone(),
            cookie.secure,
            cookie.http_only,
            cookie.expires,
            cookie.same_site,
        ) else {
            continue;
        };
        if let Some(slot) = cookies.iter_mut().find(|found| {
            found.name == cookie.name && found.domain == cookie.domain && found.path == cookie.path
        }) {
            *slot = cookie;
            continue;
        }
        if cookies.len() == 32 {
            continue;
        }
        cookies.push(cookie);
    }
    let Some(text) = encode_saved_cookies(&cookies) else {
        return;
    };
    if Some(&text) == before.as_ref() {
        return;
    }
    let _ = crate::platform::seal(&path, &text, "Sifmo Syxt");
}

pub fn login_script() -> String {
    include_str!("../assets/syxt_todos.js").replace("__SYXT_TODO_URL__", &todos_url())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub expires: f64,
    #[serde(default = "lax_same_site")]
    pub same_site: i32,
}
fn lax_same_site() -> i32 {
    1
}
#[derive(Serialize, Deserialize)]
struct SavedJar {
    cookies: Vec<SavedCookie>,
}
impl SavedCookie {
    pub(crate) fn try_new(
        name: String,
        value: String,
        domain: String,
        path: String,
        secure: bool,
        http_only: bool,
        expires: f64,
        same_site: i32,
    ) -> Option<Self> {
        let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let path = if path.is_empty() {
            "/".to_string()
        } else {
            path
        };
        if !school_domain(&domain) || !path_ok(&path) {
            return None;
        }
        cookie_header(&[(name.clone(), value.clone())])?;
        let same_site = if matches!(same_site, 0..=2) {
            same_site
        } else {
            1
        };
        Some(Self {
            name,
            value,
            domain,
            path,
            secure,
            http_only,
            expires,
            same_site,
        })
    }
}
fn school_domain(domain: &str) -> bool {
    let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    domain == "xjtu.edu.cn" || domain.ends_with(".xjtu.edu.cn")
}
fn path_ok(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 512
        && path
            .chars()
            .all(|c| c.is_ascii() && !c.is_control() && c != ';' && c != '?' && c != '#')
}
fn domain_matches(domain: &str, host: &str) -> bool {
    let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}
fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    let cookie_path = if cookie_path.is_empty() {
        "/"
    } else {
        cookie_path
    };
    if cookie_path == "/" {
        return true;
    }
    if request_path == cookie_path {
        return true;
    }
    let prefix = cookie_path.strip_suffix('/').unwrap_or(cookie_path);
    request_path.starts_with(prefix)
        && request_path.len() > prefix.len()
        && request_path.as_bytes().get(prefix.len()) == Some(&b'/')
}
pub(crate) fn decode_saved_cookies(text: &str, legacy_domain: &str) -> Vec<SavedCookie> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if text.starts_with('{') {
        let Ok(jar) = serde_json::from_str::<SavedJar>(text) else {
            return Vec::new();
        };
        return jar
            .cookies
            .into_iter()
            .filter_map(|cookie| {
                SavedCookie::try_new(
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
            .take(32)
            .collect();
    }
    cookie_pairs(text)
        .into_iter()
        .filter_map(|(name, value)| {
            SavedCookie::try_new(
                name,
                value,
                legacy_domain.to_string(),
                "/".into(),
                true,
                true,
                0.0,
                1,
            )
        })
        .collect()
}
pub(crate) fn encode_saved_cookies(cookies: &[SavedCookie]) -> Option<String> {
    let mut cookies: Vec<_> = cookies
        .iter()
        .filter_map(|cookie| {
            SavedCookie::try_new(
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
        .take(32)
        .collect();
    if cookies.is_empty() {
        return None;
    }
    cookies.sort_by(|left, right| {
        (&left.domain, &left.path, &left.name).cmp(&(&right.domain, &right.path, &right.name))
    });
    let text = serde_json::to_string(&SavedJar { cookies }).ok()?;
    if text.len() > 32_768 {
        None
    } else {
        Some(text)
    }
}
pub(crate) fn cookies_for_url(cookies: &[SavedCookie], url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path().to_string();
    let mut matched: Vec<&SavedCookie> = cookies
        .iter()
        .filter(|cookie| domain_matches(&cookie.domain, host) && path_matches(&cookie.path, &path))
        .collect();
    matched.sort_by(|left, right| {
        replay_rank(&left.name)
            .cmp(&replay_rank(&right.name))
            .then(left.name.cmp(&right.name))
    });
    let mut header = String::new();
    for cookie in matched.into_iter().take(32) {
        let piece = format!("{}={}", cookie.name, cookie.value);
        let next = if header.is_empty() {
            piece.len()
        } else {
            header.len() + 2 + piece.len()
        };
        if next > 8192 {
            break;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(&piece);
    }
    if header.is_empty() {
        None
    } else {
        Some(header)
    }
}
fn replay_rank(name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    if name.contains("ticket") || name.contains("wengine") {
        0
    } else {
        1
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplayHop {
    ReadBody,
    Follow(String),
    AuthRejected,
    Unavailable,
}
pub(crate) fn classify_replay(status: u32, location: &str) -> ReplayHop {
    if (200..300).contains(&status) {
        return ReplayHop::ReadBody;
    }
    if status == 401 || status == 403 {
        return ReplayHop::AuthRejected;
    }
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return match same_site_target(location) {
            Some(url) => ReplayHop::Follow(url),
            None => ReplayHop::AuthRejected,
        };
    }
    ReplayHop::Unavailable
}
fn same_site_target(location: &str) -> Option<String> {
    let location = location.trim();
    if location.is_empty()
        || location.len() > 2048
        || location
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let absolute = if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else if location.starts_with('/') {
        format!("https://{COOKIE_HOST}{location}")
    } else {
        location.to_string()
    };
    let url = url::Url::parse(&absolute).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(COOKIE_HOST)
        || !url.username().is_empty()
        || !url.password().unwrap_or("").is_empty()
    {
        return None;
    }
    Some(url.to_string())
}
pub(crate) fn absorb_set_cookies(cookies: &mut Vec<SavedCookie>, lines: &[String]) {
    for line in lines {
        let Some((name, value, domain, path)) = split_set_cookie(line) else {
            continue;
        };
        if cookie_header(&[(name.clone(), value.clone())]).is_none() {
            continue;
        }
        if let Some(slot) = cookies.iter_mut().find(|cookie| cookie.name == name) {
            slot.value = value;
            if school_domain(&domain) {
                slot.domain = domain;
            }
            if path_ok(&path) {
                slot.path = path;
            }
            continue;
        }
        if cookies.len() == 32 {
            continue;
        }
        let domain = if domain.is_empty() {
            COOKIE_HOST.to_string()
        } else {
            domain
        };
        let path = if path.is_empty() {
            "/".to_string()
        } else {
            path
        };
        if let Some(cookie) = SavedCookie::try_new(name, value, domain, path, true, true, 0.0, 1) {
            cookies.push(cookie);
        }
    }
}
fn split_set_cookie(line: &str) -> Option<(String, String, String, String)> {
    let (name, rest) = line.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut parts = rest.split(';');
    let value = parts.next()?.trim().to_string();
    let mut domain = String::new();
    let mut path = String::new();
    for attr in parts {
        let attr = attr.trim();
        let (key, raw) = attr.split_once('=').unwrap_or((attr, ""));
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => domain = raw.trim().trim_start_matches('.').to_ascii_lowercase(),
            "path" => path = raw.trim().to_string(),
            _ => {}
        }
    }
    Some((name.to_string(), value, domain, path))
}
pub(crate) fn session_rejected(message: &str) -> bool {
    message.contains("NeedsLogin")
}

pub fn session_file(paths: &crate::config::Paths) -> std::path::PathBuf {
    paths.profile("syxt").join("session.protected")
}

pub fn credentials_file(paths: &crate::config::Paths) -> std::path::PathBuf {
    paths.profile("syxt").join("credentials.protected")
}

pub const COOKIE_HOST: &str = "webvpn.xjtu.edu.cn";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginFill {
    None,
    Submit,
    FillOnly,
    Reveal,
}

/// Submit only on the 统一身份认证 form. The WebVPN portal `/login` is a hop
/// and does not count as an attempt. One submit, then wait. A challenge is
/// filled and shown, not submitted again.
pub(crate) fn login_fill(
    on_cas: bool,
    challenge: bool,
    filled: &str,
    posts: u32,
    waited_ms: u64,
) -> LoginFill {
    if !on_cas {
        return LoginFill::None;
    }
    let wait = crate::config::SYXT_LOGIN_SUBMIT_WAIT_MS;
    let attempts = crate::config::SYXT_LOGIN_FILL_ATTEMPTS;
    match filled {
        "submit" if waited_ms >= wait => LoginFill::Reveal,
        "submit" => LoginFill::None,
        "fields" => LoginFill::Reveal,
        _ if challenge && posts == 0 => LoginFill::FillOnly,
        _ if challenge => LoginFill::Reveal,
        _ if posts >= attempts && waited_ms >= wait => LoginFill::Reveal,
        _ => LoginFill::Submit,
    }
}

pub(crate) fn wipe_secret(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    bytes.fill(0);
}

fn login_name_ok(name: &str) -> bool {
    let count = name.chars().count();
    (1..=64).contains(&count) && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn login_secret_ok(secret: &str) -> bool {
    let count = secret.chars().count();
    (1..=128).contains(&count) && !secret.chars().any(|c| c.is_control())
}

#[derive(Serialize, Deserialize)]
struct SavedLogin {
    username: String,
    password: String,
}

pub(crate) fn encode_saved_login(username: &str, password: &str) -> Option<String> {
    if !login_name_ok(username) || !login_secret_ok(password) {
        return None;
    }
    serde_json::to_string(&SavedLogin {
        username: username.to_string(),
        password: password.to_string(),
    })
    .ok()
}

pub(crate) fn decode_saved_login(text: &str) -> Option<(String, String)> {
    let parsed: SavedLogin = serde_json::from_str(text).ok()?;
    let mut encoded = encode_saved_login(&parsed.username, &parsed.password)?;
    wipe_secret(&mut encoded);
    Some((parsed.username, parsed.password))
}

pub(crate) fn seal_saved_login(
    paths: &crate::config::Paths,
    username: &str,
    password: &str,
) -> Result<()> {
    let mut text = encode_saved_login(username, password).context("账号无法封存")?;
    let result = crate::platform::seal(credentials_file(paths), &text, "Sifmo Syxt Login");
    wipe_secret(&mut text);
    result
}

pub(crate) fn credentials_ready(paths: &crate::config::Paths) -> bool {
    let Ok(mut text) = crate::platform::unseal(&credentials_file(paths)) else {
        return false;
    };
    let mut decoded = decode_saved_login(&text);
    wipe_secret(&mut text);
    let ready = decoded.is_some();
    if let Some((_, password)) = decoded.as_mut() {
        wipe_secret(password);
    }
    ready
}

/// The account form is the proxied 统一身份认证 page. The WebVPN portal
/// `/login` only forwards the browser there.
pub(crate) fn cas_credential_page(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    if !(host == "xjtu.edu.cn" || host.ends_with(".xjtu.edu.cn")) {
        return false;
    }
    host == "login.xjtu.edu.cn" || url.path().to_ascii_lowercase().contains("/cas/login")
}

pub(crate) fn school_login_source(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    if !(host == "xjtu.edu.cn" || host.ends_with(".xjtu.edu.cn")) {
        return false;
    }
    if host == "org.xjtu.edu.cn" {
        return true;
    }
    let path = url.path().to_ascii_lowercase();
    path.contains("/login")
        || url
            .query()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("cas_login")
}

pub(crate) fn saved_login_from_page(source: &str, json: &str) -> Option<(String, String)> {
    if json.len() > 4096 || !school_login_source(source) {
        return None;
    }
    let mut value: Value = serde_json::from_str(json).ok()?;
    if let Some(inner) = value.as_str() {
        if inner.len() > 4096 {
            return None;
        }
        value = serde_json::from_str(inner).ok()?;
    }
    if value.get("sifmo").and_then(Value::as_str) != Some("syxt-login") {
        return None;
    }
    let username = value.get("username").and_then(Value::as_str)?;
    let password = value.get("password").and_then(Value::as_str)?;
    let mut encoded = encode_saved_login(username, password)?;
    wipe_secret(&mut encoded);
    Some((username.to_string(), password.to_string()))
}

/// A session cookie gets a durable local expiry. A cookie that already has a later
/// expiry, and every non-session cookie, stays as the site set it.
pub fn persisted_cookie_expiry(now_unix: i64, session: bool, expires_unix: f64) -> Option<f64> {
    if !session {
        return None;
    }
    let floor = now_unix as f64 + f64::from(crate::config::SYXT_SESSION_COOKIE_SECONDS);
    if expires_unix.is_finite() && expires_unix >= floor {
        return None;
    }
    Some(floor)
}

pub fn cookie_pairs(header: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for part in header.split("; ") {
        if pairs.len() == 32 {
            break;
        }
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let candidate = [(name.to_string(), value.to_string())];
        if cookie_header(&candidate).is_some() {
            pairs.push((name.to_string(), value.to_string()));
        }
    }
    pairs
}

pub fn cookie_header(pairs: &[(String, String)]) -> Option<String> {
    let mut header = String::new();
    let mut count = 0usize;
    for (name, value) in pairs {
        if count == 32 {
            break;
        }
        if !(1..=64).contains(&name.len()) || value.is_empty() || value.len() > 2048 {
            continue;
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            continue;
        }
        if value
            .chars()
            .any(|c| c.is_control() || c == ';' || c == ',')
        {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(name);
        header.push('=');
        header.push_str(value);
        count += 1;
    }
    if header.is_empty() || header.len() > 8192 {
        None
    } else {
        Some(header)
    }
}

pub fn commit(paths: &crate::config::Paths) -> Result<usize> {
    store(paths, &collect(paths)?)
}

pub fn store(paths: &crate::config::Paths, events: &[Event]) -> Result<usize> {
    let count = events.len();
    let mut db = crate::store::Store::open(&paths.db())?;
    db.commit_syxt(events)?;
    db.status("syxt", "Ok", &format!("待办 {count} 项"))?;
    Ok(count)
}

pub(crate) fn events_from_browser(result: &Value) -> Result<Vec<Event>> {
    if result["login_window_closed"] == true && result["ready"] != true {
        bail!("NeedsLogin: 请在设置中连接思源学堂");
    }
    events_from_snapshot(result)
}

pub fn collect(paths: &crate::config::Paths) -> Result<Vec<Event>> {
    let replay_error = match events_from_saved_session(paths) {
        Ok(Some(events)) => return Ok(events),
        Ok(None) => None,
        Err(error) => Some(error),
    };
    // A saved ticket stays on disk until the WebView replay also sees a login page.
    // The first connection has no ticket, so the caller opens the login window at once.
    // A WinHTTP body that is not the todo list still gets that WebView attempt.
    // A sealed account is submitted only after that replay is rejected.
    let saved_login = credentials_ready(paths);
    if session_file(paths).is_file() {
        let result = crate::browser::run_timed(
            paths,
            "syxt",
            &todos_url(),
            &login_script(),
            std::time::Duration::from_secs(crate::config::SYXT_BROWSER_TIMEOUT_SECONDS),
            saved_login,
        )?;
        match events_from_browser(&result) {
            Ok(events) => return Ok(events),
            Err(error) if session_rejected(&error.to_string()) && saved_login => {
                let _ = std::fs::remove_file(session_file(paths));
            }
            Err(error) if session_rejected(&error.to_string()) => {
                let _ = std::fs::remove_file(session_file(paths));
                return Err(error);
            }
            Err(error) => return Err(replay_error.unwrap_or(error)),
        }
    }
    if saved_login {
        let result = crate::browser::replay_saved_login(paths)?;
        return match events_from_browser(&result) {
            Ok(events) => Ok(events),
            Err(error) if session_rejected(&error.to_string()) => Err(error),
            Err(error) => Err(replay_error.unwrap_or(error)),
        };
    }
    if let Some(error) = replay_error {
        return Err(error);
    }
    bail!("NeedsLogin: 请在设置中连接思源学堂");
}

pub(crate) fn events_from_saved_session(
    paths: &crate::config::Paths,
) -> Result<Option<Vec<Event>>> {
    let path = session_file(paths);
    let sealed = match crate::platform::unseal(&path) {
        Ok(cookie) => cookie,
        Err(_) => return Ok(None),
    };
    let mut cookies = decode_saved_cookies(&sealed, COOKIE_HOST);
    if cookies.is_empty() {
        return Ok(None);
    }
    let mut current = todos_url();
    for _ in 0..3 {
        let Some(header) = cookies_for_url(&cookies, &current) else {
            return Ok(None);
        };
        let response = match crate::http::request_without_redirect(
            "GET",
            &current,
            &[
                ("Accept", "application/json".into()),
                ("Referer", login_url()),
                ("Cookie", header),
            ],
            &[],
            crate::config::SYXT_HTTP_TIMEOUT_SECONDS,
            2_000_000,
        ) {
            Ok(response) => response,
            Err(_) => return Ok(None),
        };
        match classify_replay(response.status, &response.location) {
            ReplayHop::Follow(next) => {
                absorb_set_cookies(&mut cookies, &response.set_cookies);
                current = next;
            }
            ReplayHop::AuthRejected | ReplayHop::Unavailable => return Ok(None),
            ReplayHop::ReadBody => {
                let body = String::from_utf8_lossy(&response.bytes);
                match events_from_todo_body(response.status as i64, &body, false) {
                    Ok(events) => {
                        absorb_set_cookies(&mut cookies, &response.set_cookies);
                        if let Some(text) = encode_saved_cookies(&cookies) {
                            if text != sealed {
                                let _ = crate::platform::seal(&path, &text, "Sifmo Syxt");
                            }
                        }
                        return Ok(Some(events));
                    }
                    Err(error) if session_rejected(&error.to_string()) => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(None)
}

pub fn events_from_snapshot(result: &Value) -> Result<Vec<Event>> {
    if result["login"] == true {
        bail!("NeedsLogin: 请在设置中连接思源学堂");
    }
    if result["ready"] != true {
        bail!("思源学堂待办未加载");
    }
    if let Some(error) = result["error"].as_str() {
        if !error.is_empty() {
            bail!("待办读取失败");
        }
    }
    events_from_todo_body(
        result["status"].as_i64().unwrap_or(0),
        result["body"].as_str().unwrap_or(""),
        result["truncated"] == true,
    )
}

pub fn events_from_todo_body(status: i64, body: &str, truncated: bool) -> Result<Vec<Event>> {
    if truncated {
        bail!("待办列表不完整，未保存");
    }
    if status == 401 || status == 403 || looks_like_login(body) {
        bail!("NeedsLogin: 请在设置中连接思源学堂");
    }
    let value: Value = serde_json::from_str(body).context("待办接口没有返回列表")?;
    let rows = todo_rows(&value)?;
    if rows.len() > SYXT_TODO_LIMIT {
        bail!("待办超过上限，未保存不完整的列表");
    }
    let mut events = Vec::with_capacity(rows.len());
    let mut seen = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        let event = one_todo(index + 1, row)?;
        if !seen.insert(event.id.clone()) {
            bail!("待办标识重复，未保存");
        }
        events.push(event);
    }
    Ok(events)
}

fn looks_like_login(body: &str) -> bool {
    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return false;
    }
    let head: String = trimmed.chars().take(4000).collect();
    let lower = head.to_ascii_lowercase();
    // A proxied page names webvpn in its scripts. That is not a login form.
    head.contains("统一身份认证")
        || lower.contains("type=\"password\"")
        || lower.contains("type='password'")
        || lower.contains("/cas/login")
}

fn todo_rows(value: &Value) -> Result<&Vec<Value>> {
    if let Some(rows) = value.as_array() {
        return Ok(rows);
    }
    let object = value.as_object().context("待办列表缺失，未保存")?;
    for key in ["todo_list", "todos", "todo"] {
        if let Some(rows) = object.get(key) {
            return rows.as_array().context("待办列表缺失，未保存");
        }
    }
    bail!("待办列表缺失，未保存")
}

fn one_todo(index: usize, row: &Value) -> Result<Event> {
    let row = row
        .as_object()
        .with_context(|| format!("第 {index} 项不是待办，未保存"))?;
    let id = token(row.get("id")).with_context(|| format!("第 {index} 项缺少标识，未保存"))?;
    let kind = match row.get("type") {
        None | Some(Value::Null) => "todo".to_string(),
        Some(value) => {
            token(Some(value)).with_context(|| format!("第 {index} 项类型无效，未保存"))?
        }
    };
    let title = text_field(row.get("title"));
    if title.is_empty() {
        bail!("第 {index} 项缺少标题，未保存");
    }
    let course = text_field(row.get("course_name").or_else(|| row.get("course")));
    let full = if course.is_empty() {
        title
    } else {
        format!("{course} · {title}")
    };
    if full.chars().count() > 1000 {
        bail!("第 {index} 项标题过长，未保存");
    }
    let deadline = optional_moment(row.get("end_time").or_else(|| row.get("deadline")))
        .with_context(|| format!("第 {index} 项截止时间无法识别，未保存"))?;
    let start = optional_moment(row.get("start_time"))
        .with_context(|| format!("第 {index} 项开始时间无法识别，未保存"))?;
    let course_id = row.get("course_id").and_then(|value| token(Some(value)));
    let source_url = match course_id.as_deref() {
        Some(course_id)
            if course_id.chars().all(|c| c.is_ascii_digit())
                && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            proxied(&format!("/course/{course_id}/learning-activity#/{id}"))
        }
        _ => login_url(),
    };
    let event = Event {
        id: format!("syxt:{kind}:{id}"),
        title: full,
        category: Category::SyxtTodo,
        start,
        end: None,
        deadline,
        quota_window_minutes: None,
        timezone: default_zone(),
        status: if marked_done(row) {
            "completed".into()
        } else {
            "active".into()
        },
        uncertain: false,
        notes: type_label(&kind).into(),
        source_ids: vec!["syxt".into()],
        source_url,
        manually_edited: false,
    };
    event.validate()?;
    Ok(event)
}

fn text_field(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn token(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.as_i64().filter(|n| *n >= 0).map(|n| n.to_string())?,
        _ => return None,
    };
    if (1..=64).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Some(text)
    } else {
        None
    }
}

fn optional_moment(value: Option<&Value>) -> Result<Option<Moment>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => parse_moment_text(text),
        Some(Value::Number(number)) => {
            let raw = number.as_i64().context("待办时间无法识别，未保存")?;
            if raw == 0 {
                return Ok(None);
            }
            if raw < 0 {
                bail!("待办时间无法识别，未保存");
            }
            let seconds = if raw > 10_000_000_000 {
                raw / 1000
            } else {
                raw
            };
            Ok(Some(Moment::instant(seconds)))
        }
        _ => bail!("待办时间无法识别，未保存"),
    }
}

fn parse_moment_text(text: &str) -> Result<Option<Moment>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() == 10 && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok() {
        return Ok(Some(Moment {
            value: text.to_string(),
            date_only: true,
        }));
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Ok(Some(Moment {
            value: parsed.to_rfc3339(),
            date_only: false,
        }));
    }
    let naive = [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok());
    let Some(naive) = naive else {
        bail!("待办时间无法识别，未保存");
    };
    let aware = chrono_tz::Asia::Shanghai
        .from_local_datetime(&naive)
        .single()
        .context("待办时间在时区中有歧义，未保存")?;
    Ok(Some(Moment {
        value: aware.to_rfc3339(),
        date_only: false,
    }))
}

fn marked_done(row: &serde_json::Map<String, Value>) -> bool {
    ["completed", "is_submitted", "submitted"]
        .into_iter()
        .any(|key| flag(row.get(key)))
        || ["user_submit_count", "submit_count"]
            .into_iter()
            .any(|key| row.get(key).and_then(Value::as_i64).unwrap_or(0) > 0)
        || ["submission_status", "submit_status"]
            .into_iter()
            .any(|key| done_word(row.get(key).and_then(Value::as_str).unwrap_or("")))
}

fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(done)) => *done,
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0) > 0,
        Some(Value::String(text)) => done_word(text),
        _ => false,
    }
}

fn done_word(text: &str) -> bool {
    matches!(
        text.trim(),
        "submitted" | "finished" | "done" | "completed" | "已提交" | "已完成" | "已交"
    )
}

fn type_label(kind: &str) -> &'static str {
    match kind {
        "homework" => "作业",
        "exam" => "测试",
        "forum" => "讨论",
        "questionnaire" => "问卷",
        "material" => "资料",
        "rollcall" => "签到",
        "classroom" => "课堂",
        _ => "待办",
    }
}
