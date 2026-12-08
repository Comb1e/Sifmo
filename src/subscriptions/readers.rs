use super::*;

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}
fn bearer(token: &str) -> Result<Vec<(&'static str, String)>> {
    if token.trim().is_empty() || token.contains(['\r', '\n']) {
        bail!("NeedsSetup: 访问凭据为空或无效");
    }
    Ok(vec![("Authorization", format!("Bearer {token}"))])
}
fn home_file(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(name)
}
fn auth(entry: &Entry, default: &str) -> Result<Value> {
    read_json(&if entry.auth_file.as_os_str().is_empty() {
        home_file(default)
    } else {
        entry.auth_file.clone()
    })
}
fn base(entry: &Entry) -> Result<String> {
    let base = if entry.base_url.is_empty() {
        provider(&entry.provider)?.base.clone()
    } else {
        entry.base_url.clone()
    };
    let u = url::Url::parse(&base)?;
    let host = u.host_str().context("接口缺少域名")?;
    let default_host = url::Url::parse(&provider(&entry.provider)?.base)?
        .host_str()
        .unwrap()
        .to_string();
    let allowed: Vec<&str> = match entry.provider.as_str() {
        "zhipu" => vec!["open.bigmodel.cn", "api.z.ai"],
        "zhipu_team" => vec!["open.bigmodel.cn"],
        "minimax" => vec!["api.minimaxi.com", "api.minimax.io", "api.minimax.cn"],
        "siliconflow" => vec!["api.siliconflow.cn", "api.siliconflow.com"],
        "kimi" => vec!["api.kimi.com", "api.kimi.ai"],
        "stepfun" => vec!["api.stepfun.com", "api.stepfun.ai"],
        "volcengine" => vec!["ark.cn-beijing.volces.com", "ark.ap-southeast-1.volces.com"],
        _ => vec![default_host.as_str()],
    };
    if !allowed.iter().any(|h| host.eq_ignore_ascii_case(h)) {
        bail!("NeedsSetup: 接口地址不属于所选内置供应商");
    }
    Ok(base.trim_end_matches('/').into())
}
pub(super) fn collect(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    match entry.provider.as_str() {
        "codex" => codex(entry, paths),
        "grok" => grok(entry),
        "claude" => claude(entry, paths),
        "gemini" => gemini(entry),
        "agy" => agy(entry, paths),
        "copilot" => copilot(entry, paths),
        _ => api(entry, paths),
    }
}
fn from_quota(a: &AccountSnapshot) -> Snapshot {
    from_legacy(a)
}
fn codex(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    let mut settings = Settings::defaults();
    if !entry.executable.as_os_str().is_empty() {
        settings.accounts.codex_executable = entry.executable.clone();
    }
    let auth_file = if entry.auth_file.as_os_str().is_empty() {
        home_file(".codex/auth.json")
    } else {
        entry.auth_file.clone()
    };
    let auth = read_json(&auth_file)?;
    let a = crate::accounts::codex_scoped(&settings, paths, auth_file.parent())?;
    let mut s = from_quota(&a);
    s.membership.unavailable = "订阅接口未提供日期；可连接账单页面".into();
    let selected_id = auth.pointer("/tokens/account_id").and_then(Value::as_str);
    let current_auth = read_json(&auth_file)?;
    if current_auth
        .pointer("/tokens/account_id")
        .and_then(Value::as_str)
        != selected_id
    {
        bail!("NeedsLogin: Codex 读取期间切换了账户，请重新绑定");
    }
    s.account_id = selected_id.unwrap_or("").into();
    if let Some(token) = auth.pointer("/tokens/access_token").and_then(Value::as_str) {
        if current_auth != auth {
            return Ok(s);
        }
        let mut headers = bearer(token)?;
        if let Some(id) = selected_id {
            headers.push(("ChatGPT-Account-Id", id.into()));
            let url = "https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27";
            if let Ok(v) = http_json("GET", url, &headers, &Value::Null) {
                if let Ok(m) = codex_membership(&v, id) {
                    s.membership = m;
                }
            }
        }
    }
    enrich_web(entry, paths, &mut s);
    Ok(s)
}
pub(super) fn codex_membership(v: &Value, id: &str) -> Result<Membership> {
    let account = v
        .get("accounts")
        .and_then(|v| v.get(id))
        .context("账单账户不匹配")?;
    if account["account"]["account_id"].as_str() != Some(id) {
        bail!("账单账户不匹配");
    }
    let e = &account["entitlement"];
    if e["has_active_subscription"] != true
        || e["is_delinquent"] != false
        || e.get("cancels_at") != Some(&Value::Null)
        || account["last_active_subscription"]["will_renew"] != true
    {
        bail!("未提供已验证的续费日期");
    }
    let t = e["renews_at"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp())
        .filter(|t| *t > Utc::now().timestamp())
        .context("未提供确切续费日期")?;
    Ok(Membership {
        renews_at: Some(Moment::instant(t)),
        verified: true,
        observed_at: Utc::now().timestamp(),
        source: "https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27".into(),
        ..Default::default()
    })
}
fn grok(entry: &Entry) -> Result<Snapshot> {
    let auth = auth(entry, ".grok/auth.json")?;
    let (token, identity, _) = crate::grok::credentials(&auth)?;
    let mut headers = bearer(token)?;
    headers.extend([
        ("Origin", "https://grok.com".into()),
        ("Referer", "https://grok.com/?_s=usage".into()),
        ("Content-Type", "application/grpc-web+proto".into()),
        ("x-grpc-web", "1".into()),
    ]);
    let r = crate::http::request_without_redirect(
        "POST",
        GROK_BILLING_URL,
        &headers,
        &[0; 5],
        ACCOUNT_TIMEOUT_SECONDS,
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    if matches!(r.status, 401 | 403) {
        bail!("NeedsLogin: 请在 Grok CLI 更新登录");
    }
    if r.status != 200 || r.grpc_status.is_some_and(|s| s != 0) {
        bail!("Grok 额度接口不可用");
    }
    let a = crate::grok::parse_billing(&r.bytes, &identity, Utc::now().timestamp())?;
    let mut s = from_quota(&a);
    s.membership = match http_json(
        "GET",
        "https://grok.com/rest/subscriptions",
        &bearer(token)?,
        &Value::Null,
    )
    .and_then(|v| grok_membership(&v))
    {
        Ok(m) => m,
        Err(_) => Membership {
            unavailable: "Grok 会员日期未提供或读取失败".into(),
            ..Default::default()
        },
    };
    Ok(s)
}
pub(super) fn grok_membership(v: &Value) -> Result<Membership> {
    let rows = v["subscriptions"].as_array().context("会员响应格式无效")?;
    let active: Vec<_> = rows
        .iter()
        .filter(|s| s["status"] == "SUBSCRIPTION_STATUS_ACTIVE")
        .collect();
    let mut m = Membership {
        verified: true,
        observed_at: Utc::now().timestamp(),
        source: "https://grok.com/rest/subscriptions".into(),
        ..Default::default()
    };
    if active.is_empty() {
        return Ok(m);
    }
    if active.len() != 1 {
        bail!("多个有效订阅，日期无法确定");
    }
    let s = active[0];
    let t = timestamp(&s["billingPeriodEnd"]).context("会员日期未提供")?;
    if let Some(other) = timestamp(&s["stripe"]["currentPeriodEnd"]) {
        if other != t {
            bail!("会员日期冲突");
        }
    }
    let cancel = s["cancelAtPeriodEnd"].as_bool();
    let stripe = s["stripe"]["cancelAtPeriodEnd"].as_bool();
    if cancel.zip(stripe).is_some_and(|(a, b)| a != b) {
        bail!("会员续费状态冲突");
    }
    let cancelled = cancel
        .or(stripe)
        .or_else(|| s["apple"]["autoRenewOn"].as_bool().map(|v| !v))
        .context("未提供续费状态")?;
    if cancelled {
        m.expires_at = Some(Moment::instant(t));
    } else {
        m.renews_at = Some(Moment::instant(t));
    }
    Ok(m)
}
fn claude(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    let a = auth(entry, ".claude/.credentials.json")?;
    let oauth = &a["claudeAiOauth"];
    let token = oauth["accessToken"]
        .as_str()
        .context("NeedsLogin: 请使用 Claude Code 登录")?;
    let mut h = bearer(token)?;
    h.push(("anthropic-beta", "oauth-2025-04-20".into()));
    let v = http_json(
        "GET",
        "https://api.anthropic.com/api/oauth/usage",
        &h,
        &Value::Null,
    )?;
    let mut s = parse("claude", &v)?;
    let profile = http_json(
        "GET",
        "https://api.anthropic.com/api/oauth/profile",
        &h,
        &Value::Null,
    )
    .ok();
    s.identity = profile
        .as_ref()
        .and_then(|p| p["account"]["uuid"].as_str())
        .or_else(|| {
            oauth["accountUuid"]
                .as_str()
                .or_else(|| a["accountUuid"].as_str())
        })
        .map(str::to_string)
        .unwrap_or_else(|| hash(token.as_bytes()));
    s.account_id = profile
        .as_ref()
        .and_then(|p| p["organization"]["uuid"].as_str())
        .unwrap_or("")
        .into();
    s.plan = oauth["subscriptionType"].as_str().unwrap_or("").into();
    enrich_web(entry, paths, &mut s);
    Ok(s)
}
fn gemini(entry: &Entry) -> Result<Snapshot> {
    let a = auth(entry, ".gemini/oauth_creds.json")?;
    let token = a["access_token"]
        .as_str()
        .context("NeedsLogin: 请使用 Gemini CLI 更新登录")?;
    let headers = bearer(token)?;
    let load = http_json(
        "POST",
        "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist",
        &headers,
        &json!({"metadata":{"ideType":"GEMINI_CLI","pluginType":"GEMINI"}}),
    )?;
    let project = load["cloudaicompanionProject"]
        .as_str()
        .or_else(|| load["cloudaicompanionProject"]["id"].as_str());
    let v = http_json(
        "POST",
        "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota",
        &headers,
        &project.map(|p| json!({"project":p})).unwrap_or(json!({})),
    )?;
    let mut s = parse("gemini", &v)?;
    s.identity = a["email"].as_str().map(str::to_string).unwrap_or_else(|| {
        a["refresh_token"]
            .as_str()
            .map(|s| hash(s.as_bytes()))
            .unwrap_or_else(|| hash(token.as_bytes()))
    });
    Ok(s)
}
fn agy(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    if entry.executable.as_os_str().is_empty() {
        bail!("NeedsSetup: 请指定 agy CLI 路径");
    }
    let home = if entry.auth_file.as_os_str().is_empty() {
        bail!("NeedsSetup: 请指定该账户的独立 CLI 主目录")
    } else {
        entry.auth_file.clone()
    };
    let bytes = crate::process::bounded(
        &entry.executable,
        &[
            "-p".into(),
            "/usage".into(),
            "--output-format".into(),
            "json".into(),
        ],
        &paths.root,
        &[
            ("HOME", home.to_string_lossy().into_owned()),
            ("USERPROFILE", home.to_string_lossy().into_owned()),
        ],
        None,
        std::time::Duration::from_secs(30),
        ACCOUNT_RESPONSE_LIMIT,
    )?;
    let v: Value = serde_json::from_slice(&bytes)?;
    let mut s = parse("agy", &v)?;
    s.identity = hash(home.to_string_lossy().as_bytes());
    Ok(s)
}
fn copilot(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    let a = secret(entry, paths)?;
    let token = a["key"].as_str().context("NeedsLogin: 请连接 GitHub")?;
    let h = bearer(token)?;
    let user = http_json("GET", "https://api.github.com/user", &h, &Value::Null)?;
    let v = http_json(
        "GET",
        "https://api.github.com/copilot_internal/user",
        &h,
        &Value::Null,
    )?;
    let mut s = parse("copilot", &v)?;
    s.identity = user["id"]
        .as_i64()
        .context("GitHub 账户未提供身份")?
        .to_string();
    Ok(s)
}
pub(super) fn api(entry: &Entry, paths: &Paths) -> Result<Snapshot> {
    let credentials = secret(entry, paths)?;
    if entry.provider == "volcengine" {
        return super::readers::volcengine(entry, &credentials);
    }
    let key = credentials["key"]
        .as_str()
        .context("NeedsSetup: 请填写 API Key")?;
    let root = base(entry)?;
    let mut headers = bearer(key)?;
    let path = match entry.provider.as_str() {
        "deepseek" => "/user/balance",
        "stepfun" => "/v1/accounts",
        "siliconflow" => "/v1/user/info",
        "openrouter" => "/api/v1/credits",
        "novita" => "/v3/user/balance",
        "kimi" => "/coding/v1/usages",
        "minimax" => "/v1/api/openplatform/coding_plan/remains",
        "ollama_cloud" => "/api/balance",
        "opencode_go" => "/zen/go/v1/usage",
        "zhipu" | "zhipu_team" => {
            headers[0].1 = key.into();
            if entry.provider == "zhipu_team" {
                if entry.organization.is_empty() || entry.project.is_empty() {
                    bail!("NeedsSetup: 请填写组织与项目 ID");
                }
                headers.extend([
                    ("bigmodel-organization", entry.organization.clone()),
                    ("bigmodel-project", entry.project.clone()),
                ]);
                "/api/monitor/usage/quota/limit?type=2"
            } else {
                "/api/monitor/usage/quota/limit"
            }
        }
        "zenmux" => "",
        "command_code" => return command_code(entry, key, &root),
        _ => bail!("NeedsSetup: 未知查询类型"),
    };
    let mut v = http_json("GET", &format!("{root}{path}"), &headers, &Value::Null)?;
    let mut kind = entry.provider.as_str();
    if kind == "zhipu" && no_glm_plan(&v) {
        v = http_json(
            "GET",
            &format!("{root}/api/biz/account/query-customer-account-report"),
            &headers,
            &Value::Null,
        )?;
        kind = "zhipu_balance";
    }
    let mut s = parse(kind, &v)?;
    if (kind == "zhipu_balance" && root.contains("api.z.ai"))
        || (kind == "siliconflow" && root.contains("siliconflow.com"))
    {
        for m in &mut s.metrics {
            m.unit = "USD".into();
        }
    }
    s.identity = hash(key.as_bytes());
    Ok(s)
}
fn no_glm_plan(v: &Value) -> bool {
    let msg = v["msg"].as_str().unwrap_or("").to_lowercase();
    v["success"] == false
        && (msg.contains("coding plan") || msg.contains("codingplan"))
        && [
            "不存在",
            "没有",
            "未开通",
            "not exist",
            "not found",
            "not have",
            "no coding plan",
            "not subscribed",
        ]
        .iter()
        .any(|s| msg.contains(s))
}
fn metric(id: &str, used: Option<f64>, reset: Option<i64>, minutes: Option<i64>) -> Metric {
    Metric {
        id: id.into(),
        label: id.into(),
        used_percent: used.filter(|n| n.is_finite() && *n >= 0.0),
        resets_at: reset,
        window_minutes: minutes,
        ..Default::default()
    }
}
fn balance(s: &mut Snapshot, id: &str, remaining: Option<f64>, unit: &str) {
    if let Some(n) = remaining {
        s.metrics.push(Metric {
            id: id.into(),
            label: id.into(),
            remaining: Some(n),
            unit: unit.into(),
            ..Default::default()
        });
    }
}
pub(super) fn parse(kind: &str, v: &Value) -> Result<Snapshot> {
    if v["success"] == false
        || v["base_resp"]["status_code"]
            .as_i64()
            .is_some_and(|n| n != 0)
    {
        bail!("账户接口返回业务错误");
    }
    let mut s = Snapshot {
        membership: Membership {
            unavailable: "供应商未提供会员日期".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    match kind {
        "deepseek" => {
            for row in v["balance_infos"].as_array().context("余额格式无效")? {
                balance(
                    &mut s,
                    row["currency"].as_str().unwrap_or("余额"),
                    num(&row["total_balance"]),
                    row["currency"].as_str().unwrap_or("CNY"),
                );
            }
        }
        "stepfun" => balance(&mut s, "余额", num(&v["balance"]), "CNY"),
        "siliconflow" => balance(&mut s, "余额", num(&v["data"]["totalBalance"]), "CNY"),
        "openrouter" => balance(
            &mut s,
            "余额",
            num(&v["data"]["total_credits"])
                .zip(num(&v["data"]["total_usage"]))
                .map(|(a, b)| a - b),
            "USD",
        ),
        "novita" => balance(
            &mut s,
            "余额",
            num(&v["availableBalance"]).map(|n| n / 10000.0),
            "USD",
        ),
        "zhipu_balance" => balance(
            &mut s,
            "余额",
            num(&v["data"]["availableBalance"]).or_else(|| num(&v["data"]["balance"])),
            "CNY",
        ),
        "claude" => {
            for (key, row) in v.as_object().context("额度格式无效")? {
                if key == "extra_usage" {
                    continue;
                }
                if row.is_object() && row.get("utilization").is_some() {
                    s.metrics.push(metric(
                        key,
                        num(&row["utilization"]),
                        timestamp(&row["resets_at"]),
                        if key == "five_hour" {
                            Some(300)
                        } else if key.starts_with("seven_day") {
                            Some(10080)
                        } else {
                            None
                        },
                    ));
                }
            }
        }
        "gemini" => {
            for row in v["buckets"].as_array().context("额度格式无效")? {
                if let Some(f) = num(&row["remainingFraction"]) {
                    s.metrics.push(metric(
                        row["modelId"].as_str().unwrap_or("模型额度"),
                        Some((1.0 - f) * 100.0),
                        timestamp(&row["resetTime"]),
                        None,
                    ));
                }
            }
        }
        "agy" => {
            if v["status"] != "SUCCESS" {
                bail!("NeedsLogin: agy 登录或用量读取失败");
            }
            for group in v["command"]["data"]["groups"]
                .as_array()
                .context("额度分组无效")?
            {
                for row in group["buckets"].as_array().context("额度分桶无效")? {
                    if let Some(f) = num(&row["remaining_fraction"]) {
                        s.metrics.push(metric(
                            row["id"].as_str().unwrap_or("额度"),
                            Some((1.0 - f) * 100.0),
                            timestamp(&row["reset_time"]),
                            None,
                        ));
                    }
                }
            }
        }
        "copilot" => {
            s.plan = v["copilot_plan"].as_str().unwrap_or("").into();
            for (key, row) in v["quota_snapshots"]
                .as_object()
                .context("Copilot 额度格式无效")?
            {
                if row["unlimited"] == true {
                    s.metrics.push(Metric {
                        id: key.clone(),
                        label: key.clone(),
                        unlimited: true,
                        ..Default::default()
                    });
                    continue;
                }
                let total = num(&row["entitlement"]);
                let remaining = num(&row["remaining"]);
                let mut m = metric(
                    key,
                    total
                        .zip(remaining)
                        .filter(|(t, _)| *t > 0.0)
                        .map(|(t, r)| (t - r) / t * 100.0),
                    timestamp(&v["quota_reset_date"]),
                    None,
                );
                if m.resets_at.is_none() {
                    if let Some(raw) = v["quota_reset_date"]
                        .as_str()
                        .filter(|raw| chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").is_ok())
                    {
                        m.reset_date = Some(Moment {
                            value: raw.into(),
                            date_only: true,
                        });
                    }
                }
                m.remaining = remaining;
                m.total = total;
                m.unit = "次".into();
                s.metrics.push(m);
            }
        }
        "kimi" => {
            for row in v["limits"].as_array().into_iter().flatten() {
                let d = &row["detail"];
                let total = num(&d["limit"]);
                let rem = num(&d["remaining"]);
                s.metrics.push(metric(
                    row["window"]["duration"].as_str().unwrap_or("短周期"),
                    total
                        .zip(rem)
                        .filter(|(t, _)| *t > 0.0)
                        .map(|(t, r)| (t - r) / t * 100.0),
                    timestamp(&d["resetTime"]),
                    None,
                ));
            }
            if v["usage"].is_object() {
                let d = &v["usage"];
                s.metrics.push(metric(
                    "每周",
                    num(&d["limit"])
                        .zip(num(&d["remaining"]))
                        .filter(|(t, _)| *t > 0.0)
                        .map(|(t, r)| (t - r) / t * 100.0),
                    timestamp(&d["resetTime"]),
                    Some(10080),
                ));
            }
        }
        "zhipu" | "zhipu_team" => {
            s.plan = v["data"]["level"].as_str().unwrap_or("").into();
            for (i, row) in v["data"]["limits"]
                .as_array()
                .context("额度格式无效")?
                .iter()
                .enumerate()
            {
                if row["type"] != "TOKENS_LIMIT" {
                    continue;
                }
                s.metrics.push(metric(
                    &format!("额度 {}", i + 1),
                    num(&row["percentage"]),
                    timestamp(&row["nextResetTime"]),
                    match row["unit"].as_i64() {
                        Some(3) if row["number"] == 5 => Some(300),
                        Some(6) => Some(10080),
                        _ => None,
                    },
                ));
            }
        }
        "minimax" => {
            let rows = v["model_remains"]
                .as_array()
                .context("MiniMax 额度格式无效")?;
            let row = rows
                .iter()
                .find(|r| r["model_name"] == "general")
                .context("未提供编程额度")?;
            if let Some(p) = num(&row["current_interval_remaining_percent"]) {
                s.metrics.push(metric(
                    "五小时",
                    Some(100.0 - p),
                    timestamp(&row["end_time"]),
                    Some(300),
                ));
            }
            if matches!(row["current_weekly_status"].as_i64(), Some(1 | 2)) {
                if let Some(p) = num(&row["current_weekly_remaining_percent"]) {
                    s.metrics.push(metric(
                        "每周",
                        Some(100.0 - p),
                        timestamp(&row["weekly_end_time"]),
                        Some(10080),
                    ));
                }
            }
        }
        "zenmux" => {
            for (key, label, minutes) in [
                ("quota_5_hour", "五小时", 300),
                ("quota_7_day", "每周", 10080),
            ] {
                if let Some(p) = num(&v["data"][key]["usage_percentage"]) {
                    s.metrics.push(metric(
                        label,
                        Some(p * 100.0),
                        timestamp(&v["data"][key]["resets_at"]),
                        Some(minutes),
                    ));
                }
            }
            s.plan = v["data"]["plan"]["tier"].as_str().unwrap_or("").into();
        }
        "opencode_go" => {
            for key in ["rolling", "weekly", "monthly"] {
                let row = &v["usage"][key];
                if let Some(p) = num(&row["percent"]) {
                    s.metrics.push(metric(
                        key,
                        Some(p),
                        if p > 0.0 {
                            timestamp(&row["resetsAt"])
                        } else {
                            None
                        },
                        None,
                    ));
                }
            }
        }
        "ollama_cloud" => {
            let row = &v["included"];
            balance(&mut s, "本期余额", num(&row["balance_usd"]), "USD");
            if let Some(m) = s.metrics.first_mut() {
                m.total = num(&row["allowance_usd"]);
                m.used_percent = m
                    .remaining
                    .zip(m.total)
                    .filter(|(_, total)| *total > 0.0)
                    .map(|(left, total)| ((total - left) / total * 100.0).clamp(0.0, 100.0));
                m.resets_at = timestamp(&row["period"]["until"]);
            }
            for key in ["session", "weekly"] {
                if let Some(p) = num(&row[key]["remaining_percent"]) {
                    s.metrics.push(metric(
                        key,
                        Some(100.0 - p),
                        timestamp(&row[key]["resets_at"]),
                        None,
                    ));
                }
            }
        }
        "volcengine" => {
            let r = v.get("Result").unwrap_or(v);
            for (key, label, mins) in [
                ("AFPFiveHour", "五小时", 300),
                ("AFPWeekly", "每周", 10080),
                ("AFPMonthly", "每月", 43200),
            ] {
                if let Some((total, used)) = num(&r[key]["Quota"])
                    .zip(num(&r[key]["Used"]))
                    .filter(|(q, _)| *q > 0.0)
                {
                    s.metrics.push(metric(
                        label,
                        Some(used / total * 100.0),
                        timestamp(&r[key]["ResetTime"]),
                        Some(mins),
                    ));
                }
            }
            if s.metrics.is_empty() {
                for row in r
                    .get("QuotaUsage")
                    .or_else(|| r.get("Usages"))
                    .or_else(|| r.get("Details"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let label = row["Level"]
                        .as_str()
                        .or_else(|| row["Type"].as_str())
                        .or_else(|| row["Period"].as_str())
                        .unwrap_or("额度");
                    let percent = num(&row["Percent"])
                        .or_else(|| num(&row["UsedPercent"]))
                        .or_else(|| num(&row["UsagePercent"]));
                    if percent.is_some() {
                        s.metrics.push(metric(
                            label,
                            percent,
                            timestamp(
                                row.get("ResetTime")
                                    .or_else(|| row.get("ResetTimestamp"))
                                    .unwrap_or(&Value::Null),
                            ),
                            None,
                        ));
                    }
                }
            }
        }
        _ => bail!("未实现的供应商解析器"),
    }
    s.metrics.retain(|m| {
        m.unlimited || m.remaining.is_some() || m.used_percent.is_some() || m.reset_key().is_some()
    });
    if s.metrics.is_empty() {
        bail!("供应商未返回可识别的用量或余额；保留缓存");
    }
    Ok(s)
}

fn command_code(_entry: &Entry, key: &str, root: &str) -> Result<Snapshot> {
    let h = bearer(key)?;
    let who = http_json(
        "GET",
        &format!("{root}/alpha/whoami?limits=1"),
        &h,
        &Value::Null,
    )?;
    let org = who["org"]["id"].as_str().unwrap_or("");
    let mut u = url::Url::parse(&format!("{root}/alpha/billing/credits"))?;
    if !org.is_empty() {
        u.query_pairs_mut().append_pair("orgId", org);
    }
    let credits = http_json("GET", u.as_str(), &h, &Value::Null)?;
    u.set_path("/alpha/billing/subscriptions");
    let subscription = http_json("GET", u.as_str(), &h, &Value::Null)?;
    u.set_path("/alpha/usage/summary");
    if let Some(start) = subscription["data"]["currentPeriodStart"].as_str() {
        u.query_pairs_mut().append_pair("since", start);
    }
    let summary = http_json("GET", u.as_str(), &h, &Value::Null)?;
    let mut s = command_code_parse(&credits, &summary)?;
    s.metrics[0].resets_at = timestamp(&subscription["data"]["currentPeriodEnd"]);
    s.plan = subscription["data"]["planId"].as_str().unwrap_or("").into();
    s.identity = hash(key.as_bytes());
    Ok(s)
}
pub(super) fn command_code_parse(credits: &Value, summary: &Value) -> Result<Snapshot> {
    let mut s = Snapshot::default();
    let c = credits
        .get("credits")
        .filter(|c| c.is_object())
        .context("Command Code 额度格式无效")?;
    let total = ["monthlyCredits", "purchasedCredits", "freeCredits"]
        .iter()
        .filter_map(|k| num(&c[k]))
        .reduce(|a, b| a + b)
        .context("Command Code 未提供余额")?;
    balance(&mut s, "额度", Some(total), "USD");
    if num(&summary["totalCost"]).is_none() {
        bail!("Command Code 未返回统计");
    }
    for (name, id) in [("fiveHour", "五小时"), ("weekly", "每周")] {
        let w = credits
            .pointer(&format!("/windowLimits/{name}"))
            .or_else(|| c.pointer(&format!("/windowLimits/{name}")));
        if let Some(w) = w {
            if let Some((cap, used)) = num(&w["cap"])
                .zip(num(&w["used"]))
                .filter(|(c, _)| *c > 0.0)
            {
                s.metrics.push(metric(
                    id,
                    Some(used / cap * 100.0),
                    timestamp(&w["resetAt"]),
                    None,
                ));
            }
        }
    }
    s.membership.unavailable = "供应商未提供可验证的续费状态".into();
    if s.metrics.is_empty() {
        bail!("Command Code 未提供用量");
    }
    Ok(s)
}

fn enrich_web(entry: &Entry, paths: &Paths, s: &mut Snapshot) {
    if !paths.profile(&entry.profile()).exists() {
        return;
    }
    let Ok(p) = provider(&entry.provider) else {
        return;
    };
    if p.billing.is_empty() {
        return;
    }
    let script = format!(
        "(()=>{{globalThis.__sifmoBillingAccount={};return {};}})()",
        serde_json::to_string(&s.account_id).unwrap_or_else(|_| "null".into()),
        include_str!("../../assets/subscription.js")
            .trim()
            .trim_end_matches(';')
    );
    if let Ok(v) = crate::browser::run_timed(
        paths,
        &entry.profile(),
        &p.billing,
        &script,
        std::time::Duration::from_secs(8),
        false,
    ) {
        if v["identity"].as_str() != Some(s.identity.as_str()) {
            return;
        }
        if !s.account_id.is_empty() && v["account_id"].as_str() != Some(s.account_id.as_str()) {
            return;
        }
        if let Ok(m) = web_membership(&v) {
            s.membership = m;
        }
    }
}
pub(super) fn web_membership(v: &Value) -> Result<Membership> {
    if v["ready"] != true || v["login"] == true {
        bail!("NeedsLogin: 请连接账单页面");
    }
    if v.get("renews_at").is_none() || v.get("expires_at").is_none() {
        bail!("账单日期字段不完整");
    }
    let date = |key: &str| -> Result<Option<Moment>> {
        let value = &v[key];
        if value.is_null() {
            return Ok(None);
        }
        if let Some(raw) = value.as_str() {
            if chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").is_ok() {
                return Ok(Some(Moment {
                    value: raw.into(),
                    date_only: true,
                }));
            }
        }
        Ok(Some(Moment::instant(
            timestamp(value).context("账单日期无效")?,
        )))
    };
    Ok(Membership {
        renews_at: date("renews_at")?,
        expires_at: date("expires_at")?,
        verified: true,
        observed_at: Utc::now().timestamp(),
        source: v["url"].as_str().unwrap_or("").into(),
        ..Default::default()
    })
}

fn hmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().to_vec()
}
pub(super) fn volc_signature(
    ak: &str,
    sk: &str,
    region: &str,
    query: &str,
    now: DateTime<Utc>,
) -> (String, String, String) {
    let date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let short = now.format("%Y%m%d").to_string();
    let sha = hash(b"");
    let signed = "host;x-date;x-content-sha256;content-type";
    let canonical=format!("POST\n/\n{query}\nhost:open.volcengineapi.com\nx-date:{date}\nx-content-sha256:{sha}\ncontent-type:application/json; charset=utf-8\n\n{signed}\n{sha}");
    let scope = format!("{short}/{region}/ark/request");
    let message = format!(
        "HMAC-SHA256\n{date}\n{scope}\n{}",
        hash(canonical.as_bytes())
    );
    let k = hmac(sk.as_bytes(), short.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"ark");
    let k = hmac(&k, b"request");
    let sig = hmac(&k, message.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    (
        format!("HMAC-SHA256 Credential={ak}/{scope}, SignedHeaders={signed}, Signature={sig}"),
        date,
        sha,
    )
}
fn volcengine(entry: &Entry, c: &Value) -> Result<Snapshot> {
    let root = base(entry)?;
    let host = url::Url::parse(&root)?.host_str().unwrap().to_string();
    let region = host
        .strip_prefix("ark.")
        .and_then(|s| s.strip_suffix(".volces.com"))
        .context("火山区域无效")?;
    let ak = c["key"]
        .as_str()
        .context("NeedsSetup: 请填写 AccessKey ID")?;
    let sk = c["secret"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("NeedsSetup: 请填写 Secret AccessKey")?;
    for action in ["GetAFPUsage", "GetCodingPlanUsage"] {
        let query = format!("Action={action}&Region={region}&Version=2024-01-01");
        let (authorization, date, sha) = volc_signature(ak, sk, region, &query, Utc::now());
        let r = crate::http::request_without_redirect(
            "POST",
            &format!("https://open.volcengineapi.com/?{query}"),
            &[
                ("Authorization", authorization),
                ("X-Date", date),
                ("X-Content-Sha256", sha),
                ("Content-Type", "application/json; charset=utf-8".into()),
            ],
            b"",
            ACCOUNT_TIMEOUT_SECONDS,
            ACCOUNT_RESPONSE_LIMIT,
        )?;
        if matches!(r.status, 401 | 403) {
            bail!("NeedsLogin: 火山 AK/SK 无效或权限不足");
        }
        if r.status != 200 {
            bail!("火山接口 HTTP {}", r.status);
        }
        let v: Value = serde_json::from_slice(&r.bytes)?;
        if v.pointer("/ResponseMetadata/Error").is_some() {
            continue;
        }
        if let Ok(mut s) = parse("volcengine", &v) {
            s.identity = hash(ak.as_bytes());
            return Ok(s);
        }
    }
    bail!("火山接口未返回有效套餐额度；请检查 AK/SK 和权限")
}
