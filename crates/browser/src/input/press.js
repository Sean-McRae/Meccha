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
    // A field may say in it who gets what is written there.
    const most = FIELD.test(role(e)) ? 2000 : 200;
    const root = e.getRootNode();
    const by = attr(e, 'aria-labelledby').split(/\s+/).filter(Boolean).map((i) => { const n = root.getElementById && root.getElementById(i); return n ? n.textContent : ''; });
    let s = cut(by.join(' '), most) || cut(attr(e, 'aria-label'), most);
    if (s) return s;
    const t = tag(e);
    if (t === 'input' && BUTTONS.test(e.type)) return cut(e.value || e.alt || e.title || (e.type === 'submit' ? 'Submit' : ''), 200);
    if (t === 'input' || t === 'textarea' || t === 'select' || e.isContentEditable) {
      s = e.labels ? cut([...e.labels].map((l) => l.innerText).join(' '), most) : '';
      return s || cut(attr(e, 'placeholder') || attr(e, 'aria-placeholder') || attr(e, 'data-placeholder') || attr(e, 'title') || attr(e, 'name'), most);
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
  // A text as it stands there, with its lines. Of one longer than anybody is
  // shown (100,000 characters, of up to two units each) more than that, so that
  // it is known to go on, and a sign that tells it from others.
  const long = (s) => {
    s = String(s == null ? '' : s).replace(/\u00a0/g, ' ').trim();
    if (s.length <= 200002) return s;
    let h = 0;
    for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0;
    return s.slice(0, 200002) + '\u2026' + (h >>> 0).toString(16);
  };
  // One name, also with a comma in it.
  const whole = (s) => /[,;"\u201c\u201d()<>]/.test(s) ? '"' + cut(s.replace(/["\u201c\u201d<>]/g, ' '), 400) + '"' : s;
  const value = (e) => long(tag(e) === 'select' ? [...e.selectedOptions].map((o) => whole(cut(o.text, 400))).join('; ') : e.value === undefined ? e.innerText : e.value);

  // What stands in a field, or in the box around it, as pieces of its own.
  const TEXTS = 'input,textarea,[contenteditable=""],[contenteditable=true]';
  const writes = (e) => tag(e) !== 'input' || WRITTEN.test(e.type);
  const MAIL = /[^\s<>"'(),;:=/]+@[^\s<>"'(),;:=/?&]+/g;
  const PIECE = '[role=option],[role=listitem],[role=row],[role=gridcell],li,[class*=chip i],[class*=token i],[class*=pill i],[class*=multi-value i],[class*=multivalue i]';
  const NOTED = /^(email|title|href|value|aria-label|data-.*)$/;
  const mails = (e) => [...e.attributes].filter((a) => NOTED.test(a.name)).flatMap((a) => a.value.match(MAIL) || []);
  const own = (e) => [...e.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data).join(' ');
  // "×" or "x", a picture: it takes the piece away.
  const wordless = (b) => b.matches('button,[role=button]') && !/[\p{L}\p{N}]{2}/u.test(b.textContent);
  // The texts below it, without those of buttons, pictures and `not`.
  const texts = (e, not) => {
    const all = [];
    const go = (n) => {
      if (n.nodeType === 3) return all.push(n.data);
      if (n.nodeType !== 1 || n !== e && (not.includes(n) || n.matches('button,[role=button],[aria-hidden=true],style,script,svg'))) return;
      for (const c of n.childNodes) go(c);
    };
    go(e);
    return cut(all.join(' '), Infinity);
  };
  const said_by = (e) => {
    const s = texts(e, []), at = [...new Set([e, ...e.querySelectorAll('*')].flatMap(mails).concat(s.match(MAIL) || []).map((m) => m.toLowerCase()))].sort();
    const n = cut(s.replace(MAIL, ' ').replace(/[<>()]\s*[<>()]/g, ' '), 400) || (at.length ? '' : name(e));
    return at.length === 1 && !n ? at[0] : [n && whole(n), ...at.map((m) => '<' + m + '>')].filter(Boolean).join(' ');
  };
  const pieces = (f) => {
    let box = f, left = 1000;
    if (!f.isContentEditable) {
      for (let n = 0, up = over(f); up && n < 6 && !page(up) && !/^(form|dialog|main|section|article|fieldset)$/.test(tag(up)); n++, up = over(up)) {
        if ([...up.querySelectorAll(TEXTS)].some((e) => e !== f && writes(e) && shown(e))) break;
        box = up;
      }
      if (box === f) return [];
    }
    // The list of what could be chosen is not chosen.
    const lists = (attr(f, 'aria-controls') + ' ' + attr(f, 'aria-owns') + ' ' + attr(f, 'list')).split(/\s+/).filter(Boolean);
    const apart = (e) => lists.includes(e.id) || /^(absolute|fixed)$/.test(e.ownerDocument.defaultView.getComputedStyle(e).position);
    const find = (e) => {
      if (left-- < 0 || e !== box && (e === f || apart(e))) return [];
      const inner = [...(e.shadowRoot || e).children].flatMap(find);
      if (e === box || inner.length > 1 || e.contains(f)) return inner;
      const one = e.matches(PIECE) || mails(e).length || MAIL.test(own(e)) || cut(own(e), 1) && [...e.children].some(wordless);
      MAIL.lastIndex = 0;
      return one && (texts(e, []) || name(e)) ? [e] : inner;
    };
    return find(box);
  };
  // `also`: what is typed in those that are shown too.
  const given = (root, also) => {
    const out = [];
    for (const f of [...root.querySelectorAll(TEXTS)].filter((e) => writes(e) && !secret(e)).slice(0, 200)) {
      const seen = shown(f), got = seen ? pieces(f) : [];
      const typed = f.isContentEditable && got.length ? texts(f, got) : null;
      const all = got.map(said_by).concat(!seen || also ? [typed === null ? value(f) : typed] : []).filter(Boolean);
      if (all.length || typed !== null) out.push([name(f), all.join('; '), typed]);
    }
    return out;
  };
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
    const written = [...in_].flatMap((f) => all(f)).filter((e) => /^(textbox|searchbox|combobox)$/.test(role(e)));
    const near = written.slice(0, 40).map(said);
    const fields = written.filter((e) => !secret(e)).map((e) => [name(e), value(e)]).filter((f) => f[1]);
    return { near, fields, names: [...got].map((e) => [role(e), tag(e) === 'form' ? '' : name(e)]).filter((n) => n[1]).slice(0, 60), title: cut(document.title, 300), pieces: given(document, true) };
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
    if (!/^(textbox|searchbox|combobox)$/.test(role(e))) continue;
    if (secret(e)) continue;
    const v = value(e);
    if (v) out.fields.push([name(e), v]);
  }
  out.pieces = given(root, false);
  return out;
})
