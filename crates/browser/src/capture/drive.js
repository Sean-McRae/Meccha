// A page at rest, played on its own clock: in steps of the same length, however long one takes to draw. What nobody looks at need not be drawn.
(() => { const w = window, D = Symbol.for('meccha.drive'), L = Symbol.for('meccha.timers'), h = w[Symbol.for('meccha.hold')], t = w[Symbol.for('meccha.time')];
  if (w[D]) return true;
  if (!h || !h.resting || !t || t.at === null) return false;
  const EACH = 1000 / 30, real = t.now, undo = [], put = (o, k, v) => { const was = Object.getOwnPropertyDescriptor(o, k); Object.defineProperty(o, k, { ...was, value: v }); undo.push(() => { if (o[k] === v) Object.defineProperty(o, k, was); }); };
  let goal = t.at, ahead = 0, asked = 0;
  // Code that asks again and again waits for the clock: for it, by the count of its questions, it goes on.
  t.ask = () => { if (++asked > 100) ahead += 0.1; return t.at + ahead; };
  const Day = w.Date, day = Day.now() - t.at, today = () => Math.floor(day + t.ask());
  put(w, 'Date', new Proxy(Day, { construct: (o, a, n) => Reflect.construct(o, a.length ? a : [today()], n === w.Date ? o : n), apply: () => new Day(today()).toString(), get: (o, k) => k === 'now' ? today : Reflect.get(o, k) }));
  // Timers set from now on; what is left of them at the end goes on by the browser's.
  const T = w[L] || { to: new Map(), set: w.setTimeout, every: w.setInterval, clear: w.clearTimeout }; let timers = [], inside = false;
  if (!w[L]) Object.defineProperty(w, L, { value: T });
  const timer = (every) => (f, ms, ...a) => { const id = T.set.call(w, () => {}, 0); ms = Math.max(+ms || 0, every || inside ? 4 : 0); timers.push({ id, at: t.at + ms, every: every && ms, f, a }); return id; };
  const clear = (i) => { timers = timers.filter((x) => x.id !== i); const n = T.to.get(i); T.to.delete(i); T.clear.call(w, n ?? i); };
  w.setTimeout = timer(false); w.setInterval = timer(true); w.clearTimeout = w.clearInterval = clear;
  const run = (f, a) => { try { typeof f === 'function' ? f.apply(w, a) : (0, w.eval)(f); } catch (e) { w.reportError(e); } };
  const due = async () => { for (let n = 0; n < 2000; n++) { const x = timers.filter((x) => x.at <= goal).sort((a, b) => a.at - b.at || a.id - b.id)[0]; if (!x) return;
    t.at = Math.max(t.at, x.at); if (x.every) x.at += x.every; else timers = timers.filter((y) => y !== x); inside = true; run(x.f, x.a); inside = false; await null; } };
  // Animations of the page's style go by the same clock.
  const films = new Set(), roll = (ms) => { for (const a of document.getAnimations()) { if (a.timeline !== document.timeline) continue;
    if (!films.has(a)) { if (a.playState !== 'running') continue; films.add(a); a.pause(); }
    if (a.playState !== 'paused') { films.delete(a); continue; }
    const at = (a.currentTime || 0) + ms * a.playbackRate, end = a.effect ? a.effect.getComputedTiming().endTime : 0; if (at >= end || at < 0) { films.delete(a); a.finish(); } else a.currentTime = at; } };
  // What is drawn on the card. A frame that is not looked at is left out, unless the next one builds on it: something it reads was drawn in an earlier
  // frame and is drawn again and again, or is drawn over without being wiped.
  let skip = false, carries = '', young = 0, drew = null; const units = new WeakMap(), ever = new WeakSet(), shown = new WeakSet(), seen = { wrote: new Set(), early: new Set(), wiped: new Set() }, last = [];
  const on = (g, where) => { const b = g.getParameter(where === g.READ_FRAMEBUFFER ? g.READ_FRAMEBUFFER_BINDING : g.FRAMEBUFFER_BINDING); if (!b) return [g.canvas];
    const all = []; for (let i = 0; i < 4; i++) { let o = null; try { if (g.getFramebufferAttachmentParameter(where, g.COLOR_ATTACHMENT0 + i, g.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) !== g.NONE) o = g.getFramebufferAttachmentParameter(where, g.COLOR_ATTACHMENT0 + i, g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME); } catch (e) { /* no such place */ } if (!o) break; all.push(o); }
    try { if (g.getFramebufferAttachmentParameter(where, g.DEPTH_ATTACHMENT, g.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) !== g.NONE) all.push(g.getFramebufferAttachmentParameter(where, g.DEPTH_ATTACHMENT, g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME)); } catch (e) { /* none */ }
    return all; };
  const reads = (o) => { if (o && !seen.wrote.has(o)) seen.early.add(o); };
  const writes = (o) => { if (!ever.has(o)) { ever.add(o); young = 4; skip = false; } seen.wrote.add(o); };
  const takes = (g) => { const p = g.getParameter(g.CURRENT_PROGRAM); if (!p) return; let u = units.get(p);
    if (!u) { u = []; for (let i = 0, n = g.getProgramParameter(p, g.ACTIVE_UNIFORMS); i < n; i++) { const x = g.getActiveUniform(p, i), kind = { [g.SAMPLER_2D]: g.TEXTURE_BINDING_2D, [g.SAMPLER_CUBE]: g.TEXTURE_BINDING_CUBE_MAP, [g.SAMPLER_3D]: g.TEXTURE_BINDING_3D, [g.SAMPLER_2D_ARRAY]: g.TEXTURE_BINDING_2D_ARRAY, [g.SAMPLER_2D_SHADOW]: g.TEXTURE_BINDING_2D }[x.type]; if (!kind || x.type === undefined) continue;
      for (let j = 0; j < x.size; j++) { const at = g.getUniformLocation(p, x.name.replace(/\[0\]$/, `[${j}]`)); if (at) u.push([g.getUniform(p, at), kind]); } } units.set(p, u); }
    const was = g.getParameter(g.ACTIVE_TEXTURE); for (const [n, kind] of u) { g.activeTexture(g.TEXTURE0 + n); reads(g.getParameter(kind)); } g.activeTexture(was); };
  const look = (g) => { drew = g; shown.add(g.canvas); };
  const HOW = {
    draw: (g) => { look(g); takes(g); const blind = g.isEnabled(g.RASTERIZER_DISCARD ?? 0x8C89) && !!g.RASTERIZER_DISCARD; if (blind) { carries ||= 'the card computes its movement'; return; }
      const layered = g.isEnabled(g.BLEND) || g.isEnabled(g.SCISSOR_TEST), kept = (g.getContextAttributes() || {}).preserveDrawingBuffer;
      for (const o of on(g, g.DRAW_FRAMEBUFFER ?? g.FRAMEBUFFER)) { if (layered && !seen.wiped.has(o) && !seen.wrote.has(o) && (o !== g.canvas || kept)) seen.early.add(o); writes(o); } },
    wipe: (g) => { look(g); if (!g.isEnabled(g.SCISSOR_TEST)) for (const o of on(g, g.DRAW_FRAMEBUFFER ?? g.FRAMEBUFFER)) { seen.wiped.add(o); writes(o); } },
    copy: (g) => { look(g); for (const o of on(g, g.READ_FRAMEBUFFER ?? g.FRAMEBUFFER)) reads(o); },
    blit: (g) => { HOW.copy(g); for (const o of on(g, g.DRAW_FRAMEBUFFER)) writes(o); },
    mips: () => {},
  };
  const NAMES = { drawArrays: 'draw', drawElements: 'draw', drawArraysInstanced: 'draw', drawElementsInstanced: 'draw', drawRangeElements: 'draw', clear: 'wipe', clearBufferfv: 'wipe', clearBufferiv: 'wipe', clearBufferuiv: 'wipe', clearBufferfi: 'wipe', blitFramebuffer: 'blit', copyTexImage2D: 'copy', copyTexSubImage2D: 'copy', copyTexSubImage3D: 'copy', generateMipmap: 'mips' };
  for (const P of ['WebGLRenderingContext', 'WebGL2RenderingContext'].map((k) => w[k] && w[k].prototype)) { if (!P) continue;
    for (const [k, how] of Object.entries(NAMES)) { const f = P[k]; if (f) put(P, k, function (...a) { HOW[how](this); if (!skip) return f.apply(this, a); }); }
    const one = P.uniform1i, many = P.uniform1iv, pixels = P.readPixels, ends = P.beginTransformFeedback;
    put(P, 'uniform1i', function (...a) { units.delete(this.getParameter(this.CURRENT_PROGRAM)); return one.apply(this, a); });
    put(P, 'uniform1iv', function (...a) { units.delete(this.getParameter(this.CURRENT_PROGRAM)); return many.apply(this, a); });
    put(P, 'readPixels', function (...a) { carries ||= 'the page reads its own picture back'; return pixels.apply(this, a); });
    if (ends) put(P, 'beginTransformFeedback', function (...a) { carries ||= 'the card computes its movement'; return ends.apply(this, a); }); }
  const C = w.CanvasRenderingContext2D && CanvasRenderingContext2D.prototype, image = C && C.drawImage;
  if (C) put(C, 'drawImage', function (s, ...a) { if (shown.has(s)) carries ||= 'the page reads its own picture back'; return image.call(this, s, ...a); });
  // A frame is over: does one of the last few build on an earlier one?
  const judge = () => { last.push({ wrote: seen.wrote, early: seen.early }); if (last.length > 4) last.shift(); seen.wrote = new Set(); seen.early = new Set(); seen.wiped = new Set();
    const all = new Set(last.flatMap((f) => [...f.wrote])); if (!carries && last.some((f) => [...f.early].some((o) => all.has(o)))) carries = 'each frame builds on the one before'; };
  const turn = new MessageChannel(), turns = []; turn.port1.onmessage = () => turns.shift()(); const breath = () => new Promise((r) => { turns.push(r); turn.port2.postMessage(0); });
  young = 4; let drawn = 0, steps = 0; const from = goal;
  const step = async (whole) => { goal += EACH; asked = 0; roll(EACH); await due(); t.at = Math.max(goal, t.at); goal = t.at; ahead = 0;
    skip = !(whole || carries || young > 0); if (young > 0) young--; const full = !skip; drew = null; h.run(t.at - t.gone); if (full || !skip) drawn++; skip = false; steps++; judge();
    if (full && drew) drew.getError(); await breath(); };
  Object.defineProperty(w, D, { configurable: true, value: {
    // On by `ms`, or as far as `most` real ms last; with `whole`, every step is drawn, with `last`, the last one.
    go: async (ms, whole, last, most) => { const until = goal + ms - EACH / 2, end = real() + most; while (goal < until && real() < end) await step(whole || (last && goal + EACH >= until)); return [(goal - from) / 1000, Math.max(0, until - goal > 0 ? until - goal + EACH / 2 : 0), steps, drawn, carries]; },
    end: () => { for (const u of undo.reverse()) u(); delete t.ask; delete w[D]; for (const a of films) if (a.playState === 'paused') a.play();
      w.setTimeout = T.set; w.setInterval = T.every; for (const x of timers) T.to.set(x.id, x.every ? T.every.call(w, x.f, x.every, ...x.a) : T.set.call(w, (...a) => { T.to.delete(x.id); run(x.f, a); }, Math.max(0, x.at - t.at), ...x.a));
      w.clearTimeout = w.clearInterval = (i) => { const n = T.to.get(i); T.to.delete(i); T.clear.call(w, n ?? i); }; return true; } } });
  return true; })()
