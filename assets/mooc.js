(() => {
  const text = document.body?.innerText || '';
  const term = new URL(location.href).searchParams.get('tid');
  // Outline calls read metadata only; no questions, attempts, answers or submissions.
  const api = window.__calendarOutline || (window.__calendarOutline = {started:false,done:false,rows:[]});
  if (!api.started && /^\d+$/.test(term || '') && window.__calendarCsrf) {
    api.started = true;
    const token = encodeURIComponent(window.__calendarCsrf);
    fetch('/web/j/courseBean.getLastLearnedMocTermDto.rpc?csrfKey=' + token, {
      method:'POST',credentials:'include',headers:{'Content-Type':'application/json;charset=UTF-8'},
      body:JSON.stringify({termId:Number(term)})
    }).then(r=>r.ok?r.json():Promise.reject()).then(data=>{
      if (!data.result || (data.code !== undefined && data.code !== 0 && data.code !== 200)) return;
      let visited = 0;
      const walk = (node, path) => {
        if (!node || typeof node !== 'object' || ++visited > 20000) return;
        if (Array.isArray(node)) { node.forEach((n,i)=>walk(n,path+'/'+i)); return; }
        const type = String(node.contentType ?? node.type ?? node.test?.type ?? '');
        const title = node.name || node.title || node.unitName;
        const assessment = ['2','3','6'].includes(type) || node.taskType==='exam' || Number(node.examId)>0;
        if (assessment && title) {
          const dates = {};
          for (const source of [node,node.test,...(node.parts || [])]) {
            if (!source || typeof source !== 'object') continue;
            for (const key of ['startTime','endTime','deadline','submitStartTime','submitEndTime','examStartTime','examEndTime','testEndTime','homeworkEndTime','evaluateStart','evaluateEnd','evaluationEndTime','evaluateScoreReleaseTime','closeTime']) {
              const raw = source[key]; if (raw === null || raw === undefined || raw === '' || Number(raw) <= 0) continue;
              const n = Number(raw); const d = Number.isFinite(n) ? new Date(n < 100000000000 ? n*1000 : n) : null;
              dates[key] = d && !isNaN(d.getTime()) ? d.toISOString() : String(raw);
            }
          }
          api.rows.push({id:String(node.id ?? node.test?.id ?? path),title:String(title),type,dates});
        }
        for (const [key,value] of Object.entries(node)) {
          if (['test','parts','questions','question','answers','answer','userinfo','userInfo','studentInfo'].includes(key)) continue;
          if (value && typeof value==='object') walk(value,path+'/'+key);
        }
      };
      walk(data.result,'term'); api.rows.sort((a,b)=>a.id.localeCompare(b.id));
      api.valid = visited <= 20000; api.truncated = visited > 20000;
    }).catch(()=>{}).finally(()=>{api.done=true});
  }
  if (api.started && !api.done) return {ready:false,login,term};
  const metadata = api.valid ? JSON.stringify(api.rows) : '';
  const links = [...document.querySelectorAll('a')].filter(a => /^(测验与作业|考试)$/.test(a.textContent.trim()));
  const login = /登录后|请先登录|立即登录/.test(text) && !/退出登录|个人中心|我的课程/.test(text);
  // Only navigate course metadata tabs. Never click an assessment's start/attempt button.
  const state = window.__calendarReadState || (window.__calendarReadState = {pages: [], index: 0});
  const current = text.slice(0, 160000);
  if (/测验|作业|考试|互评/.test(current) && !state.pages.includes(current)) state.pages.push(current);
  if (links.length && state.index < links.length) {
    links[state.index++].click();
    return {ready: false, login, term, pages: state.pages};
  }
  return {ready: !login && (state.pages.length > 0 || api.valid), truncated:!!api.truncated, login, term, url: location.href,
    title: document.title, text: metadata + '\n\n' + state.pages.join('\n\n'),
    rows: [...document.querySelectorAll('[data-id], [data-test-id], .j-test-item, .m-homework-item')]
      .map(e => ({id: e.getAttribute('data-id') || e.getAttribute('data-test-id'), text: e.innerText})).filter(e=>e.text && /截止|提交|互评/.test(e.text))};
})()
