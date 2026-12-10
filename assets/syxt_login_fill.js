(() => {
  if (window.__sifmoFill) return;
  window.__sifmoFill = true;
  if (!window.chrome || !window.chrome.webview) return;
  const setValue = (input, value) => {
    const proto = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
    if (proto && proto.set) proto.set.call(input, value);
    else input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  };
  window.chrome.webview.addEventListener("message", (event) => {
    const data = event.data;
    if (!data || data.sifmo !== "syxt-fill") return;
    if (window.__sifmoFilled) return;
    const href = String(location.href || "");
    const host = String(location.hostname || "").toLowerCase();
    if (!/\/cas\/login(?:[/?#]|$)/i.test(href) && host !== "login.xjtu.edu.cn") return;
    const password = document.querySelector("input[type=password]");
    if (!password || password.offsetParent === null) return;
    const form = password.form;
    if (!form) return;
    const user = form.querySelector(
      "input[name='username'], input#username, input[name='user'], input[type='text'], input[type='email']"
    );
    if (!user || user.disabled) return;
    setValue(user, String(data.username || ""));
    setValue(password, String(data.password || ""));
    if (data.submit === false) {
      window.__sifmoFilled = "fields";
      return;
    }
    window.__sifmoFilled = "submit";
    if (typeof form.requestSubmit === "function") form.requestSubmit();
    else form.submit();
  });
})();
