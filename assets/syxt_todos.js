(() => {
  const job = window.__syxtTodos || (window.__syxtTodos = {started: false, done: false, login: false, href: "", seen: 0});
  const href = String(location.href || "");
  const password = document.querySelector("input[type=password]");
  const challenge = !!document.querySelector("input[name*='captcha' i], input[name*='sms' i], input[name*='otp' i], img[src*='captcha' i], .geetest, #captcha");
  const filled = window.__sifmoFilled || "";
  const asking = /org\.xjtu\.edu\.cn/i.test(href)
    || /\/login(?:[/?#]|$)/i.test(href)
    || /cas_login/i.test(href)
    || !!(password && password.offsetParent !== null);
  if (asking) return {ready: false, login: true, challenge, filled};
  const onApp = /\/user\/index/.test(href) || /\/api\/todos/.test(href);
  if (!onApp || document.readyState !== "complete") return {ready: false};
  if (job.href !== href) {
    job.href = href;
    job.seen = 1;
    return {ready: false};
  }
  job.seen += 1;
  if (job.seen < 2) return {ready: false};
  if (job.done && job.login) {
    job.started = false;
    job.done = false;
  }
  if (!job.started) {
    job.started = true;
    job.login = false;
    const cap = 2000000;
    fetch("__SYXT_TODO_URL__", {credentials: "include", headers: {Accept: "application/json"}, redirect: "follow"})
      .then(async (response) => {
        const text = await response.text();
        job.status = response.status;
        job.truncated = text.length >= cap;
        job.body = text.slice(0, cap);
        const head = text.slice(0, 1500);
        const html = /^\s*</.test(text);
        job.login = response.status === 401 || response.status === 403 || (html && /统一身份认证|type=["']password["']|\/cas\/login/i.test(head));
      })
      .catch(() => { job.error = "待办读取失败"; })
      .finally(() => { job.done = true; });
  }
  if (!job.done) return {ready: false};
  return {
    ready: true,
    login: !!job.login,
    status: job.status || 0,
    truncated: !!job.truncated,
    body: job.body || "",
    error: job.error || ""
  };
})()
