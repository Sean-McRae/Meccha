// A page at rest, played on its own clock: in steps of the same length, however long one takes to draw. What nobody looks at need not be drawn.
(() => { const w = window, D = Symbol.for('meccha.drive'), L = Symbol.for('meccha.timers'), h = w[Symbol.for('meccha.hold')], t = w[Symbol.for('meccha.time')];
  if (w[D]) return true;
  if (!h || !h.resting || !t || t.at === null) return false;
  const EACH = 1000 / 30, real = t.now, undo = [], put = (o, k, v) => { const was = Object.getOwnPropertyDescriptor(o, k); Object.defineProperty(o, k, { ...was, value: v }); undo.push(() => { if (o[k] === v) Object.defineProperty(o, k, was); }); };
  let goal = t.at, ahead = 0, asked = 0; t.played = true;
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
  // One that began since the last step is at its start; one the page's style halts stands.
  const films = new Set(), stood = new WeakMap(), halted = (a) => { if (!w.CSSAnimation || !(a instanceof CSSAnimation) || !a.effect || !a.effect.target) return false;
    const c = getComputedStyle(a.effect.target, a.effect.pseudoElement), all = c.animationPlayState.split(', '), n = c.animationName.split(', ').indexOf(a.animationName); return all[Math.max(0, n) % all.length] === 'paused'; };
  const roll = (ms) => { for (const a of document.getAnimations()) { if (a.timeline !== document.timeline) continue;
    if (!films.has(a)) { if (a.playState !== 'running') { stood.set(a, a.currentTime || 0); continue; } const at = !ms ? a.currentTime || 0 : stood.get(a) || 0; films.add(a); a.pause(); a.currentTime = at; }
    if (a.playState !== 'paused') { films.delete(a); continue; }
    if (halted(a)) continue;
    const at = (a.currentTime || 0) + ms * a.playbackRate, end = a.effect ? a.effect.getComputedTiming().endTime : 0; if (at >= end || at < 0) { films.delete(a); a.finish(); } else a.currentTime = at; } };
  roll(0);
  // What is drawn on the card. In a step nobody looks at, a drawing is left out if its target is drawn anew in every frame and no later frame needs it:
  // `idle`. What a frame reads of an earlier one is needed, and so is what that is made from. A target made from something left out is `foul` until it
  // is drawn anew; that the picture itself is so is said. What is read back between two steps (`own` is not set) was asked by us, and sees a whole one.
  let skip = false, own = false, all = '', builds = false, idle = new Set(), drew = null, doubt = false, last = [];
  const units = new WeakMap(), ever = new WeakSet(), foul = new WeakSet(), shown = new WeakSet(), madeOf = new WeakMap(), seen = { wrote: new Set(), early: new Set(), wiped: new Set() };
  const on = (g, where) => { const b = g.getParameter(where === g.READ_FRAMEBUFFER ? g.READ_FRAMEBUFFER_BINDING : g.FRAMEBUFFER_BINDING); if (!b) return [g.canvas];
    const its = []; for (let i = 0; i < 4; i++) { let o = null; try { if (g.getFramebufferAttachmentParameter(where, g.COLOR_ATTACHMENT0 + i, g.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) !== g.NONE) o = g.getFramebufferAttachmentParameter(where, g.COLOR_ATTACHMENT0 + i, g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME); } catch (e) { /* no such place */ } if (!o) break; its.push(o); }
    try { if (g.getFramebufferAttachmentParameter(where, g.DEPTH_ATTACHMENT, g.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) !== g.NONE) its.push(g.getFramebufferAttachmentParameter(where, g.DEPTH_ATTACHMENT, g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME)); } catch (e) { /* none */ }
    return its; };
  const takes = (g) => { const p = g.getParameter(g.CURRENT_PROGRAM), its = []; if (!p) return its; let u = units.get(p);
    if (!u) { u = []; for (let i = 0, n = g.getProgramParameter(p, g.ACTIVE_UNIFORMS); i < n; i++) { const x = g.getActiveUniform(p, i), kind = { [g.SAMPLER_2D]: g.TEXTURE_BINDING_2D, [g.SAMPLER_CUBE]: g.TEXTURE_BINDING_CUBE_MAP, [g.SAMPLER_3D]: g.TEXTURE_BINDING_3D, [g.SAMPLER_2D_ARRAY]: g.TEXTURE_BINDING_2D_ARRAY, [g.SAMPLER_2D_SHADOW]: g.TEXTURE_BINDING_2D }[x.type]; if (!kind || x.type === undefined) continue;
      for (let j = 0; j < x.size; j++) { const at = g.getUniformLocation(p, x.name.replace(/\[0\]$/, `[${j}]`)); if (at) u.push([g.getUniform(p, at), kind]); } } units.set(p, u); }
    const was = g.getParameter(g.ACTIVE_TEXTURE); for (const [n, kind] of u) { g.activeTexture(g.TEXTURE0 + n); const o = g.getParameter(kind); if (o) its.push(o); } g.activeTexture(was); return its; };
  const into = (g, target) => { const o = g.getParameter({ [g.TEXTURE_2D]: g.TEXTURE_BINDING_2D, [g.TEXTURE_3D]: g.TEXTURE_BINDING_3D, [g.TEXTURE_2D_ARRAY]: g.TEXTURE_BINDING_2D_ARRAY }[target] || g.TEXTURE_BINDING_CUBE_MAP); return o ? [o] : []; };
  // `outs` is made from `ins`, on top of what was there (`over`) or not. Whether that is left out.
  const made = (g, ins, outs, over) => { drew = g; shown.add(g.canvas); const out = skip && !all && outs.length > 0 && outs.every((o) => idle.has(o));
    for (const o of ins) if (!seen.wrote.has(o)) seen.early.add(o); const bad = out || ins.some((o) => foul.has(o));
    for (const o of outs) { const first = !seen.wrote.has(o), stays = first && over && !seen.wiped.has(o); if (stays) seen.early.add(o); if (first && !stays) foul.delete(o); if (bad) foul.add(o);
      let f = madeOf.get(o); if (!f) madeOf.set(o, f = new Set()); for (const i of ins) f.add(i); seen.wrote.add(o); ever.add(o); }
    return out; };
  const target = (g) => on(g, g.DRAW_FRAMEBUFFER ?? g.FRAMEBUFFER), source = (g) => on(g, g.READ_FRAMEBUFFER ?? g.FRAMEBUFFER);
  const HOW = {
    draw: (g) => { if (g.RASTERIZER_DISCARD && g.isEnabled(g.RASTERIZER_DISCARD)) { all ||= 'the card computes its movement'; return false; }
      const outs = target(g), kept = outs[0] !== g.canvas || (g.getContextAttributes() || {}).preserveDrawingBuffer; return made(g, takes(g), outs, kept && (g.isEnabled(g.BLEND) || g.isEnabled(g.SCISSOR_TEST) || g.isEnabled(g.DEPTH_TEST))); },
    wipe: (g) => { const outs = target(g), part = g.isEnabled(g.SCISSOR_TEST); if (!part) for (const o of outs) seen.wiped.add(o); return made(g, [], outs, part); },
    copy: (g, a) => made(g, source(g), into(g, a[0]), true),
    blit: (g) => made(g, source(g), target(g), false),
    // Of a picture that was drawn; one that was handed over needs them now.
    mips: (g, a) => { const o = into(g, a[0])[0]; return skip && !all && !!o && idle.has(o); },
  };
  const NAMES = { drawArrays: 'draw', drawElements: 'draw', drawArraysInstanced: 'draw', drawElementsInstanced: 'draw', drawRangeElements: 'draw', clear: 'wipe', clearBufferfv: 'wipe', clearBufferiv: 'wipe', clearBufferuiv: 'wipe', clearBufferfi: 'wipe', blitFramebuffer: 'blit', copyTexImage2D: 'copy', copyTexSubImage2D: 'copy', copyTexSubImage3D: 'copy', generateMipmap: 'mips' };
  const BACK = 'the page reads its own picture back', tells = (o, k, why, when) => { const f = o && o[k]; if (f) put(o, k, function (...a) { if (own && when(this, a)) all ||= why; return f.apply(this, a); }); }, ofCard = (o, a) => a.some((x) => x && typeof x === 'object' && shown.has(x));
  for (const P of ['WebGLRenderingContext', 'WebGL2RenderingContext'].map((k) => w[k] && w[k].prototype)) { if (!P) continue;
    for (const [k, how] of Object.entries(NAMES)) { const f = P[k]; if (f) put(P, k, function (...a) { if (!HOW[how](this, a)) return f.apply(this, a); }); }
    for (const k of ['uniform1i', 'uniform1iv']) { const f = P[k]; put(P, k, function (...a) { units.delete(this.getParameter(this.CURRENT_PROGRAM)); return f.apply(this, a); }); }
    tells(P, 'readPixels', BACK, () => true); tells(P, 'beginQuery', 'the page asks the card what it drew', () => true); tells(P, 'beginTransformFeedback', 'the card computes its movement', () => true);
    tells(P, 'texImage2D', BACK, ofCard); tells(P, 'texSubImage2D', BACK, ofCard); }
  tells(w.CanvasRenderingContext2D && CanvasRenderingContext2D.prototype, 'drawImage', BACK, ofCard); tells(w, 'createImageBitmap', BACK, ofCard);
  for (const k of ['toDataURL', 'toBlob', 'captureStream']) tells(HTMLCanvasElement.prototype, k, BACK, (o) => shown.has(o));
  // A frame is over: what of it does a later one need?
  const judge = () => { last.push({ wrote: seen.wrote, early: seen.early }); if (last.length > 4) last.shift(); seen.wrote = new Set(); seen.early = new Set(); seen.wiped = new Set();
    const need = new Set(last.flatMap((f) => [...f.early]).filter((o) => ever.has(o))); if ([...need].some((o) => last.filter((f) => f.wrote.has(o)).length > 1)) builds = true;
    for (const o of need) for (const i of madeOf.get(o) || []) need.add(i);
    idle = new Set(last.length < 4 ? [] : [...last[3].wrote].filter((o) => !need.has(o) && last.every((f) => f.wrote.has(o)))); };
  const turn = new MessageChannel(), turns = []; turn.port1.onmessage = () => turns.shift()(); const breath = () => new Promise((r) => { turns.push(r); turn.port2.postMessage(0); });
  let drawn = 0, steps = 0; const from = goal;
  const step = async (whole) => { goal += EACH; asked = 0; roll(EACH); own = true; await due(); t.at = Math.max(goal, t.at); goal = t.at; ahead = 0;
    skip = !(whole || all) && last.length > 3; const full = !skip; drew = null; h.run(t.at - t.gone); skip = own = false; if (full || all) drawn++; steps++;
    if (full && drew) doubt = foul.has(drew.canvas); judge(); if (drew) drew.getError(); await breath(); };
  Object.defineProperty(w, D, { configurable: true, value: {
    // On by `ms`, or as far as `most` real ms last; with `whole`, every step is drawn, with `last`, the last one.
    go: async (ms, whole, ends, most) => { const until = goal + ms - EACH / 2, end = real() + most; while (w[D] && goal < until && real() < end) await step(whole || (ends && goal + EACH >= until)); return [(goal - from) / 1000, Math.max(0, until - goal > 0 ? until - goal + EACH / 2 : 0), steps, drawn, all || (builds ? 'each frame builds on the one before' : ''), !!all, doubt]; },
    end: () => { for (const u of undo.reverse()) u(); delete t.ask; delete w[D]; for (const a of films) if (a.playState === 'paused' && !halted(a)) a.play();
      w.setTimeout = T.set; w.setInterval = T.every; for (const x of timers) T.to.set(x.id, x.every ? T.every.call(w, x.f, x.every, ...x.a) : T.set.call(w, (...a) => { T.to.delete(x.id); run(x.f, a); }, Math.max(0, x.at - t.at), ...x.a));
      w.clearTimeout = w.clearInterval = (i) => { const n = T.to.get(i); T.to.delete(i); T.clear.call(w, n ?? i); };
      // It stands from here on, not since it was laid to rest.
      const n = real(); t.gone += n - t.at; t.at = t.last = n; return true; } } });
  return true; })()
