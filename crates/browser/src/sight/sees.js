// Notes what comes and goes in a document while nobody looks at it: texts
// that were shown and are gone again, its title, sound, and what its scripts
// ask for (`asks.js`). Set up in every document, in a world the page cannot
// see. It changes nothing, and keeps quiet about what is still there: that is
// for whoever looks.
(function sees(w, secret) {
  // A tab that a page opens on its own site keeps its window from the empty
  // document it begins with: what matters is which document is looked at.
  const d = w.document;
  if (w.mecchaSees && w.mecchaSees.of === d) return;
  const flat = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  // [what, text, how often], until somebody waits for it.
  const notes = [];
  let more = 0, give = null, timer = 0;
  const flush = () => {
    timer = 0;
    if (!give || !(notes.length || more)) return;
    const g = give, all = JSON.stringify([notes.splice(0), more]);
    (give = null), (more = 0);
    g(all);
  };
  const note = (what, words) => {
    const text = words.toWellFormed();
    const same = notes.find((o) => o[0] === what && o[1] === text);
    if (same) same[2]++;
    else if (notes.length < 200) notes.push([what, text, 1]);
    else more++;
    if (give && !timer) timer = setTimeout(flush, 50);
  };
  w.mecchaSees = { of: d, next: () => new Promise((r) => { if (give) give(''); give = r; flush(); }) };

  // One place that changes all the time is said to do so, once, until it has
  // rested.
  const OFTEN = 3, REST = 2000;
  const times = new WeakMap();
  const runs = (at) => { const t = times.get(at); return !!t && t.n > OFTEN + 1 && performance.now() - t.at < REST; };
  const often = (at) => {
    const now = performance.now(), t = times.get(at), n = t && now - t.at < REST ? t.n + 1 : 1;
    times.set(at, { n, at: now });
    return n;
  };
  let name = null;
  const title = () => {
    const t = flat(d.title);
    if (t === name) return;
    const n = name === null ? 0 : often(sees);
    name = t;
    note(!n || n > OFTEN + 1 ? 'name' : n > OFTEN ? 'names' : 'title', t);
  };

  const shown = new WeakMap();
  const looked = new Set(), left = new Map();
  let look = 0;
  const NONE = /^(script|style|noscript|template|link|meta|title|head)$/i;
  // Without what its scripts and styles hold: a message that a script has the
  // words of would seem to stand there for good.
  const read = (n) => {
    if (!n.querySelector('script,style,noscript,template')) return n.textContent;
    const walk = d.createTreeWalker(n, 5, (o) => o.nodeType === 1 && NONE.test(o.localName) ? 2 : 1);
    let all = '';
    while (walk.nextNode()) if (walk.currentNode.nodeType === 3) all += walk.currentNode.data;
    return all;
  };
  const words = (n) => n.nodeType === 3 ? n.data : n.nodeType !== 1 || NONE.test(n.localName) ? '' : read(n) + (n.shadowRoot ? ' ' + read(n.shadowRoot) : '');
  const visible = (n) => { const e = n.nodeType === 1 ? n : n.parentElement; return !!e && n.isConnected && e.checkVisibility({ opacityProperty: true, visibilityProperty: true }); };
  const went = (text, where, hidden) => {
    // Drawn anew, it is still there.
    if (!hidden && where.isConnected && flat(words(where)).includes(text)) return;
    const n = often(where);
    if (n <= OFTEN + 1) note(n > OFTEN ? 'churns' : 'went', text);
  };
  const again = () => {
    look = 0;
    const gone = [...left];
    left.clear();
    for (const [n, where] of gone) {
      const text = shown.get(n);
      if (visible(n)) continue;
      shown.delete(n);
      if (text) went(text, where);
    }
    for (const n of looked) {
      if (visible(n)) { const t = flat(words(n)); if (t) shown.set(n, t.length > 10000 ? t.slice(0, 10000) + '\u2026' : t); }
      else if (shown.has(n)) { const t = shown.get(n); shown.delete(n); went(t, n.parentElement || d, true); }
    }
    looked.clear();
  };
  const later = () => { if (!look) look = setTimeout(again, 50); };
  const ALL = { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['class', 'style', 'hidden', 'open'] };
  // So many new ones at once are a page, and no message.
  const MANY = 300;
  const eye = new MutationObserver((all) => {
    title();
    for (const r of all) {
      const at = r.target;
      if (runs(at)) { often(at); continue; }
      if (r.type === 'childList') {
        for (const n of r.removedNodes) if (shown.has(n)) left.set(n, at);
        for (const n of r.addedNodes) if (looked.size < MANY) { looked.add(n); if (n.shadowRoot) eye.observe(n.shadowRoot, ALL); }
      } else if (r.type === 'characterData') {
        const was = shown.get(at);
        if (was) { shown.delete(at); went(was, at.parentElement || d); }
        if (looked.size < MANY) looked.add(at);
      } else if (at !== d.body && at !== d.documentElement && at.childElementCount < 20 && looked.size < MANY) looked.add(at);
    }
    if (looked.size || left.size) later();
  });
  const start = () => { title(); eye.observe(d, ALL); };
  if (d.readyState === 'loading') d.addEventListener('DOMContentLoaded', start, { once: true });
  else start();

  // Sound of what stands in the page. (Of what does not, Chrome tells.)
  const loud = new Map();
  const called = (m) => flat(m.title || m.getAttribute('aria-label')) || decodeURIComponent((m.currentSrc || '').split(/[?#]/)[0].split('/').pop() || '').slice(0, 200) || m.localName;
  const hear = (e) => {
    const m = e.target;
    if (!m || !/^(audio|video)$/i.test(m.localName || '')) return;
    if (m.currentSrc && (e.type === 'loadstart' || e.type === 'playing')) note('media', m.currentSrc);
    const on = m.isConnected && !m.paused && !m.ended && !m.muted && m.volume > 0 && m.readyState > 2 && (m.webkitAudioDecodedByteCount === undefined || m.webkitAudioDecodedByteCount > 0);
    if (on === loud.has(m)) return;
    if (on) { loud.set(m, called(m)); note('sound', loud.get(m)); }
    else { note('silent', loud.get(m)); loud.delete(m); }
  };
  for (const t of ['loadstart', 'playing', 'timeupdate', 'pause', 'ended', 'volumechange', 'emptied']) w.addEventListener(t, hear, { capture: true, passive: true });

  // What a script asked for, and what Chrome answers to that by now.
  const HOW = { denied: 'refused', granted: 'allowed', prompt: 'waits for an answer in the window' };
  w.addEventListener(secret, (e) => {
    let what, of, said;
    try { [what, of, said] = JSON.parse(e.detail); } catch (_) { return; }
    if (said !== undefined) return note('notice', flat(said));
    setTimeout(async () => {
      const all = await Promise.all((of || []).map((n) => w.navigator.permissions.query({ name: n }).then((s) => s.state, () => '')));
      const how = ['denied', 'prompt', 'granted'].find((s) => all.includes(s));
      note('asks', what + (how ? ': ' + HOW[how] : ''));
    }, 300);
  }, true);
})
