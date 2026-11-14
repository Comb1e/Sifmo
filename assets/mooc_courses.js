(() => {
  // Current cards have click handlers but no href. Read only enrolled-course
  // metadata from the personal centre; discovery never opens a course/assessment.
  const state = window.__calendarCourses || (window.__calendarCourses = {rows: {}, done: false, started: false});
  const body = document.body?.innerText || '';
  const csrf = window.__calendarCsrf || '';
  const login = !csrf && /登录后|请先登录|立即登录/.test(body);
  if (!state.started && csrf) {
    state.started = true;
    (async () => {
      try {
        // 1 = MOOC, 2 = SPOC; type=30 includes current and ended enrollments.
        for (const kind of [1, 2]) {
          const seenPages = new Set();
          for (let page = 1; page <= 20; page++) {
            const controller = new AbortController();
            const timer = setTimeout(() => controller.abort(), 10000);
            let response;
            try {
              response = await fetch('/web/j/learnerCourseRpcBean.getMyLearnedCoursePanelList.rpc?csrfKey=' + encodeURIComponent(csrf), {
                method: 'POST', credentials: 'include', signal: controller.signal,
                headers: {'Content-Type': 'application/x-www-form-urlencoded'},
                body: new URLSearchParams({type: '30', p: String(page), psize: '60', courseType: String(kind)}).toString()
              });
            } finally { clearTimeout(timer); }
            if (response.status === 401 || response.status === 403) { state.login = true; throw new Error('登录已失效，请重新连接 MOOC'); }
            if (!response.ok) throw new Error('课程目录请求失败（HTTP ' + response.status + '）');
            const payload = await response.json();
            if (payload.code !== 0 || !Array.isArray(payload.result?.result)) {
              if (/登录|login/i.test(payload.message || '')) state.login = true;
              throw new Error(state.login ? '登录已失效，请重新连接 MOOC' : '课程目录格式已变化，未返回不完整列表');
            }
            const rows = payload.result.result;
            const identities = [];
            for (const course of rows) {
              const courseId = String(course.id || '');
              const school = course.schoolPanel?.shortName || '';
              const term = String(course.termPanel?.id || '');
              if (!/^\d+$/.test(courseId) || !/^[\w-]+$/.test(school) || !/^\d+$/.test(term) || !course.name) {
                throw new Error('课程缺少准确的课程或学期 ID，请使用课程链接补充');
              }
              const id = school + '-' + courseId;
              const key = id + ':' + term;
              identities.push(key);
              state.rows[key] = {id, term_id: term, name: String(course.name).slice(0, 120),
                url: 'https://www.icourse163.org/' + (kind === 2 ? 'spoc/' : '') + 'learn/' + id + '?tid=' + term, enabled: false};
            }
            const pagination = payload.result.pagination || {};
            const last = Number(pagination.totlePageCount ?? pagination.totalPageCount);
            const total = Number(pagination.totleCount ?? pagination.totalCount);
            const pageSize = Number(pagination.pageSize || 60);
            const signature = identities.join('|');
            if (rows.length && seenPages.has(signature)) throw new Error('课程目录分页重复，未返回不完整列表');
            seenPages.add(signature);
            if (Number.isFinite(last) && last >= 0 && page >= last) break;
            if (Number.isFinite(total) && total >= 0 && page * pageSize >= total) break;
            if (!rows.length) break;
            if (!Number.isFinite(last) && !Number.isFinite(total) && rows.length < pageSize) break;
            if (page === 20) { state.truncated = true; throw new Error('课程目录超过分页上限'); }
          }
        }
      } catch (error) { state.error = String(error.message || error); }
      state.done = true;
    })();
  }
  return {ready: login || state.done, login: login || !!state.login, error: state.error,
    courses: state.done && !state.error ? Object.values(state.rows).sort((a,b)=>(a.name+a.term_id).localeCompare(b.name+b.term_id)) : [],
    truncated: !!state.truncated};
})()
