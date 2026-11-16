// Permanent regression checks, executed by CI without network or account data.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const script = fs.readFileSync('assets/mooc_courses.js', 'utf8');
const row = (id, term) => ({id, name: '测试课程', schoolPanel: {shortName: 'TEST'}, termPanel: {id: term}});
async function collect(reply, csrf = 'fixture') {
  const calls = [];
  const context = vm.createContext({window: {__calendarCsrf: csrf}, document: {body: {innerText: csrf ? '个人中心 我的课程' : '请先登录'}},
    URLSearchParams, AbortController, setTimeout, clearTimeout,
    fetch: async (url, options) => {
      assert.ok(url.startsWith('/web/j/learnerCourseRpcBean.getMyLearnedCoursePanelList.rpc?'));
      assert.equal(options.credentials, 'include');
      const parameters = Object.fromEntries(new URLSearchParams(options.body));
      calls.push(parameters);
      const value = reply(parameters);
      return {ok: value.status ? value.status === 200 : true, status: value.status || 200, json: async () => value};
    }});
  for (let i = 0; i < 100; i++) {
    const result = vm.runInContext(script, context);
    if (result.ready) return {result: JSON.parse(JSON.stringify(result)), calls};
    await new Promise(setImmediate);
  }
  throw new Error('collector did not finish');
}
const payload = (rows, pageCount = 1) => ({code: 0, result: {result: rows, pagination: {totlePageCount: pageCount, pageSize: 60}}});
test('JavaScript-only cards: catalogue discovers both course types without anchors or assessment calls', async () => {
  const {result, calls} = await collect(p => payload([row(p.courseType, 100 + Number(p.courseType))]));
  assert.equal(result.courses.length, 2);
  assert.equal(calls.length, 2);
  assert.ok(result.courses.every(c => c.enabled === false));
  assert.ok(result.courses.some(c => c.url.includes('/spoc/learn/')));
});
test('pagination, duplicate suppression and distinct teaching sessions', async () => {
  const {result, calls} = await collect(p => p.courseType === '2' ? payload([]) : payload([row(1, Number(p.p) + 10), row(2, 50)], 2));
  assert.equal(result.courses.length, 3);
  assert.equal(calls.length, 3);
});
test('valid empty enrollment is successful', async () => {
  const {result} = await collect(() => payload([]));
  assert.equal(result.ready, true);
  assert.equal(result.error, undefined);
  assert.equal(result.courses.length, 0);
});
test('expired login and missing session are distinguished from an empty catalogue', async () => {
  const expired = await collect(() => ({status: 401}));
  assert.equal(expired.result.login, true);
  const missing = await collect(() => {throw Error('must not fetch');}, '');
  assert.equal(missing.result.login, true);
  assert.equal(missing.calls.length, 0);
});
test('malformed response never returns a partial catalogue', async () => {
  const {result} = await collect(p => p.courseType === '1' ? payload([row(1, 10)]) : {code: 0, result: {unexpected: []}});
  assert.ok(result.error);
  assert.equal(result.courses.length, 0);
});
test('course outline records a used attempt and chapter path without opening the quiz', async () => {
  const outline = fs.readFileSync('assets/mooc.js', 'utf8');
  const context = vm.createContext({
    window: {__calendarCsrf: 'fixture'},
    document: {
      title: '课程',
      body: {innerText: '个人中心 我的课程 章节目录'},
      querySelectorAll: () => []
    },
    location: {href: 'https://www.icourse163.org/learn/ABC?tid=99'},
    URL,
    fetch: async (url, options) => {
      assert.equal(url, '/web/j/courseBean.getLastLearnedMocTermDto.rpc?csrfKey=fixture');
      assert.equal(options.method, 'POST');
      assert.deepEqual(JSON.parse(options.body), {termId: 99});
      return {ok: true, json: async () => ({code: 0, result: {chapters: [
        {name: '第四章', lessons: [{name: '综合测验', contentType: 2, test: {usedTryCount: 1, tryCount: 3, questions: [{title: '秘密试题'}]}}]},
        {name: '第三章', lessons: [{name: '综合测验', contentType: 2, test: {usedTryCount: 0}}]}
      ]}})};
    }
  });
  let result;
  for (let i = 0; i < 20; i++) {
    result = vm.runInContext(outline, context);
    if (result.ready) break;
    await new Promise(setImmediate);
  }
  assert.equal(result.ready, true);
  assert.equal(result.login, false);
  const rows = JSON.parse(result.text.split('\n\n')[0]);
  assert.deepEqual(rows.map(row => [row.pathTitle, row.attempts.usedTryCount, row.attempts.tryCount]), [
    ['第四章 综合测验', 1, undefined],
    ['第三章 综合测验', 0, undefined]
  ]);
  assert.equal(result.text.includes('秘密试题'), false);
});
test('a stalled outline falls back to the assessment text already on the page', () => {
  const outline = fs.readFileSync('assets/mooc.js', 'utf8');
  let now = 1_000;
  const context = vm.createContext({
    window: {__calendarCsrf: 'fixture'},
    document: {
      title: '课程',
      body: {innerText: '个人中心 我的课程 测验 作业 截止'},
      querySelectorAll: () => []
    },
    location: {href: 'https://www.icourse163.org/learn/ABC?tid=99'},
    URL,
    Date: {now: () => now},
    fetch: () => new Promise(() => {})
  });
  const result = vm.runInContext(outline, context);
  assert.equal(result.ready, true);
  assert.equal(result.login, false);
  assert.equal(result.text.includes('测验 作业 截止'), true);
  const hidden = vm.createContext({
    window: {__calendarCsrf: 'fixture'},
    document: {
      title: '课程',
      body: {innerText: '个人中心 我的课程 章节目录'},
      querySelectorAll: () => []
    },
    location: {href: 'https://www.icourse163.org/learn/ABC?tid=99'},
    URL,
    Date: {now: () => now},
    fetch: () => new Promise(() => {})
  });
  const waiting = vm.runInContext(outline, hidden);
  assert.equal(waiting.ready, false);
  now = 10_000;
  const stillHidden = vm.runInContext(outline, hidden);
  assert.equal(stillHidden.ready, false);
  assert.equal(stillHidden.login, false);
});
test('repeating pagination fails within the bound', async () => {
  for (const pages of [2, 99]) {
    const {result, calls} = await collect(() => payload([row(1, 10)], pages));
    assert.ok(result.error.includes('分页重复'));
    assert.equal(calls.length, 2);
  }
});
