// What a thing on the page is: its kind, the words on it, and what it stands
// with (its row, its card, its group), so that one of many "Accept" is told
// from the next.
(() => {
  const LONG = 600, MANY = 600;
  const cut = (s, n) => String(s == null ? '' : s).replace(/\s+/g, ' ').trim().slice(0, n);
  const attr = (e, a) => (e.getAttribute && e.getAttribute(a)) || '';
  const over = (e) => e.assignedSlot || e.parentElement || (e.getRootNode && e.getRootNode().host) || null;
  const page = (e) => e === e.ownerDocument.body || e === e.ownerDocument.documentElement;
  const inside = (n, a) => { for (let x = n; x; x = over(x)) if (x === a) return true; return false; };
  const SKIP = /^(script|style|noscript|template|head)$/;
  const GROUP = 'tr,li,article,fieldset,dialog,[role=row],[role=listitem],[role=article],[role=dialog],[role=group]';
  const CONTROL = 'button,summary,a[href],area[href],input,select,textarea,label,option,[onclick],[contenteditable=""],[contenteditable=true],'
    + ['button', 'link', 'tab', 'option', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'treeitem', 'checkbox', 'radio', 'switch', 'textbox', 'searchbox', 'combobox', 'slider', 'spinbutton'].map((r) => '[role=' + r + ']').join();
  const written = (e) => /^(input|textarea|select)$/.test(e.localName) || !!e.isContentEditable;
  const button = (e) => e.localName === 'input' && /^(submit|button|image|reset)$/.test(e.type);
  const field = (e) => written(e) && !button(e);
  const hand = (e) => { try { return e.ownerDocument.defaultView.getComputedStyle(e).cursor === 'pointer'; } catch (_) { return false; } };

  // The control a place belongs to, whatever it is made of.
  const control = (at) => {
    for (let e = at; e && !page(e); e = over(e)) if (e.matches && e.matches(CONTROL)) return e;
    if (!at || at.nodeType !== 1 || page(at) || !hand(at)) return null;
    let e = at;
    while (over(e) && !page(over(e)) && hand(over(e))) e = over(e);
    return e;
  };
  const labels = (e) => written(e) && e.labels ? cut([...e.labels].map((l) => l.textContent).join(' '), 200) : '';
  const CALLED = ['role', 'aria-label', 'title', 'alt', 'placeholder', 'name'];
  const kind = (e) => [e.localName, e.localName === 'input' ? e.type : '', ...CALLED.map((a) => attr(e, a)), button(e) ? e.value : '', labels(e)].map((s) => cut(s, 200)).join('|');

  // The texts in `a` up to a length, in their order, without those of `e`,
  // and whether another like `e` is among them.
  const read = (a, e, like) => {
    const r = { texts: [], since: [], twin: false, nth: 1, full: false, lead: null };
    let size = 0, seen = 0, past = !e, after = false;
    const visit = (n) => {
      if (r.full || after) return;
      if (n === e) { past = true; r.lead ??= r.texts.length > 0; return; }
      if (n.nodeType === 3) {
        const text = cut(n.data, 120);
        if (!text) return;
        const piece = { text, by: n.parentElement, before: !past };
        r.texts.push(piece);
        r.since.push(piece);
        if ((size += text.length) > LONG) r.full = true;
        return;
      }
      if (n.nodeType !== 1 && n.nodeType !== 11) return;
      if (n.nodeType === 1) {
        if (SKIP.test(n.localName)) return;
        if (++seen > MANY) { r.full = true; return; }
        if (n !== a && like && like(n)) {
          r.twin = true;
          r.lead ??= r.texts.length > 0;
          if (past) after = true; else { r.nth++; r.since = []; }
          return;
        }
        if (n.shadowRoot) visit(n.shadowRoot);
      }
      for (let c = n.firstChild; c; c = c.nextSibling) visit(c);
    };
    visit(a);
    return r;
  };
  // The last texts before `e`, wherever they are.
  const back = (e) => {
    const out = [];
    for (let n = e, i = 0; n && out.length < 4 && i < 200; i++) {
      const p = n.previousSibling;
      if (!p) { n = n.parentNode || n.host; continue; }
      n = p;
      if (p.nodeType === 1 && SKIP.test(p.localName)) continue;
      const text = cut(String(p.textContent || '').slice(-400), 400);
      if (text) out.push({ text, by: p.parentElement, before: true });
    }
    return out;
  };

  const who = (e) => {
    const k = kind(e), own = field(e) ? [] : read(e).texts;
    const words = own.map((p) => p.text).join(' ');
    const ups = new Set();
    for (let a = over(e); a; a = over(a)) ups.add(a);
    // Of fields any other of its make: each has its own label.
    const like = (n) => n.localName === e.localName && !ups.has(n) && (field(e)
      ? field(n) && n.type === e.type && n.type !== 'hidden'
      : kind(n) === k && cut(n.textContent, 4000) === cut(e.textContent, 4000));
    let beside = [], twin = null, full = false, flat = null;
    for (const a of ups) {
      const r = read(a, e, like);
      if (r.twin) { twin = r; break; }
      if (r.full) { full = true; break; }
      beside = r.texts;
      if (page(a)) break;
    }
    if (twin) {
      const g = [...ups].find((a) => a.matches && a.matches(GROUP));
      const more = g ? read(g, e) : null;
      if (more && !more.full) for (const p of more.texts) if (!beside.some((b) => b.text === p.text)) beside.push(p);
      // No box of its own: the texts between two of them, before it or after.
      if (!beside.length) (beside = twin.since), (flat = twin.lead);
    }
    if (!beside.length && full) beside = back(e);
    beside = beside.slice(0, 80);
    for (const a of ups) { const text = page(a) ? '' : cut(attr(a, 'aria-label'), 120); if (text) beside.push({ text, by: null, before: true }); }
    if (twin && !beside.length) beside = [{ text: '#' + twin.nth, by: null, before: true }];
    const name = cut(words, 80) || cut(attr(e, 'aria-label') || labels(e) || attr(e, 'alt') || attr(e, 'title') || (button(e) ? e.value : '') || attr(e, 'placeholder') || attr(e, 'name'), 80);
    return { kind: k, name, own, beside, twin: !!twin, flat };
  };

  // Which texts of `was` are not in `now`. One that changes all the time, a
  // clock or a counter, says nothing.
  const lost = (was, now, ticks) => was.filter((p, i) => !now.some((q) => q.text === p.text) && !ticks(p.by) && !(now[i] && ticks(now[i].by)));
  // `later`: it is being written in, and what follows a field may count along.
  const differs = (was, now, ticks, later) => was.kind !== now.kind
    || lost(was.own, now.own, ticks).length > 0 || lost(now.own, was.own, ticks).length > 0
    || lost(later ? was.beside.filter((p) => p.before) : was.beside, now.beside, ticks).length > 0;

  const near = (pieces) => cut(pieces.filter((p) => !/^#\d+$/.test(p.text)).map((p) => p.text).join(' '), 60);
  // What tells it from the others like it.
  const row = (w) => { const all = w.beside.filter((p) => p.text !== w.name), l = all.filter((p) => w.flat === null || w.flat === undefined || p.before === w.flat); return w.twin ? near(l.length ? l : all) : ''; };
  // As it is called in an answer; beside what, where `other` differs in that.
  const say = (w, other) => {
    const only = other ? w.beside.filter((p) => !other.beside.some((q) => q.text === p.text)) : [];
    const by = only.length && !w.twin ? near(only) : row(w);
    return (w.name ? '"' + w.name + '"' : (/^(input|textarea|select)\|/.test(w.kind) ? 'a field' : 'a ' + w.kind.split('|')[0]) + ' without a name') + (by ? ' (' + by + ')' : '');
  };
  // In short, to be kept outside the page.
  const texts = (l) => l.map((p) => ({ text: p.text, before: p.before }));
  const kept = (w) => ({ kind: w.kind, name: w.name, own: texts(w.own), beside: texts(w.beside), twin: w.twin, flat: w.flat });
  return { CALLED, kind, cut, attr, over, page, inside, control, field, back, who, lost, differs, row, say, kept };
})()
