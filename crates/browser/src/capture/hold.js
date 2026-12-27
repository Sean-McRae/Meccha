// Evaluated in the page's own world only for the moment of a picture; release() leaves no trace.
(() => { const K = Symbol.for('meccha.hold'), M = Symbol.for('meccha.moved'), w = window; if (w[K]) return 2; if (document.hidden) return 0;
  const own = Object.getOwnPropertyDescriptors(w), C = w.cancelAnimationFrame;
  let R = w.requestAnimationFrame, q = [], now = [], id = Math.floor(2 ** 40 + Math.random() * 2 ** 52), let_go, fresh = 0, stepped = false;
  w.requestAnimationFrame = (f) => { q.push([++id, f]); return id; };
  w.cancelAnimationFrame = (i) => { const n = q.length + now.length, others = (x) => x[0] !== i; q = q.filter(others); now = now.filter(others); if (n === q.length + now.length) C.call(w, i); };
  const real = (f) => R.call(w, f), run = (t) => { now = q; q = []; while (now.length) { const [, f] = now.shift(); try { f(t); } catch (e) { w.reportError(e); } } };
  const me = {
    // The frame last drawn, by the page's own timeline.
    at: null,
    waiting: () => q.length,
    // One frame of the page's own code, at `t`.
    run,
    // What is laid around the page's own drawing now has to be there when the hold is gone.
    under: (lay) => { R = lay(R); own.requestAnimationFrame = { ...own.requestAnimationFrame, value: R }; },
    // A frame already on its way when the hold came is the first of the `n`, drawn by now or not.
    step: (n) => new Promise((ok) => { const done = (x) => { if (soon) me.ease(); ok(x); }, soon = let_go; clearTimeout(let_go); let_go = 0; if (n && fresh && !me.resting) n--; fresh = 0; stepped = true; let first = !q.length; const go = () => real((t) => { if (n-- > 0) { me.at = document.timeline.currentTime; if (!first) run(t); first = false; go(); } else done(q.length); }); go(); }),
    // Soon, unless it is put to rest before that.
    ease: () => { let_go = setTimeout(() => w[K] === me && !me.resting && me.release(), 200); },
    // What the page was given a number for while it was held can be taken back by it until it is drawn; then nothing stays.
    release: () => { const l = q, was = own.cancelAnimationFrame; let m = w[M]; q = [];
      if (!m && l.length) { const to = new Map(), mine = (i) => { const n = to.get(i) ?? i; to.delete(i); was.value.call(w, n); m.end(); };
        m = { to, mine: { ...was, value: mine }, end: () => { if (!to.size && w.cancelAnimationFrame === mine) { Object.defineProperty(w, 'cancelAnimationFrame', was); delete w[M]; } } };
        Object.defineProperty(w, M, { configurable: true, value: m }); }
      Object.defineProperty(w, 'requestAnimationFrame', own.requestAnimationFrame); Object.defineProperty(w, 'cancelAnimationFrame', m ? m.mine : was);
      delete w[K]; for (const [i, f] of l) m.to.set(i, real((t) => { m.to.delete(i); m.end(); f(t); })); if (m) m.end(); } };
  real(() => { if (!stepped && (fresh = q.length)) me.at = document.timeline.currentTime; });
  Object.defineProperty(w, K, { configurable: true, value: me });
  setTimeout(() => w[K] === me && !me.resting && me.release(), 10000); // whoever asked may be gone
  return 1; })()
