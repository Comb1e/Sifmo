(() => {
  if (window.__sifmoLoginCapture) return;
  window.__sifmoLoginCapture = true;
  const send = (form) => {
    if (!form || !form.querySelector) return;
    const password = form.querySelector("input[type=password]");
    if (!password || !password.value) return;
    const user = form.querySelector(
      "input[name='username'], input#username, input[name='user'], input[type='text'], input[type='email']"
    );
    if (!user || !user.value) return;
    if (!window.chrome || !window.chrome.webview) return;
    window.chrome.webview.postMessage({
      sifmo: "syxt-login",
      username: user.value,
      password: password.value
    });
  };
  document.addEventListener("submit", (event) => send(event.target), true);
  document.addEventListener(
    "click",
    (event) => {
      const node = event.target && event.target.closest
        ? event.target.closest("button, input[type='submit']")
        : null;
      if (!node) return;
      const form = node.form || (node.closest ? node.closest("form") : null);
      send(form);
    },
    true
  );
})();
