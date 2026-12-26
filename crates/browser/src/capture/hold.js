// Evaluated in the page's own world only for the moment of a picture; release() leaves no trace.
(() => { const K = Symbol.for('meccha.hold'), w = window; if (w[K]) return 1; if (document.hidden) return 0;
  const own = Object.getOwnPropertyDescriptors(w), R = w.requestAnimationFrame, C = w.cancelAnimationFrame;
  let q = [], id = 2 ** 40;
  w.requestAnimationFrame = (f) => { q.push([++id, f]); return id; };
  w.cancelAnimationFrame = (i) => { const n = q.length; q = q.filter((x) => x[0] !== i); if (n === q.length) C.call(w, i); };
  const real = (f) => R.call(w, f), run = (t) => { const l = q; q = []; for (const [, f] of l) { try { f(t); } catch (e) { w.reportError(e); } } };
  Object.defineProperty(w, K, { configurable: true, value: {
    waiting: () => q.length,
    step: (n) => new Promise((done) => { const go = () => real((t) => { if (n-- > 0) { run(t); go(); } else done(q.length); }); go(); }),
    release: () => { Object.defineProperty(w, 'requestAnimationFrame', own.requestAnimationFrame); Object.defineProperty(w, 'cancelAnimationFrame', own.cancelAnimationFrame);
      delete w[K]; const l = q; q = []; for (const [, f] of l) real(f); } } });
  setTimeout(() => w[K] && !w[K].resting && w[K].release(), 10000); // whoever asked may be gone
  return 1; })()
