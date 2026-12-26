(wanted) => {
  const px = v => parseFloat(v) || 0;
  // Tabs go to their stops.
  const tabs = root => {
    for (const p of root.querySelectorAll('.p')) {
      const all = [...p.querySelectorAll('.t')].filter(t => t.closest('.p') === p);
      if (!all.length) continue;
      const base = p.getBoundingClientRect().left - px(getComputedStyle(p).marginLeft);
      const wide = p.parentElement.getBoundingClientRect().width;
      const each = px(p.dataset.d) || 48, left = px(p.dataset.i);
      const stops = (p.dataset.t || '').split(',').filter(Boolean).map(s => { const [at, how, fill] = s.split(':'); return { at: px(at), how, fill }; }).filter(s => s.how !== 'bar');
      if (left) { stops.push({ at: left, how: 'left' }); stops.sort((a, b) => a.at - b.at); }
      all.forEach((t, i) => {
        const x = t.getBoundingClientRect().left - base;
        let stop = t.dataset.to ? { at: t.dataset.to === 'center' ? wide / 2 : wide, how: t.dataset.to } : stops.find(s => s.at > x + 0.5);
        stop = stop || { at: (Math.floor((x + 0.5) / each) + 1) * each, how: 'left' };
        let width = stop.at - x;
        const how = { ctr: 'center', r: 'right', end: 'right', dec: 'right', decimal: 'right' }[stop.how] || stop.how;
        if (how === 'right' || how === 'center') {
          const r = document.createRange();
          r.setStartAfter(t);
          if (all[i + 1]) r.setEndBefore(all[i + 1]); else r.setEndAfter(p.lastChild);
          const line = t.getBoundingClientRect().top, w = [...r.getClientRects()].filter(c => Math.abs(c.top - line) < 40).reduce((m, c) => Math.max(m, c.right), 0) - t.getBoundingClientRect().right;
          width -= Math.max(0, w) / (how === 'center' ? 2 : 1);
        }
        t.style.width = Math.max(1, width - 0.1) + 'px';
        if (stop.fill && stop.fill !== 'none') t.style.borderBottom = stop.fill === 'underscore' || stop.fill === 'heavy' ? '1px solid' : stop.fill === 'hyphen' ? '1px dashed' : '1.5px dotted';
      });
    }
  };
  tabs(document);

  // Which fonts this machine does not have: with either stand-in behind it,
  // a missing one is as wide as the stand-in.
  const pen = document.createElement('canvas').getContext('2d');
  const wideIn = f => { pen.font = '40px ' + f; return pen.measureText('mmMWliI0@Qqg').width; };
  const fonts = (document.documentElement.dataset.fonts || '').split('|').filter(Boolean).filter(f => ['monospace', 'serif'].every(b => wideIn(`"${f}",${b}`) === wideIn(b)));

  // A number that does not fit is shorter, or signs in its place.
  for (const s of document.querySelectorAll('.n')) {
    const c = s.parentElement, room = c.clientWidth - 5 - (s.previousElementSibling ? s.previousElementSibling.offsetWidth : 0);
    const wide = () => s.getBoundingClientRect().width > room + 1.5;
    if (!wide()) continue;
    // A stand-in for a font that is not here may be wider than that one.
    const lent = fonts.includes(getComputedStyle(s).fontFamily.split(',')[0].replace(/["']/g, '')) && s.getBoundingClientRect().width < room * 1.3;
    if (s.dataset.s === '1' || lent) { s.style.fontSize = Math.max(4, px(getComputedStyle(s).fontSize) * room / s.getBoundingClientRect().width) + 'px'; continue; }
    if (s.dataset.v && !s.textContent.includes('E')) {
      const v = Number(s.dataset.v);
      for (let d = 9; d >= 0 && wide(); d--) s.textContent = String(Number(v.toFixed(d)));
    }
    if (wide()) {
      if (s.previousElementSibling) s.previousElementSibling.remove();
      s.textContent = '#';
      s.textContent = '#'.repeat(Math.max(1, Math.floor(c.clientWidth / Math.max(1, s.getBoundingClientRect().width))));
    }
  }

  const doc = document.getElementById('doc');
  let count = document.querySelectorAll('.page').length;
  if (doc) count = paginate();

  function paginate() {
    const notes = {};
    for (const n of doc.querySelectorAll('.note')) notes[n.dataset.id] = n;
    // What must not be cut: lines, pictures, rows that stay whole. The strip
    // may be cut between two of them.
    const bands = flow => {
      // What only hangs on a line is not part of its height.
      doc.classList.add('bare');
      const top = flow.getBoundingClientRect().top, list = [], firsts = new Map();
      const add = (a, b) => { if (b > a) list.push([a - top, b - top]); };
      const linesOf = p => {
        const r = document.createRange();
        r.selectNodeContents(p);
        const rects = [...r.getClientRects()].filter(c => c.height > 1).map(c => [c.top + Math.min(3, c.height / 5), c.bottom - Math.min(3, c.height / 5)]).sort((a, b) => a[0] - b[0]);
        const lines = [];
        for (const c of rects) {
          const l = lines[lines.length - 1];
          if (l && c[0] < l[1]) l[1] = Math.max(l[1], c[1]); else lines.push(c);
        }
        return lines;
      };
      const ps = [...flow.querySelectorAll('.p')].filter(p => !p.closest('.s'));
      for (const p of ps) firsts.set(p, linesOf(p));
      for (const p of ps) {
        const l = firsts.get(p);
        if (!l.length) continue;
        l.forEach(c => add(c[0], c[1]));
        const n = l.length;
        if (p.classList.contains('kl')) add(l[0][0], l[n - 1][1]);
        else if (n > 1 && !p.classList.contains('wo')) { add(l[0][0], l[1][1]); add(l[n - 2][0], l[n - 1][1]); }
        if (p.classList.contains('kn')) {
          let next = p.nextElementSibling;
          if (next && next.tagName === 'TABLE') next = next.querySelector('.p');
          const f = next && firsts.get(next);
          if (f && f.length && !next.classList.contains('pbb')) add(l[n - 1][0], f[Math.min(1, f.length - 1)][1]);
        }
      }
      for (const tr of flow.querySelectorAll('tr')) {
        if (tr.closest('.s')) continue;
        const r = tr.getBoundingClientRect();
        if (tr.classList.contains('cs')) { add(r.top + 1, r.bottom - 1); continue; }
        const own = [...tr.children].flatMap(td => [...td.querySelectorAll('.p')].flatMap(p => firsts.get(p) || []));
        if (!own.length) { add(r.top + 1, r.bottom - 1); continue; }
        add(r.top + 1, Math.min(...own.map(l => l[1])));
        add(Math.max(...own.map(l => l[0])), r.bottom - 1);
      }
      for (const e of flow.querySelectorAll('.room.all')) { const r = e.getBoundingClientRect(); add(r.top + 1, r.bottom - 1); }
      for (const e of flow.querySelectorAll('.in')) if (!e.parentElement.closest('.s')) { const r = e.getBoundingClientRect(); add(r.top + 1, r.bottom - 1); }
      list.sort((a, b) => a[0] - b[0]);
      const out = [];
      for (const c of list) {
        const l = out[out.length - 1];
        if (l && c[0] < l[1]) l[1] = Math.max(l[1], c[1]); else out.push([c[0], c[1]]);
      }
      const at = e => e.getBoundingClientRect().top - top;
      const stops = [...flow.querySelectorAll('.pb')].map(e => [at(e), !e.classList.contains('cb')]).concat([...flow.querySelectorAll('.pbb')].filter(e => at(e) > 1).map(e => [at(e), true])).sort((a, b) => a[0] - b[0]);
      const marks = [...flow.querySelectorAll('.nr')].map(e => [at(e), e.dataset.id]);
      const tables = [...flow.querySelectorAll('table')].filter(t => t.querySelector(':scope>tbody>.th')).map(t => { const h = [...t.rows].filter(r => r.classList.contains('th')).pop().getBoundingClientRect(), r = t.getBoundingClientRect(); return [r.top - top, h.bottom - top, r.bottom - top]; });
      // Room beside the last line does not make the text longer.
      const ends = flow.querySelector('.room') ? [...flow.children].filter(k => !k.classList.contains('room')).map(k => k.getBoundingClientRect().bottom - top) : [];
      const height = ends.length ? Math.max(...ends) : flow.getBoundingClientRect().height;
      doc.classList.remove('bare');
      return { bands: out, stops, marks, tables, height };
    };

    // One column from `start`, at most `high`: what it shows, where the next
    // begins, whether a page ends there. `fresh`: nothing stands above it.
    const fill = (s, start, high, fresh) => {
      const slices = [];
      const t = s.tables.find(t => start > t[1] - 1 && start < t[2] - 1);
      if (t && t[1] - t[0] < high / 2) { slices.push([t[0], t[1]]); high -= t[1] - t[0]; }
      const stop = s.stops.find(c => c[0] > start + 1 || c[0] >= start - 1 && !c.used);
      let last = null, under = 0;
      const mine = [];
      for (const b of s.bands) {
        if (b[1] <= start + 1) continue;
        if (stop && b[0] >= stop[0] - 2) {
          stop.used = true;
          return { slices: [...slices, [start, stop[0]]], next: stop[0], page: stop[1], ended: true, notes: mine, high: stop[0] - start };
        }
        const add = s.marks.filter(m => m[0] >= b[0] - 6 && m[0] <= b[1] && notes[m[1]]).map(m => m[1]);
        const more = add.reduce((h, id) => h + notes[id].getBoundingClientRect().height + 2, 0);
        if (b[1] - start + under + more > high + 1) {
          if (last === null) {
            if (!fresh) return { slices: [], next: start, notes: [], high: 0 };
            return { slices: [...slices, [start, start + high]], next: start + high < b[1] - 1 ? start + high : b[1], notes: add, high, torn: true };
          }
          // With the tails of its last letters, if they do not reach the next line.
          const next = Math.max(b[0] - 3, last + 1);
          return { slices: [...slices, [start, Math.min(last + 4, next)]], next, notes: mine, high: last - start };
        }
        under += more;
        mine.push(...add);
        last = b[1];
      }
      return { slices: [...slices, [start, s.height + 1]], next: Infinity, notes: mine, high: s.height - start };
    };

    let pages = [], page = null, y = 0, number = 0;
    // Pages with room made in their text; what gets none, since it only drove its own line away.
    const taken = new Set(), free = new Set(), stood = new Map(), moved = new Map();
    const secs = [...doc.querySelectorAll('.sec')].map(el => {
      const [w, h, mt, mr, mb, ml, hd, ft, cols, gap] = el.dataset.p.split(',').map(Number);
      const rims = {};
      for (const r of el.querySelectorAll('.hd')) rims[r.dataset.k] = r;
      return { el, w, h, mt, mr, mb, ml, hd, ft, cols, gap, rims, flow: el.querySelector('.flow'), wide: el.querySelector('.flow').offsetWidth };
    });
    const open = (sec, first) => {
      number = first && sec.el.dataset.from ? Number(sec.el.dataset.from) : number + 1;
      const kind = first && sec.el.dataset.title === '1' ? 'first' : sec.el.dataset.even === '1' && number % 2 === 0 ? 'even' : 'default';
      const head = sec.rims['head-' + kind], foot = sec.rims['foot-' + kind];
      const tall = e => e ? e.getBoundingClientRect().height : 0;
      const top = Math.max(sec.mt, head ? sec.hd + tall(head) : 0), bottom = Math.max(sec.mb, foot ? sec.ft + tall(foot) : 0);
      page = { sec, number, head, foot, top, high: Math.max(40, sec.h - top - bottom), bottom, parts: [], notes: [] };
      pages.push(page);
      y = 0;
    };
    const settle = () => {
      pages = []; page = null; y = 0; number = 0;
      secs.forEach((sec, i) => {
        const s = bands(sec.flow), kind = sec.el.dataset.start, before = secs[i - 1];
        const goesOn = kind === 'continuous' && page && before && before.w === sec.w && before.h === sec.h;
        if (!goesOn) {
          open(sec, true);
          if (kind === 'oddPage' && number % 2 === 0 || kind === 'evenPage' && number % 2) number++, page.number = number;
        }
        const evened = secs[i + 1] && secs[i + 1].el.dataset.start === 'continuous';
        let start = 0, guard = 0;
        while (start < s.height - 0.5 && guard++ < 5000) {
          const room = page.high - y - page.notes.reduce((h, id) => h + notes[id].getBoundingClientRect().height + 2, 0);
          const spread = high => {
            s.stops.forEach(c => { if (c[0] >= start - 1 && !c.kept) c.used = false; });
            const columns = [];
          let torn = false;
            let at = start, ended = false;
            for (let c = 0; c < sec.cols && at < s.height - 0.5 && !ended; c++) {
              const f = fill(s, at, high, y < 1);
              columns.push(f);
              if (!f.slices.length) break;
              torn = torn || !!f.torn;
              ended = f.page;
              at = f.next;
            }
            return { columns, at, ended, torn };
          };
          let r = spread(room);
          if (sec.cols > 1 && evened && r.at === Infinity && !taken.has(pages.length)) {
            let lo = 10, hi = room;
            for (let k = 0; k < 14; k++) { const m = (lo + hi) / 2; const f = spread(m); if (f.at === Infinity && !f.torn) hi = m; else lo = m; }
            r = spread(hi);
          }
          s.stops.forEach(c => { if (c.used) c.kept = true; });
          r.columns.forEach((f, c) => { page.parts.push({ flow: sec.flow, sec, x: sec.ml + c * (sec.wide + sec.gap), y, slices: f.slices, ended: f.ended }); page.notes.push(...f.notes); });
          y += Math.max(0, ...r.columns.map(f => f.slices.reduce((h, c) => h + c[1] - c[0], 0)));
          if (r.at === Infinity) break;
          start = r.at;
          open(sec, false);
        }
      });
    };

    // Where something placed on the page stands, as seen from the piece of
    // text it belongs to: [left, top, width, height] on the page.
    const standing = (a, flow, p, x, y, from) => {
      const { sec } = p, s = a.firstElementChild, w = px(s.style.width), h = px(s.style.height);
      const spot = a.getBoundingClientRect(), home = flow.getBoundingClientRect(), at = spot.top - home.top;
      const line = a.closest('.p'), par = line ? line.getBoundingClientRect().top - home.top : at;
      const [hr, hv, ha] = a.dataset.h.split('|'), [vr, vv, va] = a.dataset.v.split('|');
      const span = hr === 'page' ? [0, sec.w] : hr === 'leftMargin' || hr === 'insideMargin' ? [0, sec.ml] : hr === 'rightMargin' || hr === 'outsideMargin' ? [sec.w - sec.mr, sec.mr] : hr === 'margin' ? [sec.ml, sec.w - sec.ml - sec.mr] : hr === 'character' ? [x + spot.left - home.left, 0] : [x, flow.offsetWidth];
      const rise = vr === 'page' ? [0, sec.h] : vr === 'margin' ? [p.top, p.high] : vr === 'topMargin' ? [0, p.top] : vr === 'bottomMargin' ? [sec.h - p.bottom, p.bottom] : [y + (vr === 'line' ? at : par) - from, 0];
      const put = ([o, size], v, how, own) => v.endsWith('%') ? o + size * px(v) / 100 : v !== '' ? o + px(v) : how === 'center' ? o + (size - own) / 2 : how === 'right' || how === 'bottom' || how === 'outside' ? o + size - own : o;
      return [put(span, hv, ha, w), put(rise, vv, va, h), w, h, at];
    };

    // Text goes round what is placed on its page. Where that is, is known
    // once pages are cut, and making room moves the text: again until it rests.
    const says = e => [...e.childNodes].some(k => k.nodeType === 3 ? /[^\s\u200b]/.test(k.data) : !k.classList.contains('an') && (k.classList.contains('in') || says(k)));
    const around = () => {
      const rooms = [];
      taken.clear();
      pages.forEach((p, n) => {
        const boxes = [];
        const pieces = p.parts.flatMap(part => { let y = p.top + part.y; return part.slices.map(([a, b], i) => { const o = { flow: part.flow, x: part.x, y, a, b, ended: part.ended && i === part.slices.length - 1 }; y += b - a; return o; }); });
        for (const o of pieces) for (const e of o.flow.querySelectorAll('.an[data-w]')) {
          if (e.parentElement.closest('.an') || free.has(e)) continue;
          const [l, t, w, h, at] = standing(e, o.flow, p, o.x, o.y, o.a);
          if (at < o.a - 1 || at >= o.b) continue;
          if (stood.has(e) && stood.get(e) < n) moved.set(e, (moved.get(e) || 0) + 1);
          stood.set(e, n);
          if (moved.get(e) > 1) { free.add(e); continue; }
          const [how, dl, dt, dr, db] = e.dataset.w.split('|');
          boxes.push({ how, l: l - px(dl), t: t - px(dt), r: l + w + px(dr), b: t + h + px(db) });
        }
        for (const o of pieces) {
          const some = rooms.length, home = o.flow.getBoundingClientRect().top;
          // Where only placed parts stand, there is nothing to make room in.
          if (o.ended && ![...o.flow.querySelectorAll('.p')].some(e => { const y = e.getBoundingClientRect().top - home; return y >= o.a - 1 && y < o.b && !e.closest('.an') && says(e); })) continue;
          for (const x of boxes) {
            const wide = o.flow.offsetWidth, left = x.l - o.x, right = wide - (x.r - o.x);
            if (left >= wide || right >= wide || x.b <= o.y) continue;
            const top = o.a + Math.max(0, x.t - o.y), bottom = o.a + Math.min(x.b, p.top + p.high) - o.y;
            // What is below the last line of a page is not in the way of the next.
            if (bottom - top < 2 || top >= o.b && (o.ended || o.b < o.flow.offsetHeight - 2)) continue;
            const all = x.how === 'all' || Math.max(left, right) < 90;
            rooms.push({ flow: o.flow, top, high: bottom - top, side: left > right ? 'right' : 'left', wide: all ? wide : wide - Math.max(left, right), all });
          }
          if (rooms.length > some) {
            taken.add(n + 1);
            // A page that ends here ends below what stands on it.
            if (o.ended) rooms.push({ flow: o.flow, top: o.b, high: 0, stop: true });
          }
        }
      });
      return rooms.sort((a, b) => a.top - b.top || (b.stop ? 1 : 0) - (a.stop ? 1 : 0));
    };
    settle();
    let was = '';
    const seen = new Set();
    for (let round = 0; round < 14 && doc.querySelector('.an[data-w]'); round++) {
      const rooms = around(), now = JSON.stringify(rooms.map(r => [secs.findIndex(s => s.flow === r.flow), Math.round(r.top), Math.round(r.high), r.side, Math.round(r.wide)]));
      if (now === was) break;
      was = now;
      // Going round in a circle: what stands across the text gives way.
      if (seen.has(now)) for (const e of doc.querySelectorAll('.an[data-w^="all"]')) free.add(e);
      seen.add(now);
      // What each stands before is read before any is moved.
      const spots = rooms.map(r => {
        const top = r.flow.getBoundingClientRect().top;
        let before = null;
        for (const k of r.flow.children) {
          if (k.classList.contains('room')) continue;
          if (before && k.getBoundingClientRect().top - top > r.top + 0.5) break;
          before = k;
        }
        return before;
      });
      doc.querySelectorAll('.room').forEach(e => e.remove());
      rooms.forEach((r, i) => {
        const e = document.createElement('div');
        e.className = r.all ? 'room all' : 'room';
        e.style.cssText = r.stop ? 'clear:both' : `float:${r.side};width:${r.wide}px;height:${r.high}px;shape-outside:border-box`;
        r.flow.insertBefore(e, spots[i]);
        if (r.stop) return;
        // One beside which there is no place goes below it: from where it is
        // to where it belongs, and once more if that brought it beside another.
        for (let k = 0, m = 0; k < 3; k++) {
          const off = r.top - (e.getBoundingClientRect().top - r.flow.getBoundingClientRect().top);
          if (Math.abs(off) < 0.5) break;
          e.style.marginTop = (m += off) + 'px';
        }
      });
      settle();
    }

    const roman = n => [[1000, 'm'], [900, 'cm'], [500, 'd'], [400, 'cd'], [100, 'c'], [90, 'xc'], [50, 'l'], [40, 'xl'], [10, 'x'], [9, 'ix'], [5, 'v'], [4, 'iv'], [1, 'i']].reduce((o, [v, s]) => { while (n >= v) { o += s; n -= v; } return o; }, '');
    const written = p => ({ lowerRoman: roman(p.number), upperRoman: roman(p.number).toUpperCase(), lowerLetter: String.fromCharCode(96 + p.number), upperLetter: String.fromCharCode(64 + p.number) }[p.sec.el.dataset.as] || String(p.number));
    pages.forEach((p, i) => {
      if (wanted && !wanted.includes(i + 1)) return;
      const out = document.createElement('section');
      out.className = 'page';
      out.dataset.n = i + 1;
      out.dataset.name = 'page ' + (i + 1);
      out.style.cssText = `width:${p.sec.w}px;height:${p.sec.h}px`;
      document.body.appendChild(out);
      const { sec } = p;
      let behind = 0;
      const copy = (flow, x, y, from, to) => {
        const box = document.createElement('div');
        box.className = 'slice';
        const high = to - from;
        box.style.cssText = `left:${x}px;top:${y}px;width:${flow.offsetWidth}px;height:${high}px;clip-path:inset(0 -400px 0 -400px)`;
        const c = flow.cloneNode(true);
        c.classList.remove('hd');
        c.style.top = -from + 'px';
        c.style.left = '0';
        box.appendChild(c);
        out.appendChild(box);
        // What is placed on the page rather than in the text.
        const was = [...flow.querySelectorAll('.an')], now = [...c.querySelectorAll('.an')];
        now.forEach((a, k) => {
          const s = a.firstElementChild, [l, t, , , at] = standing(was[k], flow, p, x, y, from);
          a.remove();
          if (at < from - 1 || at >= to) return;
          s.style.left = l + 'px';
          s.style.top = t + 'px';
          if (a.dataset.b === '1') out.insertBefore(s, out.children[behind++] || null); else out.appendChild(s);
        });
        return high;
      };
      const rim = (e, top) => { if (e) copy(e, sec.ml, top, 0, e.getBoundingClientRect().height); };
      rim(p.head, sec.hd);
      if (p.foot) rim(p.foot, sec.h - sec.ft - p.foot.getBoundingClientRect().height);
      for (const part of p.parts) {
        let y = p.top + part.y;
        for (const [a, b] of part.slices) y += copy(part.flow, part.x, y, a, b);
      }
      if (p.notes.length) {
        const all = p.notes.map(id => notes[id]);
        let y = sec.h - p.bottom - all.reduce((h, n) => h + n.getBoundingClientRect().height + 2, 0);
        const rule = document.createElement('div');
        rule.className = 's';
        rule.style.cssText = `left:${sec.ml}px;top:${y - 3}px;width:190px;height:1px;background:#000`;
        out.appendChild(rule);
        for (const n of all) y += copy(n, sec.ml, y, 0, n.getBoundingClientRect().height) + 2;
      }
      for (const e of out.querySelectorAll('.pn')) e.textContent = written(p);
      for (const e of out.querySelectorAll('.np')) e.textContent = pages.length;
    });
    // The number a note begins with is the one its mark has in the text.
    const order = {};
    for (const m of doc.querySelectorAll('.sec>.flow .nr')) { const kind = m.dataset.id.split('-')[0]; (order[kind] = order[kind] || []).push(m.dataset.id); }
    for (const n of document.querySelectorAll('.page .note')) for (const e of n.querySelectorAll('.nn')) { const kind = n.dataset.id.split('-')[0], k = order[kind].indexOf(n.dataset.id) + 1; e.textContent = kind === 'endnote' ? roman(k) : k; }
    doc.style.display = 'none';
    return pages.length;
  }

  const pages = [...document.querySelectorAll('.page')].map(p => { const r = p.getBoundingClientRect(); return { x: r.left + scrollX, y: r.top + scrollY, w: r.width, h: r.height, n: Number(p.dataset.n), name: p.dataset.name }; });
  return { pages, count, fonts, wrong: doc ? [] : misplaced() };

  // Text that leaves its slide, and text on text: by its lines, not its boxes.
  function misplaced() {
    const out = [];
    for (const page of document.querySelectorAll('.page')) {
      const edge = page.getBoundingClientRect(), n = page.dataset.n;
      const texts = [...page.querySelectorAll('.x')].map(x => {
        // Lines with letters in them: an empty one is in nobody's way.
        const lines = [], walk = document.createTreeWalker(x, NodeFilter.SHOW_TEXT);
        while (walk.nextNode()) {
          if (!/[^\s\u200b]/.test(walk.currentNode.data)) continue;
          const r = document.createRange();
          r.selectNodeContents(walk.currentNode);
          lines.push(...[...r.getClientRects()].filter(c => c.width > 2 && c.height > 2));
        }
        const said = x.textContent.replace(/[\s\u200b]+/g, ' ').trim();
        return { said: said.length > 40 ? said.slice(0, 40) + '…' : said, lines, turned: !!x.closest('[style*=rotate]') };
      }).filter(t => t.said && t.lines.length);
      texts.forEach((t, i) => {
        const off = Math.max(...t.lines.map(c => Math.max(c.bottom - edge.bottom, edge.top - c.top, c.right - edge.right, edge.left - c.left)));
        if (off > 6) out.push(`slide ${n}: "${t.said}" goes off the slide`);
        if (t.turned) return;
        // A line is taller than its letters: only clearly into each other.
        const other = texts.slice(i + 1).find(o => !o.turned && o.said !== t.said && o.lines.some(a => t.lines.some(b => Math.min(a.right, b.right) - Math.max(a.left, b.left) > 8 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > Math.min(a.height, b.height) * 0.45)));
        if (other) out.push(`slide ${n}: "${t.said}" and "${other.said}" lie on each other`);
      });
    }
    return out;
  }
}
