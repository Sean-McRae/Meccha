// A page at rest: its drawing waits and its own clock stands, as in a tab nobody looks at; everything else goes on. Waking is `rest(0)`.
((on) => { const w = window, T = Symbol.for('meccha.time'), K = Symbol.for('meccha.hold');
  let t = w[T];
  if (on) {
    if (document.hidden) return 'hidden'; if (t && t.at !== null) return 1;
    if ([...document.querySelectorAll('video,audio')].some((m) => !m.paused && !m.ended)) return 'media';
    if (!t) {
      const now = performance.now.bind(performance);
      t = { at: null, last: 0, gone: 0, now }; Object.defineProperty(w, T, { value: t });
      // What still runs at rest may wait for the clock: it goes on while it is asked, and only then.
      performance.now = () => { const r = now(); if (t.at === null) return r - t.gone; if (t.ask) return t.ask() - t.gone; t.at += Math.min(r - t.last, 50); t.last = r; return t.at - t.gone; };
      const lay = (R) => (f) => R.call(w, (s) => f((t.at === null ? s : t.at) - t.gone));
      if (w[K]) w[K].under(lay); else w.requestAnimationFrame = lay(w.requestAnimationFrame);
    }
    HOLD
    if (!w[K]) return 0;
    w[K].resting = true; t.at = t.last = t.now(); return 1;
  }
  if (!t || t.at === null) return [0, 0];
  if (w[Symbol.for('meccha.drive')]) w[Symbol.for('meccha.drive')].end();
  const h = w[K], drew = h ? h.waiting() : 0, gone = t.now() - t.at;
  t.gone += gone; t.at = null; if (h) { h.resting = false; h.release(); }
  return [gone, drew]; })
