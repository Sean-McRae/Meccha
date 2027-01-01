// The picture itself: where the camera stands, what is under the pointer,
// which names have room, and when there is anything to draw at all. At rest,
// or while nobody sees it, nothing runs.
import { h } from '../ui/dom.js';
import { isCalm } from '../theme.js';
import { painter, POINT, LINE, LINK, FOCAL } from './draw.js';
import { aroundCore, hull, inLobes, LOBES, LOBE_ORDER, sizeFor } from './brain.js';
import { begin, physics, sphere, radial } from './layout.js';
import { isBroken, isPlace, mergedFrom, nameOf, near } from './model.js';

const EASE = 0.2; // how much of the way a value goes in one frame
const FOOT = 60; // px at the bottom that the tools stand on
const FIRST = 40; // ms of physics before the first picture

function colorOf(probe, value) {
  probe.fillStyle = '#000';
  probe.fillStyle = value.trim() || '#888';
  probe.clearRect(0, 0, 1, 1);
  probe.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = probe.getImageData(0, 0, 1, 1).data;
  return [r / 255, g / 255, b / 255, a / 255];
}

/**
 * stage({ onpick(node | null), onhover(node | null) }) → { el, show(model), leave(set), choose(node), … }
 */
export function stage({ onpick, onhover, label }) {
  const names = h('canvas.mem-names', { 'aria-hidden': 'true' });
  const el = h('div.mem-stage', { tabindex: '0', role: 'img', 'aria-label': label });
  const fresh = () => h('canvas.mem-canvas', { 'aria-hidden': 'true' });
  const ready = () => wake();
  let pen = painter(fresh, { ready, lost: () => { pen.canvas.remove(); pen = painter(fresh, { ready, lost: () => {} }); el.prepend(pen.canvas); Object.assign(pen.canvas, { width: names.width, height: names.height }); wake(); } });
  el.append(pen.canvas, names);
  const text = names.getContext('2d');
  const probe = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d', { willReadFrequently: true });

  let model = { nodes: [], links: [], groups: [], byId: new Map() };
  let kind = 'brain'; // brain | space | flat | sphere | radial
  let pos = new Float32Array(0);
  let goal = null; // where a chosen layout wants them
  let vis = new Float32Array(0); // how much each is there: 1, or faint
  let want = new Float32Array(0);
  let screen = new Float32Array(0); // x, y, radius, depth
  let order = new Int32Array(0); // from far to near
  let chain = order;
  let deep = new Float32Array(0); // how much of its colour the distance leaves
  let points = new Float32Array(0);
  let lines = new Float32Array(0);
  let leave = null; // Set of nodes a search left
  let chosen = null;
  let hover = null;
  let born = new Map(); // node → when it came, for a short ring
  let width = 0;
  let height = 0;
  let dpr = 1;
  let frame = 0;
  let paused = true;
  let theme = null;
  let turning = true; // slowly, while nobody points at it
  let over = false; // the pointer is on it
  let shape = null; // the skin of the brain, once it is made
  let skinned = 0; // how much of it is to be seen
  let sparks = []; // what was remembered last
  let spin = 0;
  const cam = { yaw: 0.5, pitch: 0.24, zoom: 1, x: 0, y: 0, z: 0 };
  const to = { ...cam };
  const stats = { frames: 0, ms: 0, worst: 0, first: 0 };
  let asked = 0;

  const flat = () => kind === 'flat' || kind === 'radial';
  const moves = () => kind === 'space' || kind === 'flat';

  // ── Physics, beside the window where that is possible ──
  let worker = null;
  let own = null; // the same in the window, in slices
  let run = 0;
  let settling = false;
  try {
    worker = new Worker(new URL('./layout-worker.js', import.meta.url), { type: 'module' });
    worker.onmessage = ({ data }) => {
      if (data.hull) { shape = data.hull; return wake(); }
      if (data.run !== run || !moves()) return undefined;
      settling = data.moving;
      goal = data.positions;
      if (isCalm() && settling) return undefined;
      if (follows && !drag) fit();
      wake();
      return undefined;
    };
    worker.postMessage({ hull: true });
    worker.onerror = (ev) => {
      ev.preventDefault();
      worker = null;
      shape = shape || hull();
      if (moves() && model.nodes.length) start(false);
    };
  } catch {
    worker = null;
    shape = hull();
  }
  const groupAt = () => Uint8Array.from(model.nodes, (n) => Math.max(0, model.groups.findIndex((g) => g.id === n.group)));
  const across = (l) => l.from.island !== l.to.island;
  const input = () => ({
    count: model.nodes.length,
    groups: Uint16Array.from(model.nodes, (n) => n.island),
    rings: model.rings,
    links: Uint32Array.from(model.links.flatMap((l) => [l.from.at, l.to.at])),
    strength: Float32Array.from(model.links, (l) => (model.rings ? 0.5 : across(l) ? 0.04 : l.loose ? 0.25 : l.kind === 'folder' ? 0.12 : 1)),
    sizes: Float32Array.from(model.nodes, (n) => n.size),
    flat: kind === 'flat',
  });

  /** Let the layout begin; `known`: from where they stand now. */
  function start(known) {
    run += 1;
    own = null;
    if (worker) worker.postMessage({ stop: true });
    const all = input();
    const n = all.count;
    if (!moves()) {
      const hub = chosen ? chosen.at : model.nodes.reduce((best, node) => (node.links.length > model.nodes[best].links.length ? node.at : best), 0);
      const firm = model.links.filter((l) => !l.loose);
      const lobes = () => {
        const order = model.islands.map((g, i) => [g, i]).sort((a, b) => b[0].count - a[0].count).map(([, i]) => i);
        return model.islands.map((g, i) => LOBES[g.tone] || LOBE_ORDER[order.indexOf(i)] || [Math.cos(i * 2.4) * 0.7, -0.25 + Math.sin(i * 1.7) * 0.3, 0.28]);
      };
      goal = kind === 'brain' ? (model.shares ? aroundCore({ ...all, shares: model.shares }) : inLobes({ ...all, lobes: lobes() })) : kind === 'sphere' ? sphere(all) : radial({ ...all, links: Uint32Array.from(firm.flatMap((l) => [l.from.at, l.to.at])), centre: hub });
      settling = false;
      if (!known || isCalm()) pos = Float32Array.from(goal);
      return wake();
    }
    const sim = physics({ ...all, positions: known ? pos : begin(all) });
    if (known) sim.heat(0.4);
    // Small ones are done before anybody sees them.
    const until = performance.now() + (known ? 6 : FIRST);
    let going = true;
    while (going && performance.now() < until) going = sim.step() > 0;
    goal = Float32Array.from(sim.positions);
    if (!known || isCalm()) pos = Float32Array.from(goal);
    settling = going;
    if (going && worker) worker.postMessage({ run, start: { ...all, positions: goal }, heat: 0.5 });
    else if (going) own = sim;
    if (!going && n) own = null;
    wake();
    return undefined;
  }

  // ── Camera ──
  let follows = true; // the picture grows with the layout until the person moves it
  /** So that these are all in sight. */
  function fit(nodes = null, now = false) {
    follows = !nodes;
    if (kind === 'brain' && !nodes && !(leave && leave.size)) {
      // The whole of it, with room around it for the names.
      const S = sizeFor(model.nodes.length);
      Object.assign(to, { x: 0, y: 0.05 * S, z: 0, zoom: Math.min(width / dpr / 2 / (S * (model.shares && model.shares.some((s) => s > 1) ? 1.4 : 1.24)), (height / dpr - FOOT) / 2 / (S * 0.96)) });
      if (now) Object.assign(cam, to);
      wake();
      return;
    }
    const list = nodes || (leave && leave.size ? [...leave] : model.nodes);
    const from = goal && goal.length === pos.length ? goal : pos;
    if (!list.length || !width) return;
    // The middle between the outermost, but for a few that stand far off.
    const cut = list.length > 60 ? Math.floor(list.length * 0.004) : 0;
    const mid = [0, 1, 2].map((d) => { const v = list.map((n) => from[n.at * 3 + d]).sort((a, b) => a - b); return (v[cut] + v[v.length - 1 - cut]) / 2; });
    const away = list.map((n) => Math.hypot(...mid.map((m, d) => from[n.at * 3 + d] - m))).sort((a, b) => a - b);
    // What is near the eye looks larger.
    const radius = Math.max(60, away[away.length - 1 - cut] * (flat() || model.rings ? 1 : 1.12) + 26);
    [to.x, to.y, to.z] = mid;
    to.zoom = Math.min(kind === 'brain' ? 1.9 : 2.6, (Math.min(width / dpr, height / dpr - FOOT) / 2 - 22) / radius);
    if (now) Object.assign(cam, to);
    wake();
  }

  /** The one place where space becomes pixels: picture, names and pointer agree. */
  function project() {
    const cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw), cp = Math.cos(cam.pitch), sp = Math.sin(cam.pitch);
    const mx = width / 2, my = (height - FOOT * dpr) / 2;
    const level = flat();
    for (let i = 0; i < model.nodes.length; i += 1) {
      let x = pos[i * 3] - cam.x, y = pos[i * 3 + 1] - cam.y, z = pos[i * 3 + 2] - cam.z;
      let s = cam.zoom * dpr;
      if (!level) {
        const rx = x * cy + z * sy, rz = z * cy - x * sy;
        x = rx;
        z = rz * cp + y * sp;
        y = y * cp - rz * sp;
        // The far side recedes in proportion to what is in sight, near or far.
        s *= FOCAL / Math.max(200, FOCAL + z * Math.min(1.6, cam.zoom + 0.35));
      } else z = 0;
      const k = i * 4;
      screen[k] = mx + x * s;
      screen[k + 1] = my + y * s;
      screen[k + 2] = Math.max(1.5 * dpr, Math.min(26 * dpr, 4.3 * grain * model.nodes[i].size * (0.35 * dpr + s * 0.72)));
      screen[k + 3] = z;
    }
  }

  // ── What stands out ──
  function weigh() {
    const around = chosen ? near(chosen, 1, true) : hover ? near(hover, 1, true) : null;
    for (const n of model.nodes) {
      const left = !leave || leave.has(n);
      let w = left ? 1 : 0.07;
      if (around && !around.has(n)) w = Math.min(w, chosen ? 0.16 : 0.42);
      if (n === chosen || n === hover) w = 1;
      want[n.at] = w;
    }
  }

  function readTheme() {
    const css = getComputedStyle(el);
    const read = (name) => colorOf(probe, css.getPropertyValue(name));
    theme = { tones: model.groups.map((g) => read(`--mem-${g.tone}`)), line: read('--mem-line'), chosen: read('--text'), warn: read('--warn'), goal: read('--mem-goal'), hull: read('--mem-hull'), against: read('--mem-dead'), css: model.islands.map((g) => css.getPropertyValue(g.tone ? `--mem-${g.tone}` : '--text').trim()), accent: read('--accent'), bg: css.getPropertyValue('--bg').trim(), text: css.getPropertyValue('--text').trim(), quiet: css.getPropertyValue('--text-2').trim(), font: css.fontFamily };
  }

  /** The farthest first, in one pass: a full sort for every picture would cost more than the drawing. */
  const STEPS = 512;
  const heads = new Int32Array(STEPS);
  function sortByDepth(n, reach) {
    heads.fill(-1);
    for (let i = 0; i < n; i += 1) {
      const step = Math.min(STEPS - 1, Math.max(0, Math.floor(((screen[i * 4 + 3] / reach + 1) / 2) * STEPS)));
      chain[i] = heads[step];
      heads[step] = i;
    }
    let at = 0;
    for (let step = STEPS - 1; step >= 0; step -= 1) for (let i = heads[step]; i >= 0; i = chain[i]) { order[at] = i; at += 1; }
  }

  /** The skin as the camera has it, bright where something was just remembered. */
  function skinNow(now) {
    const S = sizeFor(model.nodes.length);
    const spark = new Float32Array(24);
    sparks.slice(0, 6).forEach((node, i) => {
      const age = born.has(node) ? (now - born.get(node)) / 1400 : 1;
      spark.set([pos[node.at * 3] / S, pos[node.at * 3 + 1] / S, pos[node.at * 3 + 2] / S, (age < 1 ? 1.4 - age : 0.4) * vis[node.at]], i * 4);
    });
    return { shape, color: [theme.hull[0], theme.hull[1], theme.hull[2], theme.hull[3] * skinned], fire: theme.accent, sparks: spark, ...lensNow() };
  }

  function paint() {
    const n = model.nodes.length;
    let reach = 1;
    for (let i = 0; i < n; i += 1) reach = Math.max(reach, Math.abs(screen[i * 4 + 3]));
    sortByDepth(n, reach);
    const level = flat();
    for (let i = 0; i < n; i += 1) deep[i] = level ? 1 : 0.74 - (0.26 * screen[i * 4 + 3]) / reach;
    const toneOf = (i) => (model.nodes[i].group === 'goal' ? theme.goal : theme.tones[groupIndex[i]] || theme.line);
    let k = 0;
    let count = 0;
    const main = chosen || hover;
    const mainAt = main ? main.at : -1;
    // The more there are, the thinner each: together they still show which islands belong together.
    const firm = 0.35 + 0.65 * Math.max(0.2, Math.min(1, 500 / Math.max(1, model.links.length)));
    const wide = Math.max(0.12, Math.min(0.6, 260 / Math.max(1, model.links.length)));
    const base = theme.line[3];
    const bends = model.links.length > 3000 ? 5 : 9;
    const S = sizeFor(n);
    const cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw), cp = Math.cos(cam.pitch), sp = Math.sin(cam.pitch);
    const recede = Math.min(1.6, cam.zoom + 0.35), halfWide = width / 2, halfHigh = (height - FOOT * dpr) / 2;
    const line = (x, y, color, alpha, along) => {
      lines[k] = x; lines[k + 1] = y; lines[k + 2] = color[0]; lines[k + 3] = color[1]; lines[k + 4] = color[2]; lines[k + 5] = alpha; lines[k + 6] = along;
      k += LINE;
    };
    // Only what hangs on the chosen one is worked out here where the card does the rest.
    const byCard = pen.kind === 'webgl';
    for (const link of byCard ? (main ? main.links : []) : model.links) {
      const a = link.from.at, b = link.to.at;
      const own = a === mainAt || b === mainAt;
      const seen = Math.min(vis[a], vis[b]);
      const broken = !!model.rings && isBroken(link);
      const alpha = own ? 0.85 : ((base * (link.from.island === link.to.island ? firm : wide) * seen * seen * (deep[a] + deep[b])) / 2) * (link.loose ? 0.55 : 1);
      if (alpha < 0.008) continue;
      const color = broken ? theme.warn : link.kind === 'speaks against' ? theme.against : own ? toneOf(a === mainAt ? b : a) : theme.line;
      const ax = screen[a * 4], ay = screen[a * 4 + 1], bx = screen[b * 4], by = screen[b * 4 + 1];
      const dash = link.loose || broken;
      if (kind === 'brain' && !model.rings && link.from.island !== link.to.island) {
        // From lobe to lobe as a fibre, by way of the core.
        let mx = (pos[a * 3] + pos[b * 3]) * 0.21 - cam.x, my = (pos[a * 3 + 1] + pos[b * 3 + 1]) * 0.21 - 0.06 * S - cam.y;
        const mz = (pos[a * 3 + 2] + pos[b * 3 + 2]) * 0.21 - cam.z;
        const rz = mz * cy - mx * sy;
        const s = (cam.zoom * dpr * FOCAL) / Math.max(200, FOCAL + (rz * cp + my * sp) * recede);
        mx = halfWide + (mx * cy + mz * sy) * s;
        my = halfHigh + (my * cp - rz * sp) * s;
        const parts = own ? 12 : bends;
        let px = ax, py = ay, gone = 0;
        for (let i = 1; i <= parts; i += 1) {
          const t = i / parts, u = 1 - t;
          const qx = u * u * ax + 2 * u * t * mx + t * t * bx, qy = u * u * ay + 2 * u * t * my + t * t * by;
          const next = dash ? gone + Math.hypot(qx - px, qy - py) / dpr : 0;
          line(px, py, color, alpha, dash ? gone : -1);
          line(qx, qy, color, alpha, dash ? next : -1);
          px = qx; py = qy; gone = next;
          count += 1;
        }
        continue;
      }
      line(ax, ay, color, alpha, dash ? 0 : -1);
      line(bx, by, color, alpha, dash ? Math.hypot(bx - ax, by - ay) / dpr : -1);
      count += 1;
    }
    let c = 0;
    const point = (x, y, size, color, a, hollow) => {
      const p = c * POINT;
      points[p] = x; points[p + 1] = y; points[p + 2] = size;
      points[p + 3] = color[0]; points[p + 4] = color[1]; points[p + 5] = color[2]; points[p + 6] = a; points[p + 7] = hollow;
      c += 1;
    };
    const now = performance.now();
    for (let at = 0; at < n; at += 1) {
      const i = order[at];
      const node = model.nodes[i];
      const x = screen[i * 4], y = screen[i * 4 + 1], size = screen[i * 4 + 2];
      // What fell is faded, and what is doubtful is only half there, with a ring.
      const a = vis[i] * deep[i] * (node.state === 'refuted' ? 0.5 : model.rings && node.doubtful ? 0.45 : 1);
      if (node === chosen) point(x, y, size + 6 * dpr, theme.chosen, 0.9, 1);
      if (node.doubtful && node.state !== 'refuted' && vis[i] > 0.3) point(x, y, size + 3 * dpr, theme.warn, 0.85 * vis[i], 1);
      if (born.size && born.has(node)) {
        const age = (now - born.get(node)) / 1400;
        if (age < 1) point(x, y, size + (4 + age * 22) * dpr, theme.accent, (1 - age) * 0.8, 1);
        else born.delete(node);
      }
      point(x, y, size * (isPlace(node) && node.group !== 'goal' ? 0.82 : 1), toneOf(i), Math.min(1, a), node.gone ? 1 : 0);
    }
    pen.paint({ width, height, points, pointCount: c, lines, lineCount: count, skin: skinned > 0.01 && shape ? skinNow(now) : null, web: byCard ? webNow(reach, mainAt, bends) : null });
  }

  let web = null; // the links as the card keeps them, until the memory, the layout or the theme is another
  let places = new Float32Array(0);
  function webNow(reach, skip, bends) {
    const n = model.nodes.length;
    if (!web) {
      const count = Math.max(1, model.links.length);
      const [firm, wide] = [0.35 + 0.65 * Math.max(0.2, Math.min(1, 500 / count)), Math.max(0.12, Math.min(0.6, 260 / count))];
      web = new Float32Array(model.links.length * LINK);
      model.links.forEach((link, i) => {
        const broken = !!model.rings && isBroken(link);
        const color = broken ? theme.warn : link.kind === 'speaks against' ? theme.against : theme.line;
        const together = link.from.island === link.to.island;
        web.set([link.from.at, link.to.at, color[0], color[1], color[2], theme.line[3] * (together ? firm : wide) * (link.loose ? 0.55 : 1), kind === 'brain' && !model.rings && !together ? 1 : 0, link.loose || broken ? 1 : 0], i * LINK);
      });
    }
    const size = Math.max(1, Math.ceil(n / 1024)) * 4096;
    if (places.length !== size) places = new Float32Array(size);
    for (let i = 0; i < n; i += 1) { places[i * 4] = pos[i * 3]; places[i * 4 + 1] = pos[i * 3 + 1]; places[i * 4 + 2] = pos[i * 3 + 2]; places[i * 4 + 3] = vis[i]; }
    return { links: web, nodes: places, ...lensNow(), reach, skip, bends: kind === 'brain' && !model.rings ? bends : 1, low: -0.06 * sizeFor(n), level: flat(), dpr };
  }
  /** The camera, as the card takes it. */
  const lensNow = () => ({ turn: [Math.cos(cam.yaw), Math.sin(cam.yaw), Math.cos(cam.pitch), Math.sin(cam.pitch)], mid: [cam.x, cam.y, cam.z], lens: [sizeFor(model.nodes.length), cam.zoom * dpr, Math.min(1.6, cam.zoom + 0.35)], centre: [width / 2, (height - FOOT * dpr) / 2] });
  let groupIndex = new Uint8Array(0);
  const homes = new Map(); // where each lobe's name stood, at a zoom of 1
  let grain = 1; // of many, each is drawn smaller
  let heavy = []; // the weightiest first, for the names

  /**
   * Names. Of many: each island's once in its colour, a few of the weightiest,
   * and those near enough to read. A name has its own ground, so that no line
   * runs through it, and stands where no stone is; without such a place it is
   * left out, and comes with the pointer.
   */
  function write() {
    text.clearRect(0, 0, width, height);
    text.textBaseline = 'middle';
    const main = chosen || hover;
    const close = main ? near(main, 1, true) : new Set();
    const found = leave && leave.size < 60 ? leave : new Set();
    const few = model.nodes.length <= 60;
    const inside = (n) => { const x = screen[n.at * 4], y = screen[n.at * 4 + 1]; return x > 0 && y > 0 && x < width && y < height; };
    // Which spots have a stone, in squares of CELL pixels.
    const CELL = 5 * dpr;
    const across2 = Math.ceil(width / CELL) + 1;
    const down = Math.ceil(height / CELL) + 1;
    const stones = new Uint8Array(across2 * down);
    const mark = (x0, y0, x1, y1, value) => {
      for (let y = Math.max(0, Math.floor(y0 / CELL)); y <= Math.min(down - 1, Math.floor(y1 / CELL)); y += 1) for (let x = Math.max(0, Math.floor(x0 / CELL)); x <= Math.min(across2 - 1, Math.floor(x1 / CELL)); x += 1) stones[y * across2 + x] = value;
    };
    const covered = (x0, y0, x1, y1) => {
      let sum = 0;
      for (let y = Math.max(0, Math.floor(y0 / CELL)); y <= Math.min(down - 1, Math.floor(y1 / CELL)); y += 1) for (let x = Math.max(0, Math.floor(x0 / CELL)); x <= Math.min(across2 - 1, Math.floor(x1 / CELL)); x += 1) sum += stones[y * across2 + x] === 2 ? 1000 : stones[y * across2 + x];
      return sum;
    };
    for (const n of model.nodes) if (vis[n.at] > 0.3) {
      const k = n.at * 4, r = screen[k + 2] * 0.85;
      mark(screen[k] - r, screen[k + 1] - r, screen[k] + r, screen[k + 1] + r, 1);
    }
    // Half as wide as the brain stands there at this height: about an oval, seen from this side.
    const reach = sizeFor(model.nodes.length) * cam.zoom * dpr;
    const [middleX, middleY] = [width / 2 - cam.x * cam.zoom * dpr, (height - FOOT * dpr) / 2];
    const inBrain = (x, y, w) => {
      const half = reach * Math.hypot(1.14 * Math.cos(cam.yaw), 0.86 * Math.sin(cam.yaw)) * Math.sqrt(Math.max(0, 1 - ((y - middleY) / (reach * 0.95)) ** 2));
      return x >= middleX - half && x + w <= middleX + half;
    };
    /** Put `words` at the first of `tries` that is free, or with `must` at the least covered. */
    const put = (words, font, size, color, alpha, tries, must, within) => {
      text.font = font;
      const w = text.measureText(words).width;
      const [px, py] = [5 * dpr, size * 0.75];
      let best = null;
      for (const [x, y] of tries(w)) {
        if (x < px || x + w > width - px || y < py || y > height - py || within && !inBrain(x, y, w)) continue;
        const on = covered(x - px, y - py, x + w + px, y + py);
        if (on < (must ? 1000 : 1) && (!best || on < best.on)) best = { x, y, on };
        if (best && !best.on) break;
      }
      if (!best) return false;
      mark(best.x - px, best.y - py, best.x + w + px, best.y + py, 2);
      text.globalAlpha = 0.84;
      text.fillStyle = theme.bg;
      text.beginPath();
      text.roundRect(best.x - px, best.y - py, w + px * 2, py * 2, 4 * dpr);
      text.fill();
      text.globalAlpha = alpha;
      text.fillStyle = color;
      text.fillText(words, best.x, best.y);
      return best;
    };
    const small = 12 * dpr;
    const beside = (n, far) => (w) => {
      const k = n.at * 4;
      const [x, y] = [screen[k], screen[k + 1]];
      const out = [];
      for (const more of [0, 14 * dpr, 30 * dpr]) {
        const r = screen[k + 2] + far + more;
        const at = [];
        at.push([x + r, y], [x - r - w, y], [x - w / 2, y + r + small * 0.6], [x - w / 2, y - r - small * 0.6], [x + r * 0.7, y + r * 0.8], [x + r * 0.7, y - r * 0.8], [x - r * 0.7 - w, y + r * 0.8], [x - r * 0.7 - w, y - r * 0.8]);
        // In the brain toward the middle first, so that no name covers its edge.
        if (kind === 'brain' && !model.rings) at.sort((a, b) => Math.abs(a[0] + w / 2 - width / 2) - Math.abs(b[0] + w / 2 - width / 2));
        out.push(...at);
      }
      return out;
    };
    const name = (n, most, must = false) => {
      const strong = n === chosen || n === hover || n.group === 'goal';
      const words = [nameOf(n, most), mergedFrom(n)].filter(Boolean).join(', ');
      return !!words && put(words, `${strong ? 600 : 450} ${small}px ${theme.font}`, small, strong ? theme.text : theme.quiet, Math.min(1, vis[n.at] + 0.1), beside(n, (n === chosen ? 13 : 8) * dpr), must, !must && few && kind === 'brain' && !model.rings);
    };
    // The goal in full, over the middle of everything.
    const goal = model.rings && model.byId.get('goal');
    if (goal) {
      const lines = [''];
      for (const word of nameOf(goal, 140).split(' ')) {
        if (`${lines[lines.length - 1]} ${word}`.length > 30) lines.push(word);
        else lines[lines.length - 1] = `${lines[lines.length - 1]} ${word}`.trim();
      }
      const [x, y] = [screen[goal.at * 4], screen[goal.at * 4 + 1] + screen[goal.at * 4 + 2] + 16 * dpr];
      text.font = `600 ${13 * dpr}px ${theme.font}`;
      const half = Math.max(...lines.map((line) => text.measureText(line).width)) / 2 + 6 * dpr;
      const [top, bottom] = [y - 10 * dpr, y + ((lines.length - 1) * 18 + 10) * dpr];
      mark(x - half, top, x + half, bottom, 2);
      text.globalAlpha = 0.84 * vis[goal.at];
      text.fillStyle = theme.bg;
      text.beginPath();
      text.roundRect(x - half, top, half * 2, bottom - top, 5 * dpr);
      text.fill();
      text.globalAlpha = vis[goal.at];
      text.fillStyle = theme.text;
      text.textAlign = 'center';
      lines.forEach((line, i) => text.fillText(line, x, y + i * 18 * dpr));
      text.textAlign = 'left';
    }
    for (const n of new Set([chosen, hover])) if (n && n !== goal && inside(n)) name(n, 60, true);
    if (!chosen && (kind === 'brain' ? !model.rings : !few && moves())) {
      const boxes = model.islands.map(() => [Infinity, Infinity, -Infinity, -Infinity, 0, 0, 0]);
      for (const n of model.nodes) if (vis[n.at] > 0.3) {
        const b = boxes[n.island];
        const x = screen[n.at * 4], y = screen[n.at * 4 + 1];
        if (x < b[0]) b[0] = x;
        if (y < b[1]) b[1] = y;
        if (x > b[2]) b[2] = x;
        if (y > b[3]) b[3] = y;
        b[4] += 1; b[5] += x; b[6] += y;
      }
      const big = 14 * dpr;
      model.islands.map((g, i) => [g, boxes[i], theme.css[i]]).filter(([g, b]) => g.label && b[4]).sort((a, b) => b[1][4] - a[1][4]).forEach(([g, b, color]) => {
        const middle = b[5] / b[4];
        let center = null;
        const stands = put(g.label, `650 ${big}px ${theme.font}`, big, color, 1, (w) => {
          const out = [];
          if (kind === 'brain') {
            // From the middle of its lobe to the nearest free place, outward rather than inward.
            const [gx, gy] = [middle, b[6] / b[4]];
            // Where it stood in the last picture, as long as that is free: a name must not jump about.
            // Only a place that is much nearer is better.
            let home = homes.get(g.label);
            const far = home ? Math.hypot((home[0] + w / 2 / cam.zoom) * cam.zoom, home[1] * cam.zoom) : 0;
            const stay = () => { out.push([gx + home[0] * cam.zoom, gy + home[1] * cam.zoom]); home = null; };
            center = [gx, gy];
            // Of a few stones the name may stand on the inner side too, rather than far off.
            const sides = b[4] <= 3 ? [0, 0.4, -0.4, 0.8, -0.8, 1.2, -1.2, 1.7, -1.7, 2.4, -2.4, 3.1] : [0, 0.4, -0.4, 0.8, -0.8, 1.2, -1.2, 1.7, -1.7];
            const out0 = Math.atan2(gy - (height - FOOT * dpr) / 2, gx - width / 2);
            for (let more = 10; more < 460; more += 12) for (const side of sides) {
              if (home && (more + 60) * dpr > far) stay();
              const [ux, uy] = [Math.cos(out0 + side), Math.sin(out0 + side)];
              const reach = more * (1 - Math.abs(side) * 0.12) * dpr;
              out.push([gx + ux * reach - w * (0.5 - ux * 0.5), gy + uy * reach]);
            }
            if (home) stay();
            return out;
          }
          for (const more of [16, 30, 2, -14, -40, -80]) for (const side of [0, -0.3, 0.3]) out.push([middle - w / 2 + side * w, b[1] - more * dpr], [middle - w / 2 + side * w, b[3] + more * dpr]);
          out.push([middle - w / 2, (b[1] + b[3]) / 2]);
          return out;
        }, true);
        if (center && stands) homes.set(g.label, [(stands.x - center[0]) / cam.zoom, (stands.y - center[1]) / cam.zoom]);
      });
    }
    const byWeight = (list) => list.filter((n) => n !== goal && n !== chosen && n !== hover && want[n.at] > 0.3 && inside(n)).sort((a, b) => screen[b.at * 4 + 2] - screen[a.at * 4 + 2]);
    if (few) for (const n of byWeight([...model.nodes])) name(n, 38);
    else if (main) for (const n of byWeight([...close])) name(n, 30);
    if (few || chosen) { text.globalAlpha = 1; return; }
    for (const n of byWeight([...found])) name(n, 30);
    if (!leave) for (const n of byWeight([...heavy]).slice(0, 7)) name(n, 28);
    // Near enough to read: as many as find a place.
    const readable = byWeight(model.nodes.filter((n) => screen[n.at * 4 + 2] > 11 * dpr && !isPlace(n)));
    if (cam.zoom > 1.5) for (const n of readable.slice(0, 120)) name(n, 30);
    text.globalAlpha = 1;
  }

  // ── Frames, only while something changes ──
  function draw(at) {
    frame = 0;
    if (paused || !width) return;
    const began = performance.now();
    const calm = isCalm();
    let busy = false;
    if (own) {
      const until = began + 6;
      let going = true;
      while (going && performance.now() < until) going = own.step() > 0;
      goal = own.positions;
      settling = going;
      if (!going) { goal = Float32Array.from(own.positions); own = null; }
      if (follows && !drag) fit();
      busy = true;
    }
    if (goal && goal.length === pos.length && !(calm && settling)) {
      let off = 0;
      const e = calm ? 1 : settling ? 0.35 : EASE;
      for (let i = 0; i < pos.length; i += 1) {
        const d = goal[i] - pos[i];
        off = Math.max(off, Math.abs(d));
        pos[i] += d * e;
      }
      if (off > 0.05) busy = true;
      else pos.set(goal);
    }
    const turns = turning && !flat() && !calm && !drag && !over && !chosen && document.hasFocus();
    if (turns) to.yaw += 0.0024;
    const skin = kind !== 'brain' || !shape ? 0 : chosen ? 0.34 : leave ? 0.6 : 1;
    if (Math.abs(skin - skinned) < 0.01 || calm) skinned = skin;
    else { skinned += (skin - skinned) * 0.09; busy = true; }
    if (spin && !drag) {
      to.yaw += spin;
      spin = Math.abs(spin) < 0.0004 ? 0 : spin * 0.94;
      busy = true;
    }
    for (const key of Object.keys(cam)) {
      const d = to[key] - cam[key];
      const small = key === 'zoom' ? 1e-4 : key === 'yaw' || key === 'pitch' ? 1e-4 : 0.02;
      if (Math.abs(d) < small || calm) cam[key] = to[key];
      else { cam[key] += d * (drag ? 0.55 : EASE); busy = true; }
    }
    for (let i = 0; i < vis.length; i += 1) {
      const d = want[i] - vis[i];
      if (Math.abs(d) < 0.01 || calm) vis[i] = want[i];
      else { vis[i] += d * 0.28; busy = true; }
    }
    if (!theme) { readTheme(); web = null; }
    project();
    paint();
    write();
    if (!stats.first && asked) stats.first = performance.now() - asked;
    const ms = performance.now() - began;
    stats.frames += 1;
    stats.ms += ms;
    stats.worst = Math.max(stats.worst, ms);
    if (busy || born.size || settling && !worker || turns) wake();
    return at;
  }
  function wake() {
    if (!frame && !paused) frame = requestAnimationFrame(draw);
  }

  function measure() {
    const box = el.getBoundingClientRect();
    dpr = window.devicePixelRatio || 1;
    const [w, t] = [Math.round(box.width * dpr), Math.round(box.height * dpr)];
    if (!w || !t || (w === width && t === height && pen.canvas.width === w)) return;
    const was = width;
    [width, height] = [w, t];
    for (const canvas of [pen.canvas, names]) Object.assign(canvas, { width, height });
    if (!was) fit(null, true);
    wake();
  }
  const watch = new ResizeObserver(measure);
  watch.observe(el);

  // ── The pointer ──
  let drag = null;
  const under = (ev) => {
    const box = el.getBoundingClientRect();
    const x = (ev.clientX - box.left) * dpr, y = (ev.clientY - box.top) * dpr;
    let best = null;
    let score = Infinity;
    for (const n of model.nodes) {
      if (want[n.at] < 0.12) continue;
      const k = n.at * 4;
      const d = Math.hypot(screen[k] - x, screen[k + 1] - y) - screen[k + 2];
      if (d > 7 * dpr) continue;
      const s = Math.max(0, d) + screen[k + 3] * 0.004 - (want[n.at] > 0.5 ? 3 : 0);
      if (s < score) [best, score] = [n, s];
    }
    return best;
  };
  const point = (node) => {
    if (node === hover) return;
    hover = node;
    el.style.cursor = node ? 'pointer' : '';
    weigh();
    wake();
    onhover?.(node);
  };
  el.addEventListener('pointerdown', (ev) => {
    if (ev.button > 1) return;
    el.setPointerCapture(ev.pointerId);
    drag = { x: ev.clientX, y: ev.clientY, far: 0, node: ev.button === 0 ? under(ev) : null, slide: flat() || ev.shiftKey || ev.button === 1, at: performance.now(), dx: 0 };
    spin = 0;
    if (ev.button === 0 && !drag.node) follows = follows && !flat();
  });
  el.addEventListener('pointermove', (ev) => {
    if (!drag) return point(under(ev));
    const dx = ev.clientX - drag.x, dy = ev.clientY - drag.y;
    Object.assign(drag, { x: ev.clientX, y: ev.clientY, dx, far: drag.far + Math.abs(dx) + Math.abs(dy) });
    if (drag.far < 4) return undefined;
    if (drag.node && moves()) {
      follows = false;
      // Across the screen, at the depth where it stands.
      const i = drag.node.at * 3;
      const s = cam.zoom;
      const [ux, uy] = [dx / s, dy / s];
      const cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw), sp = Math.sin(cam.pitch), cp = Math.cos(cam.pitch);
      const add = flat() ? [ux, uy, 0] : [ux * cy + uy * sp * sy, uy * cp, ux * sy - uy * sp * cy];
      for (let d = 0; d < 3; d += 1) pos[i + d] += add[d];
      if (goal) for (let d = 0; d < 3; d += 1) goal[i + d] = pos[i + d];
      const pin = [drag.node.at, pos[i], pos[i + 1], pos[i + 2]];
      if (worker) {
        if (!drag.held) worker.postMessage({ run: ++run, start: { ...input(), positions: goal || pos }, heat: 0.3 });
        worker.postMessage({ run, pin, heat: 0.18 });
      } else {
        own = own || physics({ ...input(), positions: pos });
        own.heat(0.18);
        own.pin(...pin);
      }
      drag.held = true;
    } else if (drag.slide || (drag.node && moves())) { follows = false; slide(-dx / cam.zoom, -dy / cam.zoom); } else {
      to.yaw -= dx * 0.0062;
      to.pitch = Math.max(-1.45, Math.min(1.45, to.pitch + dy * 0.0062));
    }
    wake();
    return undefined;
  });
  function slide(x, y) {
    if (flat()) { to.x += x; to.y += y; return; }
    const cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw), sp = Math.sin(cam.pitch), cp = Math.cos(cam.pitch);
    to.x += x * cy + y * sp * sy;
    to.y += y * cp;
    to.z += x * sy - y * sp * cy;
  }
  const drop = (ev) => {
    if (!drag) return;
    const was = drag;
    drag = null;
    if (was.held) {
      if (worker) worker.postMessage({ run, free: true });
      else own?.free();
    }
    if (was.far < 4 && ev.type === 'pointerup') onpick(was.node);
    else if (!was.node && !was.slide && !isCalm() && Math.abs(was.dx) > 3) spin = Math.max(-0.05, Math.min(0.05, -was.dx * 0.0025));
    wake();
  };
  el.addEventListener('pointerup', drop);
  el.addEventListener('pointercancel', drop);
  el.addEventListener('pointerenter', () => { over = true; });
  el.addEventListener('pointerleave', () => { over = false; if (!drag) point(null); wake(); });
  window.addEventListener('focus', wake);
  el.addEventListener('dblclick', (ev) => {
    const node = under(ev);
    if (node) focusOn(node);
    else fit();
  });
  el.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    const box = el.getBoundingClientRect();
    const by = Math.exp(-Math.max(-120, Math.min(120, ev.deltaY)) * (ev.ctrlKey ? 0.006 : 0.0016));
    const next = Math.max(0.12, Math.min(9, to.zoom * by));
    // What is under the pointer stays there.
    const x = ev.clientX - box.left - box.width / 2, y = ev.clientY - box.top - (box.height - FOOT) / 2;
    slide(x / to.zoom - x / next, y / to.zoom - y / next);
    to.zoom = next;
    follows = false;
    wake();
  }, { passive: false });
  el.addEventListener('keydown', (ev) => {
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    const turn = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[ev.key];
    if (turn && (flat() || ev.shiftKey)) slide((turn[0] * 60) / cam.zoom, (turn[1] * 60) / cam.zoom);
    else if (turn) {
      to.yaw += turn[0] * 0.22;
      to.pitch = Math.max(-1.45, Math.min(1.45, to.pitch + turn[1] * 0.18));
    } else if (ev.key === '+' || ev.key === '=') to.zoom = Math.min(9, to.zoom * 1.25);
    else if (ev.key === '-') to.zoom = Math.max(0.12, to.zoom / 1.25);
    else if (ev.key === '0') fit();
    else return;
    if (ev.key !== '0' && !(turn && !flat())) follows = false;
    ev.preventDefault();
    wake();
  });

  function focusOn(node) {
    const around = [...near(node, 1)];
    fit(around.length > 1 ? around : [node]);
    if (around.length < 3) to.zoom = Math.min(to.zoom, 2.2);
  }

  return {
    el,
    stats,
    get drawnWith() { return pen.kind; },
    get layout() { return kind; },
    get resting() { return !frame; },
    /** Another answer: what is known stays where it is, what is new comes beside what it hangs on. */
    show(next, { keep = false } = {}) {
      const before = keep ? new Map(model.nodes.map((n) => [n.id, [...pos.subarray(n.at * 3, n.at * 3 + 3)]])) : new Map();
      model = next;
      web = null;
      asked = performance.now();
      stats.first = 0;
      const n = model.nodes.length;
      groupIndex = groupAt();
      grain = Math.max(0.58, Math.min(1.45, (400 / Math.max(1, n)) ** 0.2 * (n > 90 ? 0.9 : 0.8)));
      heavy = [...model.nodes].filter((node) => !isPlace(node)).sort((a, b) => b.size - a.size).slice(0, 160);
      [vis, want, screen] = [new Float32Array(n).fill(1), new Float32Array(n).fill(1), new Float32Array(n * 4)];
      points = new Float32Array((n * 4 + 8) * POINT); // each may have three rings
      // A fibre has several pieces.
      lines = new Float32Array((model.links.length * (model.links.length > 3000 ? 5 : 12) + 400) * 2 * LINE + model.links.length * 14);
      sparks = [...model.nodes].filter((node) => node.reach && Date.parse(node.updated || '') > Date.now() - 86400000).sort((a, b) => (a.updated < b.updated ? 1 : -1)).slice(0, 4);
      [order, chain, deep] = [new Int32Array(n), new Int32Array(n), new Float32Array(n)];
      theme = null;
      born = new Map();
      hover = null;
      chosen = chosen && model.byId.get(chosen.id) || null;
      const known = model.nodes.filter((node) => before.has(node.id)).length;
      if (keep && known > n / 2) {
        const base = begin(input());
        pos = new Float32Array(n * 3);
        for (const node of model.nodes) {
          const friend = node.links.map((l) => (l.from === node ? l.to : l.from)).find((o) => before.has(o.id));
          const at = before.get(node.id) || (friend && before.get(friend.id).map((v, d) => v + 14 * Math.sin(node.at * 7 + d * 2))) || base.subarray(node.at * 3, node.at * 3 + 3);
          pos.set(at, node.at * 3);
          if (!before.has(node.id) && !isCalm()) born.set(node, performance.now());
        }
        weigh();
        if (known !== n || known !== before.size) start(true);
        else goal = null;
      } else {
        // A brain is read from the front: its distances from the goal say something.
        Object.assign(to, kind === 'brain' ? { yaw: 0.42, pitch: 0.24 } : model.rings ? { yaw: 0.16, pitch: 0.12 } : { yaw: 0.5, pitch: 0.24 });
        start(false);
        weigh();
        fit(null, true);
        if (!isCalm() && !flat() && !model.rings && kind !== 'brain') spin = 0.012;
      }
      wake();
    },
    leave(set) { leave = set; weigh(); wake(); },
    choose(node, look = false) {
      chosen = node;
      weigh();
      if (node && look) focusOn(node);
      if (kind === 'radial' && node) start(true);
      wake();
    },
    arrange(next) {
      if (next === kind) return;
      homes.clear();
      kind = next;
      web = null;
      turning = kind === 'brain';
      if (turning) Object.assign(to, { yaw: 0.42, pitch: 0.24 });
      start(true);
      fit();
    },
    fit,
    zoom(by) { follows = false; to.zoom = Math.max(0.12, Math.min(9, to.zoom * by)); wake(); },
    turn(on) { turning = on; wake(); },
    get turning() { return turning; },
    recolor() { theme = null; wake(); },
    where(node) { const box = el.getBoundingClientRect(); return { x: box.left + screen[node.at * 4] / dpr, y: box.top + screen[node.at * 4 + 1] / dpr }; },
    /** Nobody sees it: nothing runs. */
    pause(on) {
      paused = on;
      if (on && frame) { cancelAnimationFrame(frame); frame = 0; }
      if (on && worker && settling) worker.postMessage({ stop: true });
      if (!on) { measure(); if (settling && moves() && model.nodes.length && goal) { if (worker) worker.postMessage({ run: ++run, start: { ...input(), positions: goal }, heat: 0.3 }); } wake(); }
    },
    end() {
      paused = true;
      cancelAnimationFrame(frame);
      watch.disconnect();
      window.removeEventListener('focus', wake);
      if (worker) worker.terminate();
      pen.end();
    },
  };
}
