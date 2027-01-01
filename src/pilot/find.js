(q, limit, ...shut) => {
  const W = WHO;
  // Everything on the page, on screen or not, that answers to `q`:
  // controls by their name, and text. Ranked; elements come back as objects,
  // each with what it is at this moment.
  // `shut`: only in these, the parts of the page its scripts keep closed.
  const norm = (s) => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  const want = norm(q), words = want.split(' ').filter(Boolean);
  const control = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable]:not([contenteditable=false]),[onclick],[tabindex]:not([tabindex="-1"]),' +
    ['button', 'link', 'checkbox', 'radio', 'switch', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'option', 'combobox', 'textbox', 'searchbox', 'slider', 'spinbutton', 'treeitem', 'gridcell']
      .map((r) => `[role=${r}]`).join(',');
  const byId = (e, ids) => (ids || '').split(/\s+/).map((i) => { const n = i && e.getRootNode().getElementById && e.getRootNode().getElementById(i); return n ? n.textContent : ''; }).join(' ');
  const names = (e, only) => [
    byId(e, e.getAttribute('aria-labelledby')), e.getAttribute('aria-label'),
    [...(e.labels || [])].map((l) => l.textContent).join(' '),
    only || e.matches('input,select,textarea') ? '' : e.textContent,
    e.matches('input[type=button],input[type=submit],input[type=reset]') ? e.value : '',
    e.getAttribute('placeholder'), e.getAttribute('title'), e.getAttribute('alt'),
    ...[...e.querySelectorAll('img[alt],svg title')].slice(0, 3).map((i) => i.getAttribute('alt') || i.textContent),
    e.getAttribute('name'), e.id,
  ].map((s) => (s || '').replace(/\s+/g, ' ').trim()).filter(Boolean);
  // `#id`, `.class`, `[attr=x]`: a CSS selector is as good as a name.
  let css = null;
  if (/^[#.[]/.test(q.trim())) { try { document.querySelector(q); css = q; } catch (_) {} }
  const out = [];
  const shown = (e) => {
    const r = e.getClientRects();
    if (!r.length) return false;
    const c = getComputedStyle(e);
    return c.visibility !== 'hidden' && c.display !== 'none';
  };
  // The texts of the row it is in: `[those of no control, all]`.
  const rows = new Map();
  const row = (e) => {
    if (rows.has(e)) return rows.get(e);
    const w = W.who(e), r = w.twin ? null : e.closest('tr,li,[role=row],[role=listitem],article,fieldset');
    const texts = w.twin ? [...w.beside] : [];
    if (r && r !== e) {
      const t = document.createTreeWalker(r, NodeFilter.SHOW_TEXT);
      for (let size = 0; size < 600 && t.nextNode(); size += t.currentNode.data.trim().length) texts.push({ text: t.currentNode.data, by: t.currentNode.parentElement });
    }
    const read = (l) => norm(l.map((p) => p.text).join(' ')).slice(0, 600);
    const said = [read(texts.filter((p) => !p.by || !W.control(p.by))), read(texts)];
    rows.set(e, said);
    return said;
  };
  // As the view tells them apart: whole words.
  const has = (text, word) => text.split(/[^\p{L}\p{N}.-]+/u).includes(word);
  // `only`: by what it is called, not by all that is written in it.
  const rank = (e, only) => {
    if (css && e.matches(css)) return 0;
    const ns = names(e, only).map(norm);
    if (ns.some((n) => n === want)) return 0;
    if (ns.some((n) => n.startsWith(want))) return 1;
    if (ns.some((n) => n.includes(want))) return 2;
    if (ns.length && words.length > 1) {
      const own = ns.join(' '), left = words.filter((w) => !has(own, w));
      if (!left.length) return 3;
      const at = left.length < words.length ? row(e).findIndex((t) => left.every((w) => has(t, w))) : -1;
      if (at >= 0) return 3 + at;
    }
    return -1;
  };
  let n = 0;
  const visit = (root) => {
    for (const e of root.querySelectorAll('*')) {
      if (e.shadowRoot) visit(e.shadowRoot);
      if (e.tagName === 'IFRAME') { try { if (e.contentDocument) visit(e.contentDocument); } catch (_) {} }
      if (e.matches(control)) {
        const k = rank(e);
        if (k >= 0 && (shown(e) || e.matches('input[type=file],input[type=checkbox],input[type=radio]'))) out.push({ e, k, c: true, n: n++ });
      } else if (e.hasAttribute('aria-label') || e.hasAttribute('title') || css) {
        const k = rank(e, true);
        if (k >= 0 && k < 3 && shown(e)) out.push({ e, k, c: false, n: n++ });
      }
    }
    const doc = root.ownerDocument || root;
    const w = doc.createTreeWalker(root.body || root, NodeFilter.SHOW_TEXT);
    const blocks = new Set();
    for (let t; (t = w.nextNode());) {
      if (!t.data.trim()) continue;
      let p = t.parentElement;
      if (!p || p.closest('script,style,noscript,template')) continue;
      while (p.parentElement && getComputedStyle(p).display.startsWith('inline')) p = p.parentElement;
      if (blocks.has(p)) continue;
      blocks.add(p);
      const whole = norm(p.textContent);
      if (whole.includes(want) && !p.closest(control) && shown(p)) out.push({ e: p, k: whole === want ? 3 : 4, c: false, n: n++ });
    }
  };
  if (!want) return [0];
  shut.length ? shut.forEach(visit) : visit(document);
  out.sort((a, b) => a.k - b.k || (b.c - a.c) || a.n - b.n);
  const best = out.slice(0, 400);
  // Of a match inside another that is no better, the inner one. Text that
  // matches only by the control inside it is that control.
  const keep = best.filter((a) => !best.some((b) => a !== b && b.k <= a.k && (b.c === a.c || !a.c) && a.e !== b.e && a.e.contains(b.e)));
  const role = (e) => e.getAttribute('role') || ({ A: 'link', BUTTON: 'button', SELECT: 'select', TEXTAREA: 'textbox', SUMMARY: 'summary' })[e.tagName] ||
    (e.tagName === 'INPUT' ? (/^(text|search|email|url|tel|number|)$/.test(e.getAttribute('type') || '') ? 'textbox' : e.type) : 'clickable');
  const about = (o) => {
    const e = o.e;
    if (!o.c) return (e.getAttribute('aria-label') || e.innerText || e.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 240);
    let s = `${role(e)} "${(names(e)[0] || '').slice(0, 120)}"`;
    if (e.matches('input,textarea') && !/checkbox|radio|file|password/.test(e.type) && !/(current|new)-password/i.test(e.getAttribute('autocomplete') || '') && e.value) s += ` = "${e.value.slice(0, 80)}"`;
    if (e.matches('a[href]')) s += ` ${e.href.startsWith(location.origin) ? e.href.slice(location.origin.length) : e.href}`.slice(0, 160);
    const r = row(e)[1];
    return r && o.k > 0 || keep.length > 1 && r ? `${s} in "${r.slice(0, 80)}"` : s;
  };
  return [keep.length + out.length - best.length, ...keep.slice(0, limit).flatMap((o) => [o.k, o.c, about(o), o.e, JSON.stringify(W.kept(W.who(o.e)))])];
}
