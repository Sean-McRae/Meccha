// Evaluated in the page's own world only for the moment of a picture; release() leaves no trace.
(() => { const K = Symbol.for('meccha.hold'), w = window; if (w[K]) return 2; if (document.hidden) return 0;
  const own = Object.getOwnPropertyDescriptors(w), C = w.cancelAnimationFrame;
  let R = w.requestAnimationFrame, q = [], id = 2 ** 40, let_go, fresh = 0, stepped = false;
  w.requestAnimationFrame = (f) => { q.push([++id, f]); return id; };
  w.cancelAnimationFrame = (i) => { const n = q.length; q = q.filter((x) => x[0] !== i); if (n === q.length) C.call(w, i); };
  const real = (f) => R.call(w, f), run = (t) => { const l = q; q = []; for (const [, f] of l) { try { f(t); } catch (e) { w.reportError(e); } } };
  const me = {
    waiting: () => q.length,
    // What is laid around the page's own drawing now has to be there when the hold is gone.
    under: (lay) => { R = lay(R); own.requestAnimationFrame = { ...own.requestAnimationFrame, value: R }; },
    // A frame already on its way when the hold came is the first of the `n`, drawn by now or not.
    step: (n) => new Promise((ok) => { const done = (x) => { if (soon) me.ease(); ok(x); }, soon = let_go; clearTimeout(let_go); let_go = 0; if (n && fresh && !me.resting) n--; fresh = 0; stepped = true; let first = !q.length; const go = () => real((t) => { if (n-- > 0) { if (!first) run(t); first = false; go(); } else done(q.length); }); go(); }),
    // Soon, unless it is put to rest before that.
    ease: () => { let_go = setTimeout(() => w[K] === me && !me.resting && me.release(), 200); },
    release: () => { Object.defineProperty(w, 'requestAnimationFrame', own.requestAnimationFrame); Object.defineProperty(w, 'cancelAnimationFrame', own.cancelAnimationFrame);
      delete w[K]; const l = q; q = []; for (const [, f] of l) real(f); } };
  real(() => { if (!stepped) fresh = q.length; });
  Object.defineProperty(w, K, { configurable: true, value: me });
  setTimeout(() => w[K] === me && !me.resting && me.release(), 10000); // whoever asked may be gone
  return 1; })()
