// Reads only, and in one go: nothing on the page changes, nothing is waited for.
// Whatever could be meant so (scrolling, strips that go on, shortened names, what
// moves, bars and dialogs that lie over the page) is no fault.
(() => {
  // `cut`: stopped before the end, which is said, so that silence is never taken for a clean page.
  let cut = false;
  const t0 = performance.now(), late = ms => performance.now() - t0 > ms && (cut = true), W = innerWidth, H = innerHeight, D = document, kept = new Map();
  const up = e => e.parentElement || (e.getRootNode().host || null);
  const clear = c => c === 'transparent' || /^rgba\(.*, 0\)$|\/ 0\)$/.test(c);
  // What is needed of a box, read once.
  const of = e => {
    let o = kept.get(e);
    if (o) return o;
    const s = getComputedStyle(e), a = up(e), p = a ? of(a) : null, svg = !!e.ownerSVGElement, b = e.getBoundingClientRect();
    const no = v => v !== 'visible';
    o = { e, p, b, svg, s, bg: !clear(s.backgroundColor) || s.backgroundImage !== 'none', size: parseFloat(s.fontSize), pos: s.position, moved: s.transform !== 'none' || s.translate !== 'none',
      cutX: !svg && no(s.overflowX) && s.display !== 'inline', cutY: !svg && no(s.overflowY) && s.display !== 'inline' };
    o.rollX = /auto|scroll/.test(s.overflowX) && e.scrollWidth > e.clientWidth + 1; o.rollY = /auto|scroll/.test(s.overflowY) && e.scrollHeight > e.clientHeight + 1;
    o.box = !svg && (o.bg || parseFloat(s.borderRightWidth) > 0 && s.borderRightStyle !== 'none' && !clear(s.borderRightColor)) && b.width > 8 && b.height > 8;
    o.faint = +s.opacity * (p ? p.faint : 1);
    o.moves = moving.has(e) || !!p && p.moves;
    o.pin = o.pos === 'fixed' || o.pos === 'sticky' ? e : p && p.pin;
    o.scale = p ? p.scale : 1;
    if (!svg && o.moved && e.offsetHeight) o.scale = b.height / e.offsetHeight;
    kept.set(e, o);
    return o;
  };
  const moving = new Set(D.getAnimations().filter(a => a.playState === 'running' && a.effect).map(a => a.effect.target));
  const root = D.scrollingElement || D.documentElement, rs = getComputedStyle(D.documentElement), bs = D.body ? getComputedStyle(D.body) : rs;
  const flow = (rs.overflowX !== 'visible' || rs.overflowY !== 'visible') ? rs : bs;
  const stop = v => v === 'hidden' || v === 'clip';
  const longer = root.scrollHeight > H + 1, fixX = stop(flow.overflowX) || root.scrollWidth <= W + 1, fixY = stop(flow.overflowY) || !longer;
  const say = t => { t = t.trim().replace(/\s+/g, ' '); return t.length > 42 ? t.slice(0, 40).trim() + '…' : t; };
  const lines = [], range = D.createRange();
  const walk = D.createTreeWalker(D.body || D.documentElement, 5, n => {
    if (n.nodeType === 3) return n.data.trim() ? 1 : 3;
    if (/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|SELECT|TITLE|DEFS|TEXTAREA|CANVAS|VIDEO|IFRAME)$/i.test(n.tagName)) return 2;
    if (n.childElementCount < 4) return 3;
    const b = n.getBoundingClientRect();
    return b.height > 0 && (b.top > H + 300 || b.bottom < -300) ? 2 : 3;
  });
  for (let n; (n = walk.nextNode()) && !(cut ||= lines.length >= 1500) && !late(60);) {
    const e = n.parentElement;
    if (!e || !e.checkVisibility({ visibilityProperty: true, contentVisibilityAuto: true })) continue;
    range.selectNodeContents(n);
    const rects = [...range.getClientRects()].filter(r => r.width > 1 && r.height > 1 && r.bottom > 0 && r.top < H && r.right > 0 && r.left < 2 * W);
    if (!rects.length) continue;
    const o = of(e);
    if (o.faint < 0.15 || !o.svg && clear(o.s.color) && !o.bg) continue;
    let size = o.size * o.scale;
    if (o.svg && e.getScreenCTM) { const m = e.getScreenCTM(); if (m) size = o.size * Math.hypot(m.b, m.d); }
    for (const r of rects) { const air = Math.max(0, (r.height - size * 0.72) / 2); lines.push({ n, e, o, size, left: r.left, right: r.right, top: r.top + air, bottom: r.bottom - air }); }
  }
  const out = [];
  // The words of a line that lie between two places, not those the text begins with.
  const named = (l, from = l.left, to = l.right) => {
    const found = [], y = (l.top + l.bottom) / 2, each = /\S+/g;
    for (let m, k = 0; (m = each.exec(l.n.data)) && k < 400; k++) {
      range.setStart(l.n, m.index); range.setEnd(l.n, m.index + m[0].length);
      if ([...range.getClientRects()].some(r => r.top < y && r.bottom > y && r.right > from + 1 && r.left < to - 1)) found.push(m[0]);
    }
    return say(found.join(' ') || l.n.data);
  };
  const ids = new Map();
  const add = (kind, l, words, px, other) => { if (!ids.has(l.e)) ids.set(l.e, ids.size); out.push({ kind, words, other: other || '', px: Math.round(px), of: ids.get(l.e), at: [l.left, l.top, l.right, l.bottom] }); };
  // Are the letters really drawn there? Ask the page what is at that place.
  const drawn = (l, x0, x1, y0, y1) => { if (l.o.s.pointerEvents === 'none') return true; const h = D.elementFromPoint((Math.max(0, x0) + Math.min(W, x1)) / 2, (Math.max(0, y0) + Math.min(H, y1)) / 2); return !!h && (h === l.e || l.e.contains(h)); };
  // A strip that goes on past the edge (cards to swipe, a list to scroll) is no cut.
  const strip = (l, to, a, b, d) => {
    for (let o = l.o; o && o.e !== to && o.e !== D.body; o = o.p) {
      if (o.s.display === 'inline') continue;
      if (d > 0 ? o.b[b] <= a + 2 : o.b[b] >= a - 2) return false;
      for (let q = d > 0 ? o.e.nextElementSibling : o.e.previousElementSibling, k = 0; q && k < 3; q = d > 0 ? q.nextElementSibling : q.previousElementSibling, k++) { const r = q.getBoundingClientRect(); if (r.width > 4 && r.height > 4 && (d > 0 ? r.right > a + 8 && r.left >= a - 60 : r.left < a - 8 && r.right <= a + 60) && r.top < l.bottom && r.bottom > l.top) return true; }
    }
    return false;
  };
  for (const l of lines) {
    if (l.o.moves) { l.hid = true; continue; }
    let free = false, x = true, y = true, boxed = false;
    for (let o = l.o; o && o.e !== D.body && o.e !== D.documentElement; o = o.p) {
      if (o.svg || o.s.display === 'inline' && !o.box || o.s.display === 'contents') continue;
      const b = o.b;
      if (o.rollX) x = false;
      if (o.rollY) y = false;
      const r = x ? l.right - b.right : 0, f = x ? b.left - l.left : 0, d = y ? l.bottom - b.bottom : 0, t = y ? b.top - l.top : 0;
      if (o.cutX && Math.max(r, f) > 2 || o.cutY && Math.max(d, t) > 2) {
        l.hid = true;
        const w = Math.min(l.right, b.right) - Math.max(l.left, b.left), h = Math.min(l.bottom, b.bottom) - Math.max(l.top, b.top);
        if (w > 4 && h > 2 && o.s.textOverflow !== 'ellipsis' && (o.s.webkitLineClamp || 'none') === 'none' && drawn(l, Math.max(l.left, b.left), Math.min(l.right, b.right), Math.max(l.top, b.top), Math.min(l.bottom, b.bottom))) {
          const far = Math.max(o.cutX ? Math.max(r, f) : 0, o.cutY ? Math.max(d, t) : 0);
          if (!(o.cutX && r === far && strip(l, o.e, b.right, 'right', 1)) && !(o.cutX && f === far && strip(l, o.e, b.left, 'left', -1))) add('cut', l, named(l), far);
        }
        break;
      }
      if (!free && !boxed && o.box) {
        boxed = true;
        const far = Math.max(r, f, d, t);
        if (far > 2 && (far === r ? drawn(l, b.right, l.right, l.top, l.bottom) : far === f ? drawn(l, l.left, b.left, l.top, l.bottom) : far === d ? drawn(l, l.left, l.right, b.bottom, l.bottom) : drawn(l, l.left, l.right, l.top, b.top))) add('out', l, named(l), far);
      }
      const m = o.s;
      if (o.pos === 'absolute' || o.pos === 'fixed' || o.moved || m.marginTop[0] === '-' || m.marginLeft[0] === '-' || m.marginRight[0] === '-' || m.marginBottom[0] === '-') free = true;
      if (o.pos === 'fixed') x = y = true;
    }
    if (l.hid) continue;
    if (l.o.svg) {
      let v = l.e.ownerSVGElement; while (v.ownerSVGElement) v = v.ownerSVGElement;
      const b = v.getBoundingClientRect(), far = Math.max(l.right - b.right, b.left - l.left, l.bottom - b.bottom, b.top - l.top);
      if (far > 2 && getComputedStyle(v).overflowX !== 'visible') { l.hid = true; if (l.left < b.right && l.right > b.left && l.top < b.bottom && l.bottom > b.top) add('cut', l, named(l), far); continue; }
    }
    if (x && (fixX || l.o.pin) && l.left < W && Math.max(l.right - W, -l.left) > 2) { l.hid = true; const r = l.right - W > -l.left; if (drawn(l, l.left, l.right, l.top, l.bottom) && !strip(l, null, r ? W : 0, r ? 'right' : 'left', r ? 1 : -1)) add('edge', l, named(l), Math.max(l.right - W, -l.left)); }
    else if (y && (fixY || l.o.pin && l.o.pos === 'fixed') && l.top < H && l.bottom - H > 2) { l.hid = true; if (drawn(l, l.left, l.right, l.top, l.bottom)) add('below', l, named(l), l.bottom - H); }
  }
  const live = lines.filter(l => !l.hid && l.top >= 0 && l.bottom <= H && l.left >= 0 && l.right <= W);
  // A picture covers where it is not see-through; one that cannot be looked into counts only as a photo.
  let pen = null;
  const opaque = (e, x, y) => {
    const b = e.getBoundingClientRect(), w = e.naturalWidth || e.width, h = e.naturalHeight || e.height;
    if (!w || !h) return false;
    try { pen ||= new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true }); pen.clearRect(0, 0, 1, 1); pen.drawImage(e, (x - b.left) / b.width * w, (y - b.top) / b.height * h, 1, 1, 0, 0, 1, 1); return pen.getImageData(0, 0, 1, 1).data[3] > 200; }
    catch { pen = null; return /\.jpe?g(\?|$)|^data:image\/jpe?g/i.test(e.currentSrc || ''); }
  };
  const solid = (e, x, y) => { const o = of(e), s = o.s; if (o.faint < 0.8) return false; if (e.tagName === 'VIDEO') return true; if (/^(IMG|CANVAS)$/.test(e.tagName) && clear(s.backgroundColor)) return opaque(e, x, y); if (o.svg) return !/^(text|tspan)$/i.test(e.tagName) && s.fill !== 'none' && +s.fillOpacity > 0.8 && !clear(s.fill); return !clear(s.backgroundColor) && !/^rgba\(.*, 0\.[0-7]\d*\)$|\/ 0\.[0-7]\d*\)$/.test(s.backgroundColor); };
  // What is pinned to the window lets the page pass under it, and a dialog lies over it on purpose.
  const lifted = (h, e) => { if (!e.contains(h)) return true; for (let o = of(h); o && o.e !== e; o = o.p) if (o.pos === 'absolute' || o.pos === 'fixed' || o.moved) return true; return false; };
  const over = (l, x, y) => { const h = D.elementFromPoint(x, y); return h && h !== l.e && !h.contains(l.e) && lifted(h, l.e) && solid(h, x, y) ? h : null; };
  const cover = (l, places) => {
    if (l.under || l.o.s.pointerEvents === 'none') return;
    const w = l.right - l.left, h = l.bottom - l.top, e = Math.min(3, w / 4);
    for (const [px, py] of places) {
      const y = l.top + h * py, by = over(l, px ? px < 1 ? l.left + w * px : l.right - e : l.left + e, y);
      if (!by) continue;
      l.under = true;
      let hid = 0, all = 0, from = null, to = 0;
      for (let x = l.left + 2; x < l.right; x += Math.max(4, w / 40)) { all++; if (over(l, x, y)) { hid++; from ??= x; to = x; } }
      const pin = of(by).pin, b = pin && pin.getBoundingClientRect();
      if (hid < all && hid * w / all >= 4 && !of(by).moves && !(pin && pin !== l.o.pin && (longer || b.width * b.height > W * H * 0.3)) && !by.closest('dialog,[role=dialog],[role=menu],[role=listbox],[popover]')) add('covered', l, named(l, from, to), hid * w / all);
      return;
    }
  };
  for (const l of live) { if (late(100)) break; cover(l, [[0, 0.5], [0.5, 0.5], [1, 0.5]]); }
  for (const l of live) { if (late(100)) break; cover(l, [[1, 0.85], [0, 0.85], [1, 0.15], [0, 0.15]]); }
  const open = live.filter(l => !l.under).sort((a, b) => a.top - b.top);
  for (let i = 0; i < open.length && !late(120); i++) for (let j = i + 1; j < open.length && open[j].top < open[i].bottom; j++) {
    const a = open[i], b = open[j], w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
    if (w <= 3 || a.n === b.n || a.o.pin !== b.o.pin && longer || a.n.data.trim() === b.n.data.trim()) continue;
    const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
    if (h <= 0.22 * Math.min(a.size, b.size)) continue;
    const mx = Math.max(a.left, b.left) + w / 2, my = Math.max(a.top, b.top) + h / 2, stack = D.elementsFromPoint(mx, my), at = [stack.indexOf(a.e), stack.indexOf(b.e)].sort((p, q) => p - q);
    if (at[0] < 0 || a.e !== b.e && stack.slice(at[0], at[1]).some(e => solid(e, mx, my))) continue;
    add('on', a, named(a), w, named(b));
  }
  const read = lines.filter(l => !l.hid && !l.under && l.right <= W && l.n.data.trim().length > 1).sort((a, b) => a.size - b.size);
  // A hundredth of the height: smaller letters are not read from where one sees the whole screen.
  const low = Math.max(7, 0.01 * H), small = read[0] && { size: +read[0].size.toFixed(1), words: say(read[0].n.data), under: Math.round(low), many: read.filter(l => l.size < low).length, of: read.length };
  const wide = !stop(flow.overflowX) && root.scrollWidth > W + 8 ? root.scrollWidth : 0;
  return { screen: [W, H], cut, wide, small, out: out.slice(0, 200) };
})()
