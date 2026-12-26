// Setting the size of a canvas empties it. This counts how often that happened since the last look, in a world of its
// own that the page cannot see, and keeps what was on the canvas at the end of such a frame. Nothing is read before
// a look asks, and a page that sets a size in every frame is not slowed down by a copy each time.
(() => {
  const w = window, K = 'mecchaCanvas'; if (w !== w.top || w[K]) return;
  const all = document.getElementsByTagName('canvas'), known = new WeakMap(), due = new Set(), clock = document.timeline;
  let looked = false, asked = false, tries = 0, spare = 4, since = 0;
  const paper = (n, m) => { const p = document.createElement('canvas'); p.width = n; p.height = m; return p.getContext('2d'); };
  // Four frames, and one more every two seconds: of each, every canvas whose size it set.
  const may = () => { const t = performance.now(); spare = Math.min(4, spare + (t - since) / 2000); since = t; if (spare < 1) return false; spare--; return true; };
  // `was`: whatever was seen on it so far, small. `left`: what the last frame that set its size left on it.
  const of = (c) => { let s = known.get(c); if (!s) { known.set(c, s = { sets: 0, at: null, was: paper(16, 16), left: null }); sizes.observe(c, { attributes: true, attributeFilter: ['width', 'height'] }); } return s; };
  const onto = (x, c, n, m) => { try { x.drawImage(c, 0, 0, n, m); return x; } catch (e) { return null; } };
  // Null where it cannot be told: another site's picture is on it.
  const bare = (x) => { try { const { width: n, height: m } = x.canvas; return new Uint32Array(x.getImageData(0, 0, n, m).data.buffer).every((p) => !p); } catch (e) { return null; } };
  // After every callback of this frame, or of the next one between two, and before it is shown: later a WebGL canvas
  // can no longer be copied.
  const end = (f) => { const o = new ResizeObserver(() => { o.disconnect(); f(); }); o.observe(document.documentElement); };
  const keep = () => { asked = false; for (const c of due) { const s = of(c); s.left = onto(paper(c.width, c.height), c, c.width, c.height); } due.clear(); };
  const sizes = new MutationObserver((l) => { for (const c of new Set(l.map((m) => m.target))) {
    const s = of(c); s.sets++; s.at = clock.currentTime; s.left = null; if (!asked) { if (!may()) continue; asked = true; end(keep); } due.add(c); } });
  const see = () => { for (const c of all) onto(of(c).was, c, 16, 16); };
  const soon = () => { if (all.length) { for (const c of all) of(c); requestAnimationFrame(() => end(see)); } if (tries++ < 9) setTimeout(soon, 50 * 2 ** tries); };
  if (document.readyState !== 'loading') soon(); else document.addEventListener('DOMContentLoaded', soon, { once: true });
  // The canvases in view that are empty in the frame of `at` because their size was set after the last drawing, and
  // those whose size is set so often that of this frame nothing was kept.
  w[K] = (at) => { const told = [], often = []; for (const c of all) { const s = of(c), r = c.getBoundingClientRect();
      if (s.at === at && (s.left || s.sets > 9) && r.width * r.height > 0 && r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight && c.checkVisibility({ visibilityProperty: true, opacityProperty: true })) {
        const one = [c.id, c.width, c.height, s.sets]; if (!s.left) often.push(one); else if (bare(s.was) === false && bare(s.left)) told.push(one); }
      s.sets = 0; s.left = null; }
    const first = !looked; looked = true; if (all.length) requestAnimationFrame(() => end(see)); return told.length || often.length ? [first, told, often] : null; };
})();
