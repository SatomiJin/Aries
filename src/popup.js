(() => {
  // An extension's popup opens here as a tab of its own, so "the active tab" would be the popup.
  // What it means is the page the user came from.
  const mark = Symbol.for("aries");
  if (!window.chrome || !chrome.tabs || window[mark]) return;
  Object.defineProperty(window, mark, { value: true });
  const query = chrome.tabs.query.bind(chrome.tabs), me = new Promise((r) => chrome.tabs.getCurrent(r));
  const find = async (q) => {
    if (!q || !q.active) return query(q);
    const { active, currentWindow, lastFocusedWindow, windowId, ...rest } = q, own = await me;
    const all = (await query(rest)).filter((t) => (!own || t.id !== own.id) && !/^(chrome-extension|https:\/\/aries\.internal)/.test(t.url || ""));
    return all.sort((a, b) => (b.lastAccessed || 0) - (a.lastAccessed || 0)).slice(0, 1);
  };
  chrome.tabs.query = (q, done) => { const p = find(q); if (!done) return p; p.then(done); };
})();
