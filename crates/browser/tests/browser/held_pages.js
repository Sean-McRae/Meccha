// A page in the model: its frames, timers and both its clocks, and everything that is done to it when it is held, put to rest, woken and let go,
// in every order up to `LEN`. Whatever came before, it draws once a frame, by one clock, and nothing of ours stays but that clock.
(async (HOLD, REST, LEN, ONE) => {
  const cut = (s) => s.replace(/^\/\/.*\n/, '').trim().replace(/;$/, '');
  const names = ['window', 'document', 'performance', 'setTimeout', 'clearTimeout'], make = (s) => new Function(...names, 'return ' + s);
  const hold = make(cut(HOLD)), rest = make('(' + cut(REST).replace(/^\s*HOLD\s*$/m, () => cut(HOLD) + ';') + ')');
  const K = Symbol.for('meccha.hold'), T = Symbol.for('meccha.time'), M = Symbol.for('meccha.moved');
  let now = 0, W, held = [];
  const world = () => {
    const x = { frames: [], timers: [], n: 0, video: false, hidden: false, bad: [], drawn: 0, last: [-1, -1] }, w = x.w = { reportError(e) { throw e; } };
    w.window = w; w.performance = { now: () => now };
    const put = (name, value) => Object.defineProperty(w, name, { value, writable: true, configurable: true, enumerable: true });
    // A frame asked for before the page ever rested knows nothing of the clock laid later: the one frame that may be off.
    put('requestAnimationFrame', (f) => { const early = !w[T]; x.frames.push([++x.n, (t) => { x.early = early && w[T]; f(t); x.early = false; }]); return x.n; });
    put('cancelAnimationFrame', (i) => { x.frames = x.frames.filter((q) => q[0] !== i); });
    x.native = [w.requestAnimationFrame, w.cancelAnimationFrame];
    x.args = [w, { get hidden() { return x.hidden; }, timeline: { get currentTime() { return now; } }, querySelectorAll: () => x.video ? [{ paused: false, ended: false }] : [] }, w.performance,
      (f, ms) => { x.timers.push([now + ms, f]); return x.timers.length; }, (i) => { if (x.timers[i - 1]) x.timers[i - 1][1] = null; }];
    x.page = (t) => {
      const p = w.performance.now(), [lt, lp] = x.last; x.drawn++;
      if (!x.early) {
        if (Math.abs(t - p) > 70) x.bad.push(`the clocks are apart by ${Math.round(t - p)}`);
        if (t < lt - 1 || p < lp - 1) x.bad.push(`time goes back by ${Math.round(Math.min(t - lt, p - lp))}`);
        x.last = [t, p];
      }
      x.h = w.requestAnimationFrame(x.page);
    };
    x.h = w.requestAnimationFrame(x.page);
    return x;
  };
  const time = async (ms, until) => {
    for (const end = now + ms; now < end && !(until && until());) {
      now += 16; const x = W;
      for (const t of x.timers.slice()) if (t[1] && t[0] <= now) { const f = t[1]; t[1] = null; f(); }
      if (!x.hidden) { const l = x.frames, at = now; x.frames = []; for (const [, f] of l) f(at); }
      for (let i = 0; i < 4; i++) await 0;
    }
  };
  const last = (what) => { const mine = held.pop(), k = W.w[K]; if (mine && k && !k.resting) k[what](); };
  const ops = {
    hold: () => { held.push(hold(...W.args) !== 2); }, release: () => last('release'), ease: () => last('ease'),
    step: async () => { const k = W.w[K]; if (k) { k.step(1); await time(80); } },
    rest: () => { rest(...W.args)(1); }, wake: () => { rest(...W.args)(0); }, time: () => time(400),
    restart: () => { W.w.cancelAnimationFrame(W.h); W.h = W.w.requestAnimationFrame(W.page); },
    video: () => { W.video = !W.video; }, hide: () => { W.hidden = !W.hidden; }, reload: () => { W = world(); },
  };
  const faults = {}; let orders = 0;
  const go = async (order) => {
    now = 1000; held = []; W = world(); await time(64);
    const resting = () => W.w[T] && W.w[T].at !== null;
    for (const o of order) {
      const x = W, was = resting(), drawn = x.drawn; await ops[o]();
      if (x === W && was && resting() && x.drawn > drawn + 1) x.bad.push('draws at rest');
    }
    // Woken, and whoever held it is gone: it goes on by itself.
    W.hidden = false; ops.wake(); await time(10400, () => !W.w[K]); await time(64);
    const drawn = W.drawn; await time(320); const more = W.drawn - drawn;
    if (more < 18) W.bad.push(`stands still: ${more} of 20`);
    if (more > 22) W.bad.push(`draws twice: ${more} for 20`);
    if (W.w[K]) W.bad.push('is still held');
    if (W.w[M] || W.w.cancelAnimationFrame !== W.native[1]) W.bad.push('something stays');
    if (!!W.w[T] === (W.w.requestAnimationFrame === W.native[0])) W.bad.push(W.w[T] ? 'its clock is lost' : 'something stays');
    orders++;
    for (const b of W.bad) { const kind = b.replace(/ -?\d.*/, ''); if (!(faults[kind] && faults[kind].seen.add(order.join(' ')))) faults[kind] = { seen: new Set([order.join(' ')]), first: `${order.join(' ')}: ${b}` }; }
  };
  const all = async (order, n) => { if (!n) return go(order); for (const o in ops) await all([...order, o], n - 1); };
  if (ONE) await go(ONE.split(' ')); else for (let n = 1; n <= LEN; n++) await all([], n);
  // One frame takes back another of the same moment.
  W = world(); held = []; let ran = 0; hold(...W.args); let b; W.w.requestAnimationFrame(() => W.w.cancelAnimationFrame(b)); b = W.w.requestAnimationFrame(() => ran++);
  W.w[K].step(1); await time(80); if (ran) faults['a frame taken back is drawn'] = { seen: new Set(['']), first: 'hold step' };
  return { orders, faults: Object.values(faults).map((f) => `${f.seen.size} x ${f.first}`) };
})
