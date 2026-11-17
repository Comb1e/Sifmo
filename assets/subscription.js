(async () => {
  const get = async path => {
    const r = await fetch(path, { credentials: 'same-origin' });
    if (!r.ok) throw new Error('billing unavailable');
    return r.json();
  };
  try {
    if (location.hostname === 'chatgpt.com') {
      const session = await get('/api/auth/session');
      const headers = session.accessToken ? {Authorization: `Bearer ${session.accessToken}`} : {};
      const accountId = globalThis.__sifmoBillingAccount;
      if (accountId) {
        headers['ChatGPT-Account-Id'] = accountId;
        const check = await fetch('/backend-api/accounts/check/v4-2023-04-27', {credentials:'same-origin',headers});
        if (!check.ok || (await check.json()).accounts?.[accountId]?.account?.account_id !== accountId) return {ready:false};
      }
      const r = await fetch('/backend-api/subscriptions', {credentials:'same-origin', headers});
      if (!r.ok) return {ready:false, login:r.status === 401};
      const body = await r.json();
      const date = body.active_until ?? body.activeUntil;
      const renew = body.will_renew ?? body.willRenew;
      if (date !== null && typeof date !== 'string') return {ready:false};
      if (typeof renew !== 'boolean' && !(date === null && renew === null)) return {ready:false};
      return {ready:true, identity:session.user?.email, account_id:accountId, url:location.href,
        renews_at:renew ? date : null, expires_at:renew === false ? date : null};
    }
    if (location.hostname === 'claude.ai') {
      const account = await get('/api/account');
      const org = globalThis.__sifmoBillingAccount;
      const owns = a => typeof org === 'string' && org.length > 0 &&
        Array.isArray(a.memberships) && a.memberships.some(m => m.organization?.uuid === org);
      if (!owns(account)) return {ready:false};
      const body = await get(`/api/organizations/${encodeURIComponent(org)}/subscription_details`);
      if (!['active','trialing','canceled'].includes(body.status)) return {ready:false};
      if (!['plan_ending_at','plan_ending_before','next_charge_at','next_charge_date'].every(k => Object.hasOwn(body,k))) return {ready:false};
      const after = await get('/api/account');
      if (!owns(after) || after.uuid !== account.uuid) return {ready:false};
      const end = body.plan_ending_at ?? body.plan_ending_before;
      return {ready:true, identity:account.uuid, account_id:org, url:location.href,
        expires_at:end, renews_at:end == null && body.status !== 'canceled' ? body.next_charge_at ?? body.next_charge_date : null};
    }
    return {ready:false};
  } catch { return {ready:false, login:true}; }
})()
