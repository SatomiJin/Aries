(() => {
  if (window !== window.top || location.hostname !== $HOST) return;
  // May be delivered twice; only the first copy runs.
  const mark = Symbol.for("aries");
  if (window[mark]) return;
  Object.defineProperty(window, mark, { value: true });
  // In a new tab the message port can appear a moment after the first scripts run.
  let port = null, send = null, tries = 0;
  const waiting = [];
  const post = (m) => { if (send) send(m); else if (waiting.length < 200) waiting.push(m); };
  const connect = () => {
    port = window.chrome && window.chrome.webview;
    if (!port) { if (tries++ < 500) setTimeout(connect, 20); return; }
    send = port.postMessage.bind(port);
    port.addEventListener("message", (e) => { notes(e); hear(e); });
    waiting.splice(0).forEach(send);
  };
  let hear = () => {};
  const notes = (e) => { if (e.data === "o") open = true; else if (e.data === "k") open = picking = true; };
  connect();
  // Tells the browser not to discard a tab holding text the user typed.
  addEventListener("input", (e) => { if (e.isTrusted) post("d"); }, { capture: true, passive: true, once: true });

  try { (() => { /*$SCRIPTLETS*/ })(); } catch (e) {}

  // Logins: say when a login form shows up, and report what was typed once it is submitted.
  // Aries asks before saving anything, and fills only from its own side.
  const LOGIN = 'input[type=password],input[type=email],input[autocomplete~="username"]';
  const visible = (e) => e.offsetWidth > 0 && e.offsetHeight > 0;
  let told = false, sent = "";
  const look = () => {
    if (document.hidden) return;
    if (!told && document.querySelector(LOGIN)) { told = true; post("l"); }
    if (sent && ![...document.querySelectorAll("input[type=password]")].some(visible)) { sent = ""; post("g"); }
  };
  const grab = () => {
    const all = [...document.querySelectorAll("input")];
    const pass = all.filter((e) => e.type === "password" && e.value && visible(e));
    if (pass.length !== 1) return; // none, or a "change password" form
    const names = all.slice(0, all.indexOf(pass[0])).filter((e) => /^(text|email|tel)$/.test(e.type) && e.value);
    const msg = "p\n" + JSON.stringify([names.length ? names[names.length - 1].value : "", pass[0].value]);
    if (msg !== sent) { sent = msg; post(msg); }
  };
  addEventListener("submit", (e) => { if (e.isTrusted) grab(); }, true);
  addEventListener("click", (e) => { if (e.isTrusted && e.target.closest && e.target.closest("button,[type=submit],[role=button]")) grab(); }, true);
  // Saved accounts: tell Aries where the login field is, and it shows its own list there.
  // Names and passwords never come to this side until the user picks one.
  let open = false, picking = false;
  const isLogin = (e) => {
    if (!e || e.tagName !== "INPUT" || e.readOnly || e.disabled || !visible(e)) return false;
    if (e.type === "password") return e.autocomplete !== "new-password";
    if (!/^(text|email|tel)$/.test(e.type)) return false;
    if (e.type === "email" || /username/.test(e.autocomplete)) return true;
    const all = [...document.querySelectorAll("input")].filter((i) => /^(text|email|tel|password)$/.test(i.type) && visible(i));
    const next = all[all.indexOf(e) + 1];
    return !!next && next.type === "password";
  };
  const ask = (e) => {
    if (document.hidden || !isLogin(e) || e.value) return;
    const r = e.getBoundingClientRect(), k = devicePixelRatio;
    open = true; // from here on, so a "close" sent right after is not lost
    post("u\n" + JSON.stringify([r.left, r.top, r.width, r.height].map((v) => Math.round(v * k))));
  };
  const shut = () => { if (open) { open = picking = false; post("v"); } };
  addEventListener("focusin", (e) => ask(e.target), true);
  addEventListener("focusout", shut, true);
  addEventListener("pointerdown", shut, true);
  addEventListener("click", (e) => { if (e.isTrusted && e.target === document.activeElement) ask(e.target); }, true);
  addEventListener("input", (e) => { if (e.target.value) shut(); else ask(e.target); }, true);
  addEventListener("scroll", shut, { capture: true, passive: true });
  addEventListener("resize", shut);
  addEventListener("keydown", (e) => {
    if (!e.isTrusted) return;
    if (picking && e.key === "Enter") {
      e.preventDefault(); e.stopImmediatePropagation();
      open = picking = false; post("e");
    }
  }, true);
  addEventListener("keydown", (e) => { if (e.isTrusted && e.key === "Enter" && e.target.type === "password") grab(); }, true);
  // Ctrl+K / Ctrl+E go to the address bar, unless the page has its own use for them.
  addEventListener("keydown", (e) => {
    if (e.isTrusted && e.ctrlKey && !e.shiftKey && !e.altKey && !e.defaultPrevented && /^[ke]$/i.test(e.key)) { e.preventDefault(); post("k"); }
  });
  const ready = () => { look(); ask(document.activeElement); };
  addEventListener("DOMContentLoaded", ready, { once: true });
  setInterval(look, 1500);

  // Rules plain CSS cannot say, such as "holds the text Sponsored" or "the parent of".
  const rules = $RULES;
  if (rules.length) {
    const text = (s) => { const m = /^\/(.+)\/([a-z]*)$/s.exec(s); return m ? new RegExp(m[1], m[2]) : { test: (v) => v.includes(s) }; };
    const pair = (s) => { const i = s.search(/[:=]/); return [s.slice(0, i).replace(/^"|"$/g, ""), text(s.slice(i + 1).trim().replace(/^"(.*)"$/s, "$1"))]; };
    const style = (at) => (els, a) => { const [k, v] = pair(a); return els.filter((e) => v.test(getComputedStyle(e, at).getPropertyValue(k))); };
    const steps = {
      "css-selector": (els, a, first) => first ? [...document.querySelectorAll(a)] : els.flatMap((e) =>
        /^\s*[+~]/.test(a) ? [...e.parentNode.querySelectorAll(`:scope > :nth-child(${[...e.parentNode.children].indexOf(e) + 1})${a}`)]
        : /^[\s>]/.test(a) ? [...e.querySelectorAll(":scope" + a)] : e.matches(a) ? [e] : []),
      "has-text": (els, a) => { const t = text(a); return els.filter((e) => t.test(e.textContent)); },
      "matches-attr": (els, a) => { const [k, v] = pair(a); return els.filter((e) => e.hasAttribute(k) && v.test(e.getAttribute(k))); },
      "matches-css": style(null), "matches-css-before": style("::before"), "matches-css-after": style("::after"),
      "matches-path": (els, a) => text(a).test(location.pathname + location.search) ? els : [],
      "min-text-length": (els, a) => els.filter((e) => e.textContent.length >= +a),
      "upward": (els, a) => els.map((e) => { if (!/^\d+$/.test(a)) return e.parentElement && e.parentElement.closest(a); for (let n = +a; n-- && e;) e = e.parentElement; return e; }).filter(Boolean),
      "xpath": (els, a, first) => (first ? [document] : els).flatMap((e) => { const r = document.evaluate(a, e, null, 7, null); return Array.from({ length: r.snapshotLength }, (_, i) => r.snapshotItem(i)).filter((n) => n.nodeType === 1); }),
    };
    const act = (e, { type, arg } = {}) => {
      if (type === "remove") e.remove();
      else if (type === "remove-attr") { if (e.hasAttribute(arg)) e.removeAttribute(arg); }
      else if (type === "remove-class") { if (e.classList.contains(arg)) e.classList.remove(arg); }
      else for (const d of (type === "style" ? arg : "display:none!important").split(";")) {
        const i = d.indexOf(":"), v = d.slice(i + 1).replace(/!\s*important/, "").trim(), k = d.slice(0, i).trim();
        if (i > 0 && e.style.getPropertyPriority(k) !== "important") e.style.setProperty(k, v, "important");
      }
    };
    let due = 0;
    const apply = () => {
      due = 0;
      for (const r of rules) try { r.selector.reduce((els, s, i) => steps[s.type](els, s.arg, !i), []).forEach((e) => act(e, r.action)); } catch (_) {}
    };
    const soon = () => { if (!due) due = setTimeout(apply, 250); };
    new MutationObserver(soon).observe(document, { childList: true, subtree: true });
    soon();
  }

  const css = $CSS, generic = $GENERIC;
  if (!css && !generic) return;
  const base = new CSSStyleSheet(), extra = new CSSStyleSheet();
  base.replaceSync(css);
  const attach = () => {
    const now = document.adoptedStyleSheets;
    if (!now.includes(base)) document.adoptedStyleSheets = [...now, base, extra];
  };
  attach();
  addEventListener("DOMContentLoaded", attach, { once: true });
  addEventListener("load", attach, { once: true });
  if (!generic) return;

  // Report class/id names once each; the browser answers with the hide rules that apply.
  const seenC = new Set(), seenI = new Set();
  let classes = [], ids = [], queue = [], timer = 0;
  const note = (el) => {
    if (el.id && !seenI.has(el.id) && !/\s/.test(el.id)) { seenI.add(el.id); ids.push(el.id); }
    if (el.classList) for (const c of el.classList) if (!seenC.has(c)) { seenC.add(c); classes.push(c); }
  };
  const flush = () => {
    timer = 0;
    const roots = queue; queue = [];
    for (const r of roots) {
      if (!r.isConnected) continue;
      note(r);
      for (const el of r.querySelectorAll("[id],[class]")) note(el);
    }
    if (classes.length || ids.length) {
      post("c\n" + classes.join(" ") + "\n" + ids.join(" "));
      classes = []; ids = [];
    }
    attach();
  };
  hear = (e) => {
    if (typeof e.data !== "string" || !e.data.startsWith("s\n")) return;
    for (const s of e.data.slice(2).split("\n")) {
      try { extra.insertRule(s + "{display:none!important}", extra.cssRules.length); } catch (_) {}
    }
  };
  new MutationObserver((list) => {
    for (const m of list) for (const n of m.addedNodes) if (n.nodeType === 1) queue.push(n);
    if (queue.length && !timer) timer = setTimeout(flush, 300);
  }).observe(document, { childList: true, subtree: true });
})();
