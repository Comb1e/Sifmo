(() => {
  const empty = {ready: false, login: false, challenge: false, filled: "", term: "", termStart: "", rows: []};
  const challenge = !!document.querySelector("input[name*='captcha' i], input[name*='sms' i], input[name*='otp' i], img[src*='captcha' i], .geetest, #captcha");
  const filled = window.__sifmoFilled || "";
  const ask = {ready: false, login: true, challenge, filled, term: "", termStart: "", rows: []};
  const href = String(location.href || "");
  // The proxied CAS page is still webvpn.xjtu.edu.cn. Report it as login and do not
  // call the timetable API, or a failed call is mistaken for a dead WebVPN ticket.
  const asking = location.hostname !== "webvpn.xjtu.edu.cn"
    || /org\.xjtu\.edu\.cn/i.test(href)
    || /\/login(?:[/?#]|$)/i.test(href)
    || /cas_login/i.test(href);
  if (asking) return ask;
  if (!href.includes("/jwapp/")) return empty;
  const job = window.__sifmoJwxt || (window.__sifmoJwxt = {started: false, done: false, login: false, value: null});
  if (job.value) return job.value;
  if (job.done && job.login) {
    job.started = false;
    job.done = false;
  }
  if (!job.started) {
    job.started = true;
    job.login = false;
    job.done = false;
    const headers = {
      Accept: "application/json, text/javascript, */*; q=0.01",
      "Content-Type": "application/x-www-form-urlencoded; charset=UTF-8"
    };
    const post = (path, body) => {
      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), 20000);
      return fetch("__JWXT_ORIGIN__" + path, {
        method: "POST",
        credentials: "include",
        headers,
        body,
        redirect: "follow",
        signal: controller.signal
      }).then(async (response) => {
        clearTimeout(timer);
        const text = await response.text();
        const trimmed = text.trim();
        const head = trimmed.slice(0, 1500);
        const html = /^\s*</.test(trimmed);
        if (!response.ok || response.status === 401 || response.status === 403 || (html && /登录|统一身份认证/.test(head))) {
          throw new Error("login");
        }
        try {
          return JSON.parse(trimmed);
        } catch (parseError) {
          throw new Error("login");
        }
      }).catch((error) => {
        clearTimeout(timer);
        throw error;
      });
    };
    post("/jwapp/sys/wdkb/modules/jshkcb/dqxnxq.do", "").then((termBody) => {
      const term = String(termBody.datas.dqxnxq.rows[0].DM || "");
      if (!term) throw new Error("login");
      const parts = term.split("-");
      const year = parts[0] + "-" + parts[1];
      const semester = parts[2] || "";
      return Promise.all([
        term,
        post("/jwapp/sys/wdkb/modules/xskcb/xskcb.do", "XNXQDM=" + encodeURIComponent(term)),
        post("/jwapp/sys/wdkb/modules/jshkcb/cxjcs.do", "XN=" + encodeURIComponent(year) + "&XQ=" + encodeURIComponent(semester)).catch(() => null)
      ]);
    }).then(([term, schedule, start]) => {
      const source = schedule && schedule.datas && schedule.datas.xskcb && schedule.datas.xskcb.rows || [];
      const rows = source.slice(0, 300).map((row) => ({
        KCM: row.KCM || "",
        SKZC: row.SKZC || "",
        SKXQ: row.SKXQ,
        KSJC: row.KSJC,
        JSJC: row.JSJC,
        JASMC: row.JASMC || "",
        SKJS: row.SKJS || ""
      }));
      let termStart = "";
      try {
        termStart = String(start.datas.cxjcs.rows[0].XQKSRQ || "");
      } catch (error) {}
      job.value = {ready: true, login: false, challenge: false, filled: "", term, termStart, rows};
      job.login = false;
    }).catch(() => {
      job.login = true;
      job.value = null;
    }).finally(() => {
      job.done = true;
    });
  }
  if (!job.done) return empty;
  if (job.value) return job.value;
  return ask;
})()
