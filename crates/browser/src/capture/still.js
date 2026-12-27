// Runs before anything of the page, only in the copy a held moment is taken from: its clock stands until it is driven, and chance repeats.
(() => {
  const w = window, K = Symbol.for('meccha.still'), wait = w.setTimeout.bind(w), D = w.Date, real = () => D.now(), own = new Set();
  let start = real(), now = 0, id = 1, frames = [], timers = [], busy = 0, skip = false, driven = false, drew = new Set();
  const born = new Map(), run = (f, ...a) => { try { typeof f === 'function' ? f(...a) : (0, w.eval)(f); } catch (e) { w.reportError(e); } };
  // Code that asks again and again waits for the clock: for it, by the count of its questions, it goes on.
  let asked = 0, ahead = 0, counts = false;
  const clock = () => { if (!counts) { counts = true; wait(() => { asked = 0; counts = false; }, 0); } if (++asked > 100) ahead += 0.1; return now + ahead; };
  class Held extends D { constructor(...a) { a.length ? super(...a) : super(Held.now()); } static now() { return Math.floor(start + clock()); } }
  w.Date = new Proxy(Held, { apply: () => new Held().toString() });
  performance.now = clock;
  w.requestAnimationFrame = (f) => { frames.push([++id, f]); return id; };
  w.cancelAnimationFrame = (i) => { frames = frames.filter((x) => x[0] !== i); };
  const timer = (every) => (f, ms, ...a) => { ms = Math.max(+ms || 0, every ? 1 : 0); timers.push({ id: ++id, at: now + ms, every: every && ms, f, a }); return id; };
  w.setTimeout = timer(false); w.setInterval = timer(true);
  w.clearTimeout = w.clearInterval = (i) => { timers = timers.filter((t) => t.id !== i); };
  let seed = 1;
  Math.random = () => { let t = seed = (seed + 0x6D2B79F5) | 0; t = Math.imul(t ^ (t >>> 15), 1 | t); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  // What is on its way is waited for. Nothing is sent from a copy.
  const until = (p) => { busy++; const done = () => { busy--; }; Promise.resolve(p).then(done, done); return p; };
  const asks = (method) => /^(get|head)$/i.test(method || 'get');
  const wrap = (o, k, before) => { const f = o && o[k]; if (f) o[k] = function (...a) { if (before && !before(...a)) return Promise.reject(new TypeError('not sent from a copy')); return until(f.apply(this, a)); }; };
  wrap(w, 'fetch', (r, o) => asks((o && o.method) || (r && r.method)) || !own.add('sending'));
  wrap(w, 'createImageBitmap'); wrap(w.GPU && GPU.prototype, 'requestAdapter'); wrap(w.GPUAdapter && GPUAdapter.prototype, 'requestDevice');
  w.alert = w.print = () => {}; w.confirm = () => false; w.prompt = () => null;
  if (navigator.sendBeacon) navigator.sendBeacon = () => true;
  const X = XMLHttpRequest.prototype, opens = X.open, sends = X.send;
  X.open = function (m, ...a) { if (!asks(m)) { own.add('sending'); throw new TypeError('not sent from a copy'); } return opens.call(this, m, ...a); };
  X.send = function (...a) { busy++; this.addEventListener('loadend', () => { busy--; }, { once: true }); return sends.apply(this, a); };
  const src = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'src');
  Object.defineProperty(HTMLImageElement.prototype, 'src', { ...src, set(v) {
    if (this.loading === 'lazy') return src.set.call(this, v);
    let open = true; busy++; const done = () => { if (open) busy--; open = false; };
    this.addEventListener('load', done, { once: true }); this.addEventListener('error', done, { once: true }); src.set.call(this, v); } });
  // What has a time of its own and tells the page of it. It needs a while to start, longer than the way to the moment may take.
  let begun = -Infinity; const START = 500;
  for (const k of ['Worker', 'WebSocket', 'EventSource']) if (w[k]) w[k] = new Proxy(w[k], { construct(t, a, n) { const o = Reflect.construct(t, a, n); begun = real(); o.addEventListener('message', () => { if (driven) own.add(k); }); return o; } });
  const play = HTMLMediaElement.prototype.play; HTMLMediaElement.prototype.play = function () { if (this.localName === 'video') own.add('video'); return play.call(this); };
  // On the way to the moment what goes straight to the screen is not drawn; what a page draws for itself is.
  const get = HTMLCanvasElement.prototype.getContext, seen = new WeakSet();
  HTMLCanvasElement.prototype.getContext = function (kind, o) {
    const g = get.call(this, kind, o);
    if (!g || !/webgl/.test(kind) || seen.has(g)) return g;
    seen.add(g); let into = null; const bind = g.bindFramebuffer, kept = o && o.preserveDrawingBuffer;
    g.bindFramebuffer = (t, b) => { if (t !== g.READ_FRAMEBUFFER) into = b; return bind.call(g, t, b); };
    for (const k of ['drawArrays', 'drawElements', 'drawArraysInstanced', 'drawElementsInstanced', 'drawRangeElements']) {
      const f = g[k]; if (f) g[k] = (...a) => { if (skip && !into && !kept) return; drew.add(g); f.apply(g, a); };
    }
    return g;
  };
  const due = () => { for (let n = 0; n < 1000; n++) {
    const t = timers.filter((t) => t.at <= now).sort((a, b) => a.at - b.at || a.id - b.id)[0]; if (!t) return;
    if (t.every) t.at = Math.max(t.at + t.every, now - 1000); else timers = timers.filter((x) => x !== t);
    run(t.f, ...t.a); } };
  const calm = async (most) => { const end = real() + most; let quiet = 0; while (quiet < 6 && real() < end) { due(); await new Promise((r) => wait(r, 8)); quiet = busy || document.readyState !== 'complete' ? 0 : quiet + 1; } return quiet >= 6; };
  const films = () => { for (const a of document.getAnimations()) {
    if (!born.has(a)) { born.set(a, driven ? now : 0); a.pause(); }
    const t = now - born.get(a), end = a.effect ? a.effect.getComputedTiming().endTime : 0; if (t >= end) a.finish(); else a.currentTime = t; } };
  const inner = () => { const all = []; for (let i = 0; i < w.frames.length; i++) { try { if (w.frames[i][K]) all.push(w.frames[i][K]); } catch (e) { own.add('frame'); } } return all; };
  // One picture further, to `t`.
  const tick = (t, unseen) => { ahead = Math.max(0, now + ahead - t); asked = 0; now = t; skip = unseen; films(); due(); const l = frames; frames = []; for (const [, f] of l) run(f, now); skip = false; for (const f of inner()) f.tick(t, unseen); };
  // Lets what is due in the page happen, without the pause a timer makes.
  const turn = new MessageChannel(), turns = []; turn.port1.onmessage = () => turns.shift()();
  const step = async (t, unseen) => { tick(t, unseen); await new Promise((r) => { turns.push(r); turn.port2.postMessage(0); }); if (busy) await calm(2000); };
  const cost = async (t) => { drew.clear(); const t0 = real(); await step(t, true); for (const g of drew) { try { g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, new Uint8Array(4)); } catch (e) { /* lost */ } } return real() - t0; };
  const FIRST = 3, EACH = 1000 / 30;
  Object.defineProperty(w, K, { value: { tick,
    ready: async (date, most) => { start = date; const ok = await calm(most); inner(); driven = true; return ok; },
    // To `t` in steps of `each`, else in as many as three seconds are enough for on the way to `whole`; with `last`, what is on screen is drawn.
    go: async (t, each, whole, last) => {
      let spent = 0;
      for (let n = 0; now + EACH < t && n < FIRST && now < FIRST * EACH; n++) { const c = await cost(now + EACH); if (n) spent = Math.max(spent, c); }
      each = each || Math.max(EACH, whole * spent / 3000);
      while (now + each < t) await step(now + each, true);
      if (last) { await step(t, false); if (busy) await calm(2000); inner(); }
      return each; },
    own: async () => { while (!own.size && real() - begun < START) await new Promise((r) => wait(r, 8)); return [...own]; } } });
})();
