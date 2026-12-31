async function (o) {
  // Brings an element into view and waits until a click on it would land:
  // it is attached, holds still, is enabled, and is what the point hits.
  // `o.here` gives the element that is in its place where the page has drawn
  // it anew, so that all of this is one step in the page.
  let el = this, anew = false;
  const doc = el.ownerDocument, win = doc.defaultView || window;
  const here = () => {
    if (el.isConnected) return true;
    const n = o.here && o.here();
    if (!n) return false;
    anew = true;
    el = n;
    return true;
  };
  const until = performance.now() + o.timeout;
  const frame = () => new Promise((r) => {
    let ran = false;
    const go = () => { if (!ran) { ran = true; r(); } };
    win.requestAnimationFrame(go);
    setTimeout(go, 50);
  });
  const text = (e, n) => ((e.getAttribute && (e.getAttribute('aria-label') || e.getAttribute('title'))) || e.innerText || e.textContent || '')
    .replace(/\s+/g, ' ').trim().slice(0, n);
  // Through slots and shadow roots, up to the document.
  const up = (n) => n.assignedSlot || n.parentElement || (n.getRootNode && n.getRootNode().host) || null;
  const inside = (n, a) => { for (let x = n; x; x = up(x)) if (x === a) return true; return false; };
  const hit = (doc, x, y) => {
    let top = doc.elementFromPoint(x, y);
    while (top && top.shadowRoot) {
      const in_ = top.shadowRoot.elementFromPoint(x, y);
      if (!in_ || in_ === top) break;
      top = in_;
    }
    return top;
  };
  const twin = (top) => {
    if ([...(el.labels || [])].some((l) => inside(top, l))) return true;
    const l = el.tagName === 'LABEL' ? el : null;
    return !!(l && l.control && inside(top, l.control));
  };
  const about = (top) => {
    // The outermost box the cover belongs to that does not hold the target.
    let box = top;
    for (let x = top; x && x !== doc.body && x !== doc.documentElement; x = up(x)) {
      if (inside(el, x)) break;
      box = x;
    }
    const named = box.getAttribute && (box.getAttribute('role') || '');
    const kind = named || box.tagName.toLowerCase();
    const all = [box, ...box.querySelectorAll('*')];
    const buttons = all
      .filter((b) => b.matches('button,a[href],[role=button],input[type=button],input[type=submit]') && b.getClientRects().length)
      .map((b) => text(b, 40) || b.value || '').filter(Boolean).slice(0, 5);
    return { kind, id: box.id || '', text: text(box, 80), buttons };
  };
  const off = () => {
    for (let x = el; x; x = up(x)) {
      if (x.getAttribute && x.getAttribute('aria-disabled') === 'true') return true;
      if (x.hasAttribute && x.hasAttribute('inert')) return true;
    }
    return el.matches(':disabled');
  };
  const rects = () => {
    let rs = [...el.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
    if (!rs.length) {
      // No box of its own: what it shows is its children, or its label.
      for (const c of [...el.querySelectorAll('*'), ...(el.labels || [])]) {
        rs = [...c.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
        if (rs.length) break;
      }
    }
    return rs;
  };
  const corner = () => { const r = el.getBoundingClientRect(); return { bx: r.x, by: r.y }; };
  const same = (a, b) => a.length === b.length && a.every((r, i) => Math.abs(r.x - b[i].x) < 0.5 && Math.abs(r.y - b[i].y) < 0.5 && Math.abs(r.width - b[i].width) < 0.5);
  let why = { state: 'hidden' };
  for (let turn = 0; ; turn++) {
    if (!here()) return { state: 'gone' };
    let rs = rects();
    const seen = (r) => {
      const x = r.x + r.width / 2, y = r.y + r.height / 2;
      return x >= 0 && y >= 0 && x < win.innerWidth && y < win.innerHeight;
    };
    if (rs.length && (!seen(rs[0]) || (turn > 0 && why.state === 'covered' && turn % 4 === 1))) {
      el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
      rs = rects();
    }
    await frame();
    if (!here()) return { state: 'gone' };
    const now = rects();
    const still = same(rs, now);
    rs = now;
    const late = performance.now() >= until;
    if (!rs.length) {
      why = { state: 'hidden' };
    } else if (o.enabled && off()) {
      why = { state: 'disabled' };
    } else if (still || late) {
      let top = null, ancestor = null;
      for (const r of rs.slice(0, 4)) {
        const l = Math.max(r.left, 0), t = Math.max(r.top, 0), R = Math.min(r.right, win.innerWidth), B = Math.min(r.bottom, win.innerHeight);
        if (R - l < 1 || B - t < 1) continue;
        for (const [fx, fy] of [[.5, .5], [.25, .5], [.75, .5], [.5, .25], [.5, .75], [.1, .5], [.9, .5]]) {
          const x = l + (R - l) * fx, y = t + (B - t) * fy;
          const h = hit(doc, x, y);
          if (!h) continue;
          if (h === el || inside(h, el) || twin(h)) {
            // Same-origin parents must show this point too.
            let X = x, Y = y, w = win, blocked = null, cross = false;
            try {
              while (w !== w.parent) {
                const f = w.frameElement;
                if (!f) { cross = true; break; }
                const b = f.getBoundingClientRect();
                X += b.x + f.clientLeft; Y += b.y + f.clientTop;
                w = w.parent;
                const ph = hit(w.document, X, Y);
                if (ph && ph !== f) { blocked = ph; break; }
              }
            } catch (_) { cross = true; }
            if (!blocked) return { state: 'ready', x: X, y: Y, lx: x, ly: y, cross, still, anew, ...corner() };
            top = top || blocked;
          } else if (inside(el, h)) {
            ancestor = ancestor || { x, y };
          } else {
            top = top || h;
          }
        }
      }
      if (!top && ancestor) {
        return { state: 'ready', x: ancestor.x, y: ancestor.y, lx: ancestor.x, ly: ancestor.y, cross: win !== win.parent, still, anew, ...corner() };
      }
      why = top ? { state: 'covered', by: about(top) } : { state: 'offscreen' };
    } else {
      why = { state: 'moving' };
    }
    if (late) return why;
    if (turn > 1) await new Promise((r) => setTimeout(r, 40));
  }
}
