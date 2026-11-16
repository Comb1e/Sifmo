(() => {
  const state = window.__calendarJwxt || (window.__calendarJwxt = {});
  if (state.value) return state.value;
  if (location.hostname !== "jwxt.xjtu.edu.cn") return {ready: false, login: true, term: "", termStart: "", rows: []};
  if (state.loginFailed) return {ready: false, login: true, term: "", termStart: "", rows: []};
  if (state.started) return {ready: false, login: false, term: "", termStart: "", rows: []};
  state.started = true;
  const headers = {
    Accept: "application/json, text/javascript, */*; q=0.01",
    "Content-Type": "application/x-www-form-urlencoded; charset=UTF-8"
  };
  const post = (path, body) => fetch("https://jwxt.xjtu.edu.cn" + path, {
    method: "POST",
    credentials: "include",
    headers,
    body
  }).then(response => {
    const type = response.headers.get("content-type") || "";
    if (!response.ok || type.indexOf("json") < 0) return Promise.reject(new Error("login"));
    return response.json();
  });
  post("/jwapp/sys/wdkb/modules/jshkcb/dqxnxq.do", "").then(termBody => {
    const term = String(termBody.datas.dqxnxq.rows[0].DM || "");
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
    const rows = source.slice(0, 300).map(row => ({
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
    state.value = {ready: true, login: false, term, termStart, rows};
  }).catch(() => {
    state.started = false;
    state.loginFailed = true;
  });
  return {ready: false, login: false, term: "", termStart: "", rows: []};
})()
