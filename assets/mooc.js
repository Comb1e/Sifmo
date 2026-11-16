(() => {
  const text = document.body?.innerText || '';
  const term = new URL(location.href).searchParams.get('tid');
  const login = /登录后|请先登录|立即登录/.test(text) && !/退出登录|个人中心|我的课程/.test(text);
  // Outline calls read metadata and used-attempt counts only. Never open a quiz or copy questions.
  const api = window.__calendarOutline || (window.__calendarOutline = {started:false,done:false,rows:[],startedAt:0});
  if (!api.started && /^\d+$/.test(term || '') && window.__calendarCsrf) {
    api.started = true;
    api.startedAt = Date.now();
    const token = encodeURIComponent(window.__calendarCsrf);
    const init = {method:'POST',credentials:'include',headers:{'Content-Type':'application/json;charset=UTF-8'},body:JSON.stringify({termId:Number(term)})};
    // A hung outline call must not block the assessment text already on the page.
    if (typeof AbortController === 'function' && typeof setTimeout === 'function') {
      const ctrl = new AbortController();
      setTimeout(() => ctrl.abort(), 25000);
      init.signal = ctrl.signal;
    }
    fetch('/web/j/courseBean.getLastLearnedMocTermDto.rpc?csrfKey=' + token, init).then(r=>r.ok?r.json():Promise.reject()).then(data=>{
      if (!data.result || (data.code !== undefined && data.code !== 0 && data.code !== 200)) return;
      const usedKeys = ['usedTryCount','usedTimes','submitCount','userSubmitCount','answerFormCount','finishedTimes','userTryCount'];
      let visited = 0;
      const walk = (node, path, crumbs) => {
        if (!node || typeof node !== 'object' || ++visited > 20000) return;
        if (Array.isArray(node)) { node.forEach((n,i)=>walk(n,path+'/'+i,crumbs)); return; }
        const type = String(node.contentType ?? node.type ?? node.test?.type ?? '');
        const title = node.name || node.title || node.unitName;
        const next = title ? crumbs.concat([String(title)]) : crumbs;
        const assessment = ['2','3','6'].includes(type) || node.taskType==='exam' || Number(node.examId)>0;
        if (assessment && title) {
          const dates = {};
          const attempts = {};
          for (const source of [node,node.test,...(node.parts || [])]) {
            if (!source || typeof source !== 'object') continue;
            for (const key of ['startTime','endTime','deadline','submitStartTime','submitEndTime','examStartTime','examEndTime','testEndTime','homeworkEndTime','evaluateStart','evaluateEnd','evaluationEndTime','evaluateScoreReleaseTime','closeTime']) {
              const raw = source[key]; if (raw === null || raw === undefined || raw === '' || Number(raw) <= 0) continue;
              const n = Number(raw); const d = Number.isFinite(n) ? new Date(n < 100000000000 ? n*1000 : n) : null;
              dates[key] = d && !isNaN(d.getTime()) ? d.toISOString() : String(raw);
            }
            for (const key of usedKeys) {
              const raw = source[key];
              if (raw === null || raw === undefined || raw === '') continue;
              const n = Number(raw);
              if (Number.isFinite(n) && n >= 0) attempts[key] = Math.max(attempts[key] ?? 0, n);
            }
          }
          api.rows.push({id:String(node.id ?? node.test?.id ?? path),title:String(title),pathTitle:next.join(' '),type,dates,attempts});
        }
        for (const [key,value] of Object.entries(node)) {
          if (['test','parts','questions','question','answers','answer','userinfo','userInfo','studentInfo'].includes(key)) continue;
          if (value && typeof value==='object') walk(value,path+'/'+key,next);
        }
      };
      walk(data.result,'term',[]); api.rows.sort((a,b)=>a.id.localeCompare(b.id));
      api.valid = visited <= 20000; api.truncated = visited > 20000;
    }).catch(()=>{}).finally(()=>{api.done=true});
  }
  const visible = /测验|作业|考试|互评/.test(text.slice(0, 160000));
  if (api.started && !api.done && !visible && Date.now() - api.startedAt < 8000) return {ready:false,login,term};
  const metadata = api.valid ? JSON.stringify(api.rows) : '';
  const links = [...document.querySelectorAll('a')].filter(a => /^(测验与作业|考试)$/.test(a.textContent.trim()));
  // Only navigate course metadata tabs. Never click an assessment's start/attempt button.
  const state = window.__calendarReadState || (window.__calendarReadState = {pages: [], index: 0});
  const current = text.slice(0, 160000);
  if (/测验|作业|考试|互评/.test(current) && !state.pages.includes(current)) state.pages.push(current);
  if (!state.pages.length && links.length && state.index < links.length) {
    links[state.index++].click();
    return {ready: false, login, term, pages: state.pages};
  }
  return {ready: !login && (state.pages.length > 0 || api.valid === true), truncated:!!api.truncated, login, term, url: location.href,
    title: document.title, text: metadata + '\n\n' + state.pages.join('\n\n'),
    rows: [...document.querySelectorAll('[data-id], [data-test-id], .j-test-item, .m-homework-item')]
      .map(e => ({id: e.getAttribute('data-id') || e.getAttribute('data-test-id'), text: e.innerText})).filter(e=>e.text && /截止|提交|互评/.test(e.text))};
})()
