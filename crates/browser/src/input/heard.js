// Hears a press or a key before the page does, and stops it where another
// thing lies there than the one that was judged. Set up in every document
// before its own scripts, in a world the page cannot see.
(function hears(w, first) {
  if (w.mecchaHears) { w.mecchaHears.listen(); return w.mecchaHears; }
  const W = WHO;
  const never = () => false;
  // What changes several times within a moment.
  const changed = new WeakMap(), QUICK = 350;
  const ticks = (e) => { const t = e && changed.get(e); return !!t && t.length > 2 && t[2] - t[0] < QUICK && performance.now() - t[2] < QUICK; };
  const eye = new MutationObserver((all) => {
    const now = performance.now();
    for (const e of new Set(all.map((r) => r.target.nodeType === 1 ? r.target : r.target.parentElement))) {
      if (e) changed.set(e, [...(changed.get(e) || []), now].slice(-3));
    }
  });
  let on = null, shut = 0;
  const stop = (e) => { e.preventDefault(); e.stopImmediatePropagation(); };
  const holds = (e, x, y) => { const r = e.getBoundingClientRect(); return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom; };
  const labels = (a, b) => [...(a.labels || [])].some((l) => W.inside(b, l)) || a.localName === 'label' && !!a.control && W.inside(b, a.control);
  const same = (m, n) => n.nodeType === 1 && !W.page(n) && n.localName === m.el.localName && !W.differs(m.was, W.who(n), never);

  // The thing meant, as it is at the point now; null where another lies there.
  const there = (m, path, at, x, y) => {
    const el = m.el;
    if (el.isConnected && (path.includes(el) || labels(el, at) || W.inside(el, at) && holds(el, x, y))) return W.differs(m.was, W.who(el), ticks) ? null : el;
    // Drawn anew: the same again, beside the same.
    return path.find((n) => same(m, n)) || null;
  };
  // Nothing was named at the point: a drawing is not a button that has come
  // over it since; bare ground says nothing.
  const free = (m, at) => { const c = W.control(at); return c && m.drawn && !W.inside(m.drawn, c) ? null : c || at; };

  const press = (e, m, path, at) => {
    if (m.stopped) return stop(e);
    m.got++;
    const down = /down$|start$/.test(e.type);
    if (!m.hit) {
      if (!down) return;
      const n = m.el ? there(m, path, at, e.clientX || 0, e.clientY || 0) : m.moved ? null : free(m, at);
      if (!n) {
        const now = W.control(at) || at;
        m.stopped = W.page(now) ? 'nothing' : W.say(W.who(now), m.was);
        return stop(e);
      }
      (m.hit = n), (m.top = at), (m.button = e.button || 0), (m.from = [e.clientX, e.clientY]), (m.is = W.page(n) ? null : W.who(n));
      return;
    }
    // Where it is let go is another matter after a drag; let go where it was
    // pressed, it is a click.
    if (m.any && !(Math.hypot(e.clientX - m.from[0], e.clientY - m.from[1]) < 4)) return;
    if (e.type === 'mouseup') (m.up = true), (m.at = [e.clientX, e.clientY]);
    // The page has begun with it: a stop leaves no button held down.
    const keep = () => {
      stop(e);
      m.anew = true;
      if (e.type === 'mouseup') for (const [E, t] of [[w.PointerEvent, 'pointerup'], [w.MouseEvent, 'mouseup']]) w.document.dispatchEvent(new E(t, { bubbles: true, view: w }));
    };
    // The same button, by now of another row.
    if (m.is && m.is.twin && m.hit.isConnected && m.is.beside.length && W.lost(m.is.beside, W.who(m.hit).beside, never).length === m.is.beside.length) return keep();
    const c = W.control(at), kin = (n) => W.inside(n, m.hit) || W.inside(m.hit, n) || labels(m.hit, n) || labels(n, m.hit);
    if (c && m.is && !kin(c)) {
      const now = W.who(c);
      if (W.differs(m.is, now, never)) {
        // Another one has come under the pointer: it gets nothing.
        return now.kind === m.is.kind ? keep() : stop(e);
      }
      if (down) (m.hit = c), (m.top = at);
      else m.anew = true;
    }
    if (e.type === 'click' && (at === m.top || path.some((n) => n.nodeType === 1 && kin(n)) || c)) m.whole = true;
  };

  // The page passes the keyboard on from a box that is full, or opens an
  // editor for the letter it has just got.
  const written = () => new Set([...w.document.querySelectorAll('input,textarea,[contenteditable=""],[contenteditable=true]')].filter((f) => f.getClientRects().length));
  const opened = (m, at) => m.keys > 0 && !!m.given && W.inside(at, m.given) && !m.fields.has(at) && !m.fields.has(m.given);
  const passed = (m, at) => m.keys > 0 && m.el.isConnected && at !== m.el && at.localName === 'input' && m.el.localName === 'input' && !at.value
    && (m.el.maxLength > 0 && m.el.value.length >= m.el.maxLength || m.el.value.length === 1);
  const key = (e, m, path, at) => {
    if (m.loose && m.el.isConnected) return;
    m.loose = false;
    if (m.stopped) return stop(e);
    // What gets the keyboard while this is handled got it for this.
    const turn = () => { m.given = null; m.turn = e; setTimeout(() => { if (m.turn === e) m.turn = null; }, 0); };
    const differs = () => W.differs(m.was, W.who(m.el), ticks, m.keys > 0);
    // Also between a key and its letter the page may make it another row's.
    if (e.type !== 'keydown' && at === m.last && !differs()) { if (e.type === 'beforeinput') m.wrote++; return turn(); }
    const mine = m.el.isConnected && (path.includes(m.el) || W.inside(m.el, at));
    const other = !mine && !m.el.isConnected && path.find((n) => same(m, n));
    if (other) m.el = other;
    else if (!mine && (passed(m, at) || opened(m, at))) (m.el = at), (m.was = W.who(at));
    else if (!mine || differs()) {
      m.stopped = mine ? W.say(W.who(m.el), m.was) : W.page(at) ? 'nothing' : W.say(W.who(at), m.was);
      // Of a letter that is stopped on its way nothing was written.
      if (e.type !== 'keydown' && m.keys) m.keys--;
      return stop(e);
    }
    m.last = at;
    turn();
    if (e.type === 'keydown') m.keys++;
    if (e.type === 'beforeinput') m.wrote++;
  };

  const PRESS = ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'], KEYS = ['keydown', 'keypress', 'beforeinput'];
  const hear = (e) => {
    const m = on;
    if (!m) return;
    if (e.type === 'focusin') { if (m.turn) m.given = e.composedPath()[0]; return; }
    if (!e.isTrusted) return;
    const path = e.composedPath(), at = path[0] && path[0].nodeType === 1 ? path[0] : w.document.documentElement;
    if (!KEYS.includes(e.type)) press(e, m, path, at);
    else if (m.typed) key(e, m, path, at);
  };
  // Heard only while something is pressed: a page that waits for these
  // scrolls less smoothly.
  const TOUCH = ['touchstart', 'touchend'];
  const listen = () => { for (const t of [...PRESS, ...KEYS, 'focusin']) w.addEventListener(t, hear, { capture: true, passive: false }); };
  const end = (m) => {
    if (on !== m) return;
    on = null;
    eye.disconnect();
    clearTimeout(shut);
    for (const t of TOUCH) w.removeEventListener(t, hear, true);
  };
  const begin = (m) => {
    if (on) end(on);
    on = m;
    listen();
    for (const t of TOUCH) w.addEventListener(t, hear, { capture: true, passive: false });
    if (w.document.body) eye.observe(w.document.body, { subtree: true, childList: true, characterData: true });
    shut = setTimeout(() => end(m), 600000);
    m.end = () => { const said = m.say(); end(m); return said; };
    return m;
  };
  const focused = () => { let e = w.document.activeElement; while (e && e.shadowRoot && e.shadowRoot.activeElement) e = e.shadowRoot.activeElement; return e; };

  // The one thing on the page that is what `was` was, beside the same texts.
  // One that only its number tells from the next is not found again by that.
  const anew = (was, tag) => {
    if (was.twin && was.beside.every((p) => /^#\d+$/.test(p.text))) return null;
    const all = [...w.document.querySelectorAll(tag)].filter((n) => W.kind(n) === was.kind && !W.page(n) && !W.differs(was, W.who(n), never));
    return all.length === 1 ? all[0] : null;
  };

  // `given`: null where the page has thrown away what `was` was.
  const mark = (given, was, typed, any) => {
    // Drawn anew since it was judged.
    const found = was && !(given && given.isConnected) && anew(was, given ? given.localName : was.kind.split('|')[0]), el = found || given;
    const now = el && W.who(el);
    const m = { el, was: now, typed: !!typed, any: !!any, got: 0, keys: 0, wrote: 0, stopped: '', hit: null, turn: null, given: null, fields: typed ? written() : null, redrawn: !!found };
    if (was && !now) (m.was = was), (m.moved = 'gone');
    else if (was && W.differs(was, now, ticks)) (m.was = was), (m.moved = W.say(now, was));
    const follow = () => {
      const n = !m.moved && m.el && !m.el.isConnected && anew(m.was, m.el.localName);
      if (n) (m.el = n), (m.redrawn = true);
    };
    // The element it is by now, where that is another than was last said.
    let known = given;
    m.next = () => { follow(); return !m.moved && m.el && m.el !== known && m.el.isConnected ? (known = m.el) : null; };
    // What is meant as it is on the page now, drawn anew or not.
    m.here = () => { follow(); return !m.moved && m.el && m.el.isConnected ? m.el : null; };
    // Whether the page has drawn it anew since it was judged.
    m.drew = () => { follow(); return m.redrawn; };
    // Whether a press at this point of its document still lands on it, or its
    // corner has not moved; `anew`: it does, and the page draws itself anew.
    m.stays = (x, y, bx, by) => {
      const el = m.here();
      if (!el) return 'left';
      const r = el.getBoundingClientRect();
      return holds(el, x, y) || Math.hypot(r.x - bx, r.y - by) < 2 ? (m.redrawn ? 'anew' : 'there') : 'moved';
    };
    // Right before: what stands there now, where that is another; else nothing.
    m.again = () => {
      if (m.moved) return [m.moved, W.say(m.was)];
      if (!m.el) return null;
      if (!m.typed) follow();
      if (!m.el.isConnected) return ['gone', W.say(m.was)];
      const now = W.who(m.el);
      if (W.differs(m.was, now, ticks)) return [W.say(now, m.was), W.say(m.was, now)];
      m.was = now;
      return null;
    };
    m.say = () => {
      const native = m.hit && m.hit.matches && m.hit.matches('button,a,input,summary');
      const slid = native && m.at && (!m.hit.isConnected || !holds(m.hit, m.at[0], m.at[1]));
      const row = m.is ? W.row(m.is) : '';
      return { got: m.got, keys: m.keys, wrote: m.wrote, stopped: m.stopped, late: !first, was: m.was ? W.say(m.was) : '', anew: !!m.up && !m.whole && !m.button && !!(m.anew || slid), name: m.is && W.control(m.hit) ? m.is.name : '', row, deaf: !!m.deaf };
    };
    // A whole text in one turn of the page, so that nothing of its own comes
    // between. What the field holds then, `[now, was]` where it is another by
    // now, or a number: 0, the text is for several boxes; 1, it takes none so.
    m.put = (text) => {
      follow();
      const el = m.el, other = () => !el.isConnected ? ['gone', W.say(m.was)] : W.differs(m.was, W.who(el), ticks) ? [W.say(W.who(el), m.was), W.say(m.was, W.who(el))] : null;
      if (m.moved) return [m.moved, W.say(m.was)];
      if (el.maxLength > 0 && text.length > el.maxLength) return 0;
      let not = other();
      if (not) return not;
      el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      el.focus({ preventScroll: true });
      // The page has heard that, and may have moved for it.
      if ((not = other())) return not;
      if (focused() !== el || el.readOnly || el.disabled) return 1;
      el.select();
      if (!w.document.execCommand('insertText', false, text)) return 1;
      const has = el.value;
      el.dispatchEvent(new w.Event('change', { bubbles: true }));
      return { has };
    };
    // Whether what is meant has the keyboard; if not, what has.
    m.focus = () => {
      const f = focused();
      if (f && !W.page(f) && (W.inside(f, m.el) || W.inside(m.el, f))) return null;
      const bare = !f || W.page(f);
      // Led there by a press on it, or edited in its place.
      if (m.got > 0 && bare) {
        // What was drawn anew after the press no longer has the keyboard.
        if (!m.el.isConnected) return ['gone', W.say(m.was)];
        m.loose = true;
        return null;
      }
      if (!bare && (m.got > 0 || !m.el.isConnected && !W.lost(m.was.beside, W.who(f).beside, ticks).length)) { (m.el = f), (m.was = W.who(f)); return null; }
      return [!m.el.isConnected ? 'gone' : bare ? 'nothing' : W.say(W.who(f), m.was), W.say(m.was)];
    };
    return begin(m);
  };

  // What was looked at last stays known, also where the page throws it away.
  let held = null;
  w.mecchaHears = {
    listen, mark,
    held: () => held && held[0],
    // Whatever lies at the point; in a frame of the same site, in there.
    at: (x, y, any) => {
      const el = w.document.elementFromPoint(x, y);
      let deep = el;
      while (deep && deep.shadowRoot && deep.shadowRoot.elementFromPoint(x, y) && deep.shadowRoot.elementFromPoint(x, y) !== deep) deep = deep.shadowRoot.elementFromPoint(x, y);
      let inner = null;
      try { inner = deep && deep.contentDocument && deep.contentWindow; } catch (_) {}
      if (inner) {
        const r = deep.getBoundingClientRect();
        return hears(inner, false).at(x - r.left - deep.clientLeft, y - r.top - deep.clientTop, any);
      }
      const c = deep && W.control(deep);
      const m = mark(c, null, false, any);
      const drawn = !c && deep && /^(canvas|video|img|iframe|frame|embed|object|svg)$/i.test(deep.localName);
      if (drawn) m.drawn = deep;
      m.deaf = !!deep && /^(iframe|frame|embed|object)$/i.test(deep.localName);
      return m;
    },
    active: () => { const f = focused(); return f && !W.page(f) ? mark(f, null, true) : null; },
    // Whether it is what a view of the page showed, and what it is. `follow`:
    // where it is gone, the one thing that is the same.
    fits: (el, want, follow) => {
      held = [el];
      if (want && want.is) {
        const now = el.isConnected ? el : follow && anew(want.is, el.localName), is = now && W.who(now);
        return is ? [!W.differs(want.is, is, ticks), W.kept(is)] : [false, null];
      }
      if (!el.isConnected) {
        if (!follow || !want) return [false, null];
        const kind = W.kind(el), own = W.cut(el.textContent, 4000);
        const all = [...w.document.querySelectorAll(el.localName)].filter((n) => W.kind(n) === kind && !W.page(n) && (W.field(n) || W.cut(n.textContent, 4000) === own) && w.mecchaHears.fits(n, want)[0]);
        const is = all.length === 1 && W.who(all[0]);
        return is && !(is.twin && (!want.lines.length || is.beside.every((p) => /^#\d+$/.test(p.text)))) ? [true, W.kept(is)] : [false, null];
      }
      const is = W.who(el);
      if (!want) return [true, W.kept(is)];
      const words = (s) => String(s).toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
      const inner = [...el.querySelectorAll('[alt],[aria-label],[title],title')].slice(0, 20).map((n) => [W.attr(n, 'alt'), W.attr(n, 'aria-label'), W.attr(n, 'title'), n.localName === 'title' ? n.textContent : ''].join(' '));
      // One with a label of its own is known by what comes before it, too.
      const like = is.twin && [...w.document.querySelectorAll(el.localName)].some((n) => n !== el && W.kind(n) === is.kind && W.cut(n.textContent, 200) === W.cut(el.textContent, 200));
      const all = new Set(words([is.kind, is.name, ...is.own.map((p) => p.text), ...is.beside.map((p) => p.text), ...(like ? [] : W.back(el).map((p) => p.text)), ...inner].join(' ')));
      const known = (s) => { const l = words(s); if (/(\u2026|\.\.\.)$/.test(s)) l.pop(); return l.every((t) => all.has(t)); };
      return [known(want.name) && want.lines.every(known), W.kept(is)];
    },
    // The same where even the element is gone: of `tag`, with these attributes.
    lost: (tag, attrs, want) => {
      const all = want.is ? [anew(want.is, tag)].filter(Boolean)
        : [...w.document.querySelectorAll(tag)].filter((n) => !W.page(n) && W.CALLED.every((a) => W.attr(n, a) === (attrs[a] || '')) && w.mecchaHears.fits(n, want)[0]);
      const is = all.length === 1 && W.who(all[0]);
      held = is ? all : null;
      return is && !(is.twin && !want.is && (!want.lines.length || is.beside.every((p) => /^#\d+$/.test(p.text)))) ? [true, W.kept(is)] : [false, null];
    },
  };
  listen();
  return w.mecchaHears;
})
