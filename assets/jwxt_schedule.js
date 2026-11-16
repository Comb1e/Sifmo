(() => {
  const empty = {ready: false, login: false, term: "", termStart: "", rows: []};
  const ask = {ready: false, login: true, term: "", termStart: "", rows: []};
  const job = window.__calendarJwxt || (window.__calendarJwxt = {started: false, done: false, login: false, value: null});
  if (location.hostname !== "jwxt.xjtu.edu.cn") return ask;
  if (job.value) return job.value;
  // A login page or a request that raced the redirect must be tried again.
  // Leaving the failure latched made the window sit until the whole budget expired.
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
      return fetch("https://jwxt.xjtu.edu.cn" + path, {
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
      job.value = {ready: true, login: false, term, termStart, rows};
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
