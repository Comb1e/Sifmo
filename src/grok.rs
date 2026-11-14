//! Read-only Grok CLI OAuth + the billing RPC used by CC Switch/CodexBar.
//! No CLI process, browser, token refresh, credential copying or model call.
use crate::{config::*, model::*};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub fn auth_path(accounts: &Accounts) -> Result<PathBuf> {
    if !accounts.grok_auth_file.as_os_str().is_empty() {
        return Ok(accounts.grok_auth_file.clone());
    }
    Ok(
        PathBuf::from(std::env::var_os("USERPROFILE").context("USERPROFILE 不可用")?)
            .join(".grok/auth.json"),
    )
}

pub(crate) fn credentials(value: &Value) -> Result<(&str, String, bool)> {
    let root = value
        .as_object()
        .context("NeedsSetup: Grok auth.json 格式错误")?;
    let usable = |v: &Value| {
        v["key"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && !s.contains(['\r', '\n']))
    };
    let preferred: Vec<_> = root
        .iter()
        .filter(|(scope, v)| scope.starts_with("https://auth.x.ai::") && usable(v))
        .map(|(_, v)| v)
        .collect();
    if preferred.len() > 1 {
        bail!("NeedsSetup: Grok 有多个 OAuth 账户，请指定只包含目标账户的 auth.json");
    }
    let entry = preferred
        .first()
        .copied()
        .or_else(|| {
            root.get("https://accounts.x.ai/sign-in")
                .filter(|v| usable(v))
        })
        .context("NeedsLogin: 请先使用 Grok CLI 登录（grok login）")?;
    Ok((
        entry["key"].as_str().unwrap(),
        entry["email"]
            .as_str()
            .or_else(|| entry["user_id"].as_str())
            .unwrap_or("Grok CLI 账户")
            .into(),
        entry["refresh_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
    ))
}

pub fn read(path: &Path) -> Result<AccountSnapshot> {
    let mut bytes = Vec::new();
    File::open(path)
        .context("NeedsSetup: 无法读取 Grok auth.json")?
        .take(ACCOUNT_RESPONSE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > ACCOUNT_RESPONSE_LIMIT {
        bail!("NeedsSetup: Grok auth.json 超过上限");
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("NeedsSetup: Grok auth.json 格式错误"))?;
    let (token, account, refreshable) = credentials(&value)?;
    let response = crate::http::request(
        "POST",
        GROK_BILLING_URL,
        &[
            ("Authorization", format!("Bearer {token}")),
            ("Origin", "https://grok.com".into()),
            ("Referer", "https://grok.com/?_s=usage".into()),
            ("Content-Type", "application/grpc-web+proto".into()),
            ("x-grpc-web", "1".into()),
            ("x-user-agent", "connect-es/2.1.1".into()),
        ],
        &[0; 5],
        ACCOUNT_TIMEOUT_SECONDS,
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    let result = (|| {
        if matches!(response.status, 401 | 403) {
            bail!("NeedsLogin: Grok 登录凭据已失效");
        }
        if !(200..300).contains(&response.status) {
            bail!("Grok 账单接口 HTTP {}，保留上次日期", response.status);
        }
        check_status(response.grpc_status, &response.grpc_message)?;
        parse_billing(&response.bytes, &account, Utc::now().timestamp())
    })();
    if result
        .as_ref()
        .is_err_and(|e: &anyhow::Error| e.to_string().contains("NeedsLogin"))
    {
        if refreshable {
            bail!("NeedsLogin: Grok 访问令牌已失效，请运行 Grok CLI 更新登录后再读取（本程序不会改写凭据）");
        }
        bail!("NeedsLogin: 请使用 grok login 重新登录后再读取");
    }
    result
}

fn check_status(status: Option<i64>, message: &str) -> Result<()> {
    let Some(status) = status.filter(|s| *s != 0) else {
        return Ok(());
    };
    let message = message.to_ascii_lowercase();
    if status == 16
        || (status == 7
            && [
                "bad-credentials",
                "unauthenticated",
                "access token",
                "oauth2",
            ]
            .iter()
            .any(|s| message.contains(s)))
    {
        bail!("NeedsLogin: Grok 账单接口拒绝登录凭据");
    }
    if status == 9 && message.contains("no personal team") {
        bail!("Grok 团队账户暂未提供此个人额度接口");
    }
    bail!("Grok 账单接口 gRPC {status}，保留上次日期")
}

#[derive(Default)]
struct Fields {
    integers: Vec<(Vec<u64>, u64)>,
    floats: Vec<(Vec<u64>, f32)>,
}
fn varint(bytes: &[u8], index: &mut usize) -> Result<u64> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let b = *bytes.get(*index).context("Grok protobuf 截断")?;
        *index += 1;
        if shift == 63 && b > 1 {
            bail!("Grok protobuf 整数溢出");
        }
        value |= u64::from(b & 127) << shift;
        if b & 128 == 0 {
            return Ok(value);
        }
    }
    bail!("Grok protobuf 整数无效")
}
fn scan(bytes: &[u8], parent: &[u64], fields: &mut Fields, budget: &mut usize) -> Result<()> {
    let mut index = 0;
    while index < bytes.len() {
        *budget = budget
            .checked_sub(1)
            .context("Grok protobuf 字段超过上限")?;
        let key = varint(bytes, &mut index)?;
        if key >> 3 == 0 {
            bail!("Grok protobuf 字段无效");
        }
        let mut path = parent.to_vec();
        path.push(key >> 3);
        let count = match key & 7 {
            0 => {
                let v = varint(bytes, &mut index)?;
                fields.integers.push((path, v));
                continue;
            }
            1 => 8,
            5 => 4,
            2 => usize::try_from(varint(bytes, &mut index)?)?,
            _ => bail!("Grok protobuf 类型无效"),
        };
        let end = index
            .checked_add(count)
            .filter(|n| *n <= bytes.len())
            .context("Grok protobuf 长度无效")?;
        if key & 7 == 5 {
            fields
                .floats
                .push((path, f32::from_le_bytes(bytes[index..end].try_into()?)));
        } else if key & 7 == 2
            && matches!(
                path.as_slice(),
                [1] | [1, 5] | [1, 8] | [1, 8, 2] | [1, 8, 3]
            )
        {
            // Only descriptor-confirmed messages. Opaque bytes are never scanned as dates.
            scan(&bytes[index..end], &path, fields, budget)?;
        }
        index = end;
    }
    Ok(())
}

pub(crate) fn parse_billing(data: &[u8], account: &str, now: i64) -> Result<AccountSnapshot> {
    if data.is_empty() || data.len() > ACCOUNT_RESPONSE_LIMIT {
        bail!("Grok 账单响应大小无效");
    }
    let mut fields = Fields::default();
    let mut budget = 8192usize;
    if matches!(data[0], 0 | 0x80) {
        let mut i = 0;
        while i < data.len() {
            let head = data.get(i..i + 5).context("Grok gRPC 帧截断")?;
            let count = u32::from_be_bytes(head[1..5].try_into()?) as usize;
            let end = (i + 5)
                .checked_add(count)
                .filter(|n| *n <= data.len())
                .context("Grok gRPC 帧长度无效")?;
            let payload = &data[i + 5..end];
            match head[0] {
                0 => scan(payload, &[], &mut fields, &mut budget)?,
                0x80 => {
                    let text = std::str::from_utf8(payload)?;
                    let mut status = None;
                    let mut message = "";
                    for line in text.lines() {
                        if let Some((key, value)) = line.split_once(':') {
                            if key.trim().eq_ignore_ascii_case("grpc-status") {
                                status = Some(value.trim().parse()?);
                            }
                            if key.trim().eq_ignore_ascii_case("grpc-message") {
                                message = value.trim();
                            }
                        }
                    }
                    check_status(status, message)?;
                }
                _ => bail!("Grok gRPC 压缩帧暂不支持"),
            }
            i = end;
        }
    } else {
        scan(data, &[], &mut fields, &mut budget)?;
    }
    let timestamp = |path: &[u64]| -> Result<Option<i64>> {
        let values: std::collections::BTreeSet<_> = fields
            .integers
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, v)| *v)
            .collect();
        if values.len() > 1 {
            bail!("Grok 账单日期相互冲突");
        }
        values
            .first()
            .map(|v| {
                let t = i64::try_from(*v)?;
                if t < 1_700_000_000 || DateTime::from_timestamp(t, 0).is_none() {
                    bail!("Grok 账单时间无效");
                }
                Ok(t)
            })
            .transpose()
    };
    // Provider reset field first; a published current-period end is the only fallback.
    let period_start = timestamp(&[1, 8, 2, 1])?;
    let period_end = timestamp(&[1, 8, 3, 1])?;
    let reset = timestamp(&[1, 5, 1])?
        .or(period_end)
        .context("Grok 未返回确切重置时间，保留缓存；可补充手动日期")?;
    let used_percent = fields
        .floats
        .iter()
        .find(|(p, _)| p.as_slice() == [1, 1])
        .and_then(|(_, v)| (v.is_finite() && (0.0..=100.0).contains(v)).then_some(f64::from(*v)));
    let window_minutes = period_start
        .zip(period_end)
        .filter(|(start, end)| *end == reset && end > start && (end - start) % 60 == 0)
        .map(|(start, end)| (end - start) / 60);
    Ok(AccountSnapshot {
        provider: "Grok".into(),
        account: account.into(),
        fetched_at: now,
        resets: vec![Quota {
            id: "credits".into(),
            label: "订阅额度".into(),
            resets_at: reset,
            window_minutes,
            used_percent,
        }],
        ..Default::default()
    })
}
