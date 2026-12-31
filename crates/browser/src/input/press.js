// What a press on this element does, as far as the page says it. Runs in a
// world of its own: the page can neither see nor change it.
(function (how, x, y, words) {
  const cut = (s, n) => String(s == null ? '' : s).replace(/\s+/g, ' ').trim().slice(0, n);
  const attr = (e, a) => (e.getAttribute && e.getAttribute(a)) || '';
  const tag = (e) => (e.localName || '').toLowerCase();
  const over = (e) => e.assignedSlot || e.parentElement || (e.getRootNode && e.getRootNode().host) || null;
  const WRITTEN = /^(text|search|email|url|tel|password|number|date|time|month|week|datetime-local|)$/;
  const BUTTONS = /^(submit|button|image|reset)$/;
  const role = (e) => {
    const r = attr(e, 'role').trim().split(/\s+/)[0].toLowerCase(), t = tag(e);
    if (r && r !== 'presentation' && r !== 'none') return r;
    if (t === 'button' || t === 'summary') return 'button';
    if (t === 'a' || t === 'area') return e.hasAttribute('href') ? 'link' : '';
    if (t === 'select') return 'combobox';
    if (t === 'textarea') return 'textbox';
    if (t === 'option') return 'option';
    if (t === 'input') {
      const k = (e.type || 'text').toLowerCase();
      return BUTTONS.test(k) ? 'button' : k === 'search' ? 'searchbox' : k === 'checkbox' || k === 'radio' ? k : WRITTEN.test(k) ? 'textbox' : 'field';
    }
    return e.isContentEditable ? 'textbox' : '';
  };
  // What is filled in or set there: a press does nothing else.
  const FIELD = /^(textbox|searchbox|combobox|checkbox|radio|switch|slider|spinbutton|listbox|field)$/;
  const PRESSED = /^(button|link|menuitem|menuitemcheckbox|menuitemradio|tab|option|treeitem)$/;
  // The words in it; of a whole page or a long piece of one nothing.
  const text = (e) => { const t = e.textContent || ''; return t.length > 4000 ? '' : cut(e.innerText === undefined ? t : e.innerText, 200); };
  const name = (e) => {
    const root = e.getRootNode();
    const by = attr(e, 'aria-labelledby').split(/\s+/).filter(Boolean).map((i) => { const n = root.getElementById && root.getElementById(i); return n ? n.textContent : ''; });
    let s = cut(by.join(' '), 200) || cut(attr(e, 'aria-label'), 200);
    if (s) return s;
    const t = tag(e);
    if (t === 'input' && BUTTONS.test(e.type)) return cut(e.value || e.alt || e.title || (e.type === 'submit' ? 'Submit' : ''), 200);
    if (t === 'input' || t === 'textarea' || t === 'select' || e.isContentEditable) {
      s = e.labels ? cut([...e.labels].map((l) => l.innerText).join(' '), 200) : '';
      return s || cut(attr(e, 'placeholder') || attr(e, 'aria-placeholder') || attr(e, 'data-placeholder') || attr(e, 'title') || attr(e, 'name'), 200);
    }
    s = cut(attr(e, 'alt'), 200) || text(e);
    if (s) return s;
    for (const i of e.querySelectorAll('[alt],[aria-label],[title],title')) {
      s = cut(attr(i, 'alt') || attr(i, 'aria-label') || attr(i, 'title') || i.textContent, 200);
      if (s) return s;
    }
    return cut(attr(e, 'title'), 200);
  };
  const shown = (e) => e.getClientRects().length > 0;
  // Looks as if it can be pressed, whatever it is.
  const hand = (e) => { try { return e.ownerDocument.defaultView.getComputedStyle(e).cursor === 'pointer'; } catch (_) { return false; } };
  const page = (e) => e === e.ownerDocument.body || e === e.ownerDocument.documentElement;
  const PRESSABLE = 'button,summary,a[href],area[href],input,select,textarea,[role],[contenteditable=""],[contenteditable=true]';
  const all = (root) => [...root.querySelectorAll(PRESSABLE)].filter((e) => { const r = role(e); return (FIELD.test(r) || PRESSED.test(r)) && shown(e); });
  const said = (e) => [role(e), name(e)];
  const secret = (e) => e.type === 'password' || /(^|\s)(current|new)-password(\s|$)/i.test(attr(e, 'autocomplete'));
  const value = (e) => cut(tag(e) === 'select' ? (e.selectedOptions[0] || {}).text : e.value === undefined ? e.innerText : e.value, 300);
  // The button a form is sent with.
  const sends = (f) => f && [...f.elements, ...f.querySelectorAll('input[type=image]')].find((b) => /^(submit|image)$/.test(b.type) && !b.disabled);

  if (how === 'script') {
    // The controls a script names, by the words in it.
    const got = new Set();
    const add = (e) => {
      if (got.size >= 60) return;
      if (tag(e) === 'form') { in_.add(e); const b = sends(e); got.add(b || e); return; }
      const c = e.closest && e.closest('button,summary,a[href],input,[role=button],[role=link],[role=menuitem],label');
      got.add(c || e);
    };
    let forms = false;
    const in_ = new Set();
    for (const w of words) {
      if (w === '()form') { forms = true; continue; }
      for (const s of [w, '#' + w, '.' + w, '[name="' + w + '"]']) {
        let l = [];
        try { l = document.querySelectorAll(s); } catch (_) {}
        for (const e of [...l].slice(0, 60)) add(e);
      }
    }
    if (forms) for (const f of document.forms) add(f);
    // What is written in those forms tells a search from a message.
    const written = [...in_].flatMap((f) => all(f)).filter((e) => /^(textbox|searchbox|combobox)$/.test(role(e))).slice(0, 40);
    const near = written.map(said);
    const fields = written.filter((e) => !secret(e)).map((e) => [name(e), value(e)]).filter((f) => f[1]);
    return { near, fields, names: [...got].map((e) => [role(e), tag(e) === 'form' ? '' : name(e)]).filter((n) => n[1]).slice(0, 60), title: cut(document.title, 300) };
  }

  let el = this && this.nodeType === 3 ? this.parentElement : this;
  if (!el || el.nodeType !== 1) return { nothing: true, title: cut(document.title, 300) };
  const doc = el.ownerDocument;
  const out = { title: cut(doc.title || document.title, 300), names: [], near: [], after: [], fields: [] };
  const box = el.closest('dialog,[role=dialog],[role=alertdialog]');
  if (box) out.says = cut(box.innerText, 400);
  const root = el.getRootNode().querySelectorAll ? el.getRootNode() : doc;
  let on = null;

  if (how === 'keys') {
    if (page(el)) return { nothing: true, title: out.title };
    on = el;
    const at = attr(el, 'aria-activedescendant');
    const chosen = at && root.getElementById && root.getElementById(at);
    out.role = role(el);
    if (chosen) { out.role = role(chosen) || 'option'; out.names.push(said(chosen)); }
    else if (FIELD.test(out.role)) { out.field = name(el); out.long = tag(el) === 'textarea' || el.isContentEditable; }
    else if (PRESSED.test(out.role) || hand(el)) out.names.push(said(el));
    else out.nothing = true;
  } else {
    const chain = [];
    const stack = how === 'drop' && doc.elementsFromPoint ? root.elementsFromPoint(x, y) : [];
    for (let e = el; e && chain.length < 40; e = over(e)) chain.push(e);
    for (const e of stack) if (!chain.includes(e)) chain.push(e);
    const label = chain.find((e) => tag(e) === 'label' && e.control);
    for (const e of chain) {
      const r = role(e);
      if (!on && FIELD.test(r)) { on = e; out.role = r; out.field = name(e); break; }
      if (!PRESSED.test(r)) continue;
      if (!on) { on = e; out.role = r; }
      const n = said(e);
      if (n[1] && !out.names.some((o) => o[1] === n[1]) && out.names.length < 6) out.names.push(n);
    }
    if (!on && label) { on = label.control; out.role = role(on); if (FIELD.test(out.role)) out.field = name(on); else out.names.push(said(on)); }
    if (how === 'drop') {
      out.zones = chain.filter((e) => !page(e)).map((e) => cut(attr(e, 'aria-label') || text(e) || attr(e, 'title'), 61)).filter((s, i, l) => s && s.length <= 60 && l.indexOf(s) === i).slice(0, 8);
    }
    if (!on) {
      let e = el;
      if (page(e)) return { nothing: true, title: out.title, zones: out.zones };
      if (hand(e)) while (over(e) && hand(over(e)) && !page(over(e))) e = over(e);
      const n = /^(canvas|iframe|frame|embed|object)$/.test(tag(el)) ? '' : name(e);
      if (n) out.names.push(['', n]);
      else out.unknown = hand(e) || !cut(e.textContent, 1);
      on = e;
    }
  }
  if (out.nothing) return out;
  out.native = tag(on) === 'select';

  const list = all(root), here = (e) => e === on || on.contains(e);
  const before = list.filter((e) => !here(e) && on.compareDocumentPosition(e) & 2 && !e.contains(on));
  const later = list.filter((e) => !here(e) && on.compareDocumentPosition(e) & 4);
  out.near = before.slice(-12).reverse().map(said);
  if (how === 'keys' && out.field !== undefined) out.near.unshift(said(on));
  const first = sends(on.form || on.closest('form'));
  out.after = [...(first ? [first] : []), ...later.filter((e) => e !== first)].filter((e) => PRESSED.test(role(e))).slice(0, 12).map(said);
  // What tells it from others like it.
  if (how === 'point' || how === 'drop') {
    const W = WHO, w = W.who(on);
    out.beside = w.beside.map((p) => p.text).slice(0, 40);
    out.row = W.row(w);
    out.among = w.twin;
  }
  for (const e of list) {
    if (out.fields.length >= 40) break;
    if (!/^(textbox|searchbox|combobox)$/.test(role(e))) continue;
    if (secret(e)) continue;
    const v = value(e);
    if (v) out.fields.push([name(e), v]);
  }
  return out;
})
