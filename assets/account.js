(() => {
  const text = document.body?.innerText || '';
  const login = /sign in|log in|登录/i.test(text) && !/sign out|log out|manage subscription|current plan|usage|用量|额度|续费|到期/i.test(text);
  const patterns = [/(?:resets? (?:on|at|in)?|next reset|重置(?:时间)?)[^\n]{0,160}/ig,
    /(?:renews? (?:on|at)?|renewal|next billing|expires? (?:on|at)?|access until|续费|到期)[^\n]{0,160}/ig];
  const evidence = patterns.flatMap(p=>[...text.matchAll(p)].map(m=>m[0]));
  const times = [...document.querySelectorAll('time[datetime]')].map(t=>({value:t.getAttribute('datetime'), context:t.parentElement.innerText}));
  return {ready: !login && (evidence.length > 0 || times.length > 0), login,
    url:location.href, evidence, times, title:document.title};
})()
