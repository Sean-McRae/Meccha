// A brain, from a formula: two halves with the cleft between them, the lobe
// at the temple, the cerebellum, the stem, and folds. Its skin as triangles
// and lines, and places in it for as many entries as there are. No DOM here.
//
// Coordinates as the picture has them: x from the forehead (−) to the back,
// y from the crown (−) down, z from half to half; about 1 from the middle to
// the forehead.

const { hypot, abs, max, min, sin, cos, sqrt } = Math;
const smooth = (a, b, v) => { const t = max(0, min(1, (v - a) / (b - a))); return t * t * (3 - 2 * t); };
/** Two shapes as one, with a soft seam `k` wide. */
const join = (a, b, k) => { const h = max(k - abs(a - b), 0) / k; return min(a, b) - h * h * k * 0.25; };
/** How far from an ellipsoid; less than 0 inside. */
function egg(x, y, z, cx, cy, cz, rx, ry, rz) {
  const px = x - cx, py = y - cy, pz = z - cz;
  const a = hypot(px / rx, py / ry, pz / rz);
  const b = hypot(px / (rx * rx), py / (ry * ry), pz / (rz * rz));
  return b < 1e-6 ? -min(rx, ry, rz) : (a * (a - 1)) / b;
}

// Waves of one length in many directions: where their sum is zero runs a
// winding line that never crosses itself, as the furrows of a brain do.
const WAVES = Array.from({ length: 18 }, (_, i) => {
  const y = 1 - (2 * (i + 0.5)) / 18, r = sqrt(1 - y * y), a = i * 2.39996;
  return [cos(a) * r * 21, y * 21, sin(a) * r * 21, i * i * 1.7];
});
function furrow(x, y, z) {
  let sum = 0;
  // A little stretched from top to bottom: most furrows of the side run so.
  for (const [a, b, c, d] of WAVES) sum += sin(a * x * 1.08 + b * y * 0.82 + c * z + d);
  return sum / 3;
}

/** The parts at a point: distance to the big halves, the cerebellum, the stem. */
function parts(x, y, z) {
  const s = abs(z);
  let big = join(egg(x, y, s, -0.42, -0.1, 0.27, 0.56, 0.5, 0.33), egg(x, y, s, 0.32, -0.17, 0.29, 0.68, 0.53, 0.37), 0.3);
  big = join(big, egg(x, y, s, -0.02, -0.26, 0.27, 0.72, 0.46, 0.34), 0.2);
  // Flat underneath.
  big = -join(-big, 0.25 + 0.05 * sin(x * 3) - y, 0.16);
  // The lobe at the temple, its tip forward and down, and the deep furrow over it.
  const [tx, ty] = [x + 0.12, y - 0.27];
  const temple = egg(tx * 0.985 - ty * 0.17, ty * 0.985 + tx * 0.17, s, 0.04, -0.02, 0.38, 0.6, 0.225, 0.24);
  const line = abs(y - 0.075 + 0.26 * (x + 0.1));
  const side = smooth(0.32, 0.5, s) * smooth(0.42, 0.2, x) * smooth(-0.72, -0.55, x);
  big = join(big, temple, 0.07) + 0.075 * side * (1 - smooth(0, 0.055, line));
  // The cleft, wider at the top.
  big = max(big, 0.022 + 0.03 * smooth(0, -0.6, y) - s);
  const small = join(egg(x, y, s, 0.62, 0.38, 0.19, 0.31, 0.21, 0.27), egg(x, y, s, 0.58, 0.36, 0, 0.24, 0.17, 0.14), 0.05);
  // The stem: a bulge, then a taper that leans back.
  const t = max(0, min(1, (y - 0.25) / 0.62));
  const stem = max(join(hypot(x - 0.2 - 0.16 * t, z) - (0.125 - 0.045 * t), egg(x, y, z, 0.17, 0.46, 0, 0.15, 0.16, 0.16), 0.08), 0.1 - y, y - 0.84);
  return [big, small, stem];
}

/** How deep a point is in the brain, folds left out: less than 0 inside. */
export const depth = (x, y, z) => min(...parts(x, y, z));

/** The skin with its folds, and which part it is: 0 halves, 1 cerebellum, 2 stem. */
function skin(x, y, z) {
  const [big, small, stem] = parts(x, y, z);
  const folded = abs(big) > 0.1 ? big : big + 0.038 * (1 - smooth(0, 0.62, abs(furrow(x, y, z))));
  const leaves = small + 0.012 * (1 - smooth(0, 0.5, abs(sin((y + 0.25 * (x - 0.6) ** 2) * 50))));
  return min(folded, leaves, stem);
}
const partOf = (x, y, z) => { const p = parts(x, y, z); return p[0] <= p[1] && p[0] <= p[2] ? 0 : p[1] <= p[2] ? 1 : 2; };

const BOX = { x: [-1.12, 1.12], y: [-0.8, 0.92], z: [-0.76, 0.76] };
let made = null;

/**
 * The skin as numbers, made once: `faces` are three corners each, `edges` and
 * `folds` two; a corner is its place and which way the skin looks there.
 */
export function hull(cell = 0.052) {
  if (made) return made;
  const n = Object.values(BOX).map(([a, b]) => Math.ceil((b - a) / cell) + 1);
  const at = (d, i) => Object.values(BOX)[d][0] + i * cell;
  const id = (i, j, k) => i + n[0] * (j + n[1] * k);
  const value = new Float32Array(n[0] * n[1] * n[2]);
  for (let k = 0; k < n[2]; k += 1) for (let j = 0; j < n[1]; j += 1) for (let i = 0; i < n[0]; i += 1) value[id(i, j, k)] = skin(at(0, i), at(1, j), at(2, k));
  // One corner in every cell that the skin runs through, in the middle of its crossings.
  const corner = new Int32Array(value.length).fill(-1);
  const place = [];
  for (let k = 0; k < n[2] - 1; k += 1) for (let j = 0; j < n[1] - 1; j += 1) for (let i = 0; i < n[0] - 1; i += 1) {
    let [sx, sy, sz, count] = [0, 0, 0, 0];
    for (let e = 0; e < 12; e += 1) {
      const d = e >> 2, u = e & 1, v = (e >> 1) & 1;
      const a = [0, 0, 0];
      a[(d + 1) % 3] = u; a[(d + 2) % 3] = v;
      const b = [...a];
      b[d] = 1;
      const va = value[id(i + a[0], j + a[1], k + a[2])], vb = value[id(i + b[0], j + b[1], k + b[2])];
      if (va < 0 === vb < 0) continue;
      const t = va / (va - vb);
      sx += a[0] + (b[0] - a[0]) * t; sy += a[1] + (b[1] - a[1]) * t; sz += a[2] + (b[2] - a[2]) * t;
      count += 1;
    }
    if (!count) continue;
    corner[id(i, j, k)] = place.length / 3;
    place.push(at(0, i + sx / count), at(1, j + sy / count), at(2, k + sz / count));
  }
  const normal = new Float32Array(place.length);
  const field = new Float32Array(place.length / 3);
  for (let c = 0; c < place.length; c += 3) {
    const [x, y, z] = [place[c], place[c + 1], place[c + 2]];
    const e = 0.03;
    const g = [depth(x + e, y, z) - depth(x - e, y, z), depth(x, y + e, z) - depth(x, y - e, z), depth(x, y, z + e) - depth(x, y, z - e)];
    const l = hypot(...g) || 1;
    normal.set(g.map((v) => v / l), c);
    const part = partOf(x, y, z);
    field[c / 3] = part === 0 ? (abs(z) < 0.075 ? 9 : furrow(x, y, z)) : part === 1 ? sin((y + 0.25 * (x - 0.6) ** 2) * 50) : 9;
  }
  const faces = [];
  const edges = [];
  const folds = [];
  const put = (list, c) => list.push(place[c * 3], place[c * 3 + 1], place[c * 3 + 2], normal[c * 3], normal[c * 3 + 1], normal[c * 3 + 2]);
  const face = (a, b, c) => {
    put(faces, a); put(faces, b); put(faces, c);
    // Where the furrow's line runs over this face.
    const cut = [];
    for (const [p, q] of [[a, b], [b, c], [c, a]]) {
      const [fp, fq] = [field[p], field[q]];
      if (fp > 8 || fq > 8 || fp < 0 === fq < 0) continue;
      const t = fp / (fp - fq);
      cut.push([0, 1, 2].map((d) => place[p * 3 + d] + (place[q * 3 + d] - place[p * 3 + d]) * t).concat([0, 1, 2].map((d) => normal[p * 3 + d])));
    }
    if (cut.length === 2) folds.push(...cut[0], ...cut[1]);
  };
  for (let k = 1; k < n[2] - 1; k += 1) for (let j = 1; j < n[1] - 1; j += 1) for (let i = 1; i < n[0] - 1; i += 1) for (let d = 0; d < 3; d += 1) {
    const step = [0, 0, 0];
    step[d] = 1;
    const a = value[id(i, j, k)], b = value[id(i + step[0], j + step[1], k + step[2])];
    if (a < 0 === b < 0) continue;
    const u = [0, 0, 0], v = [0, 0, 0];
    u[(d + 1) % 3] = 1; v[(d + 2) % 3] = 1;
    const q = [[1, 1], [0, 1], [0, 0], [1, 0]].map(([p, r]) => corner[id(i - u[0] * p - v[0] * r, j - u[1] * p - v[1] * r, k - u[2] * p - v[2] * r)]);
    if (q.some((c) => c < 0)) continue;
    // Cut the short way, now here, now there: facets, not a net of squares.
    const far = (p, r) => hypot(...[0, 1, 2].map((e) => place[p * 3 + e] - place[r * 3 + e]));
    if (far(q[0], q[2]) < far(q[1], q[3])) { face(q[0], q[1], q[2]); face(q[0], q[2], q[3]); put(edges, q[0]); put(edges, q[2]); } else { face(q[1], q[2], q[3]); face(q[1], q[3], q[0]); put(edges, q[1]); put(edges, q[3]); }
    put(edges, q[0]); put(edges, q[1]); put(edges, q[1]); put(edges, q[2]);
  }
  made = { faces: Float32Array.from(faces), edges: Float32Array.from(edges), folds: Float32Array.from(folds) };
  return made;
}

// ── Places in it ──

/** The lobes, by a point in the middle of each: x, y and how far from the cleft. */
export const LOBES = { you: [-0.68, -0.14, 0.24], question: [-0.32, -0.5, 0.22], note: [0.14, -0.4, 0.3], fact: [0.56, -0.38, 0.26], decision: [0.84, -0.06, 0.24], dead: [0.36, 0.08, 0.38], way: [-0.2, 0.27, 0.4], place: [0.64, 0.38, 0.2] };
export const LOBE_ORDER = ['note', 'you', 'fact', 'way', 'question', 'decision', 'dead', 'place'].map((id) => LOBES[id]);
const CORE = [0.02, -0.1, 0];
/** Units of the picture from the middle to the forehead, so that `count` entries have room. */
export const sizeFor = (count) => max(170, 25 * Math.cbrt(count / 1.5));

const ANY = (p) => min(p[0], p[1]);
const BIG = (p) => max(p[0], 0.05 - p[1]);
const SMALL = (p) => max(p[1], 0.03 - p[0]);
const nudge = (i, k) => { const v = sin(i * 12.9898 + k * 78.233) * 43758.5453; return (v - Math.floor(v) - 0.5) * 0.11; };
/** `count` even points inside, the same each time. */
function points(count, part, skinned = 0.045) {
  const out = [];
  const [a, b, c] = [0.8191725134, 0.6710436067, 0.5497004779];
  for (let i = 1; out.length < count && i < count * 90 + 4000; i += 1) {
    // A nudge for each, or even points stand in rows when one looks along them.
    const p = [((i * a) % 1) * 2.2 - 1.1 + nudge(i, 1), ((i * b) % 1) * 1.4 - 0.76 + nudge(i, 2), ((i * c) % 1) * 1.5 - 0.75 + nudge(i, 3)];
    if (part(parts(...p)) < -skinned) out.push(p);
  }
  return out;
}

/** Exchange places within a group as long as that brings linked ones closer. */
function untangle({ count, groups, links, out, rounds }) {
  const to = Array.from({ length: count }, () => []);
  for (let i = 0; i < links.length; i += 2) { to[links[i]].push(links[i + 1]); to[links[i + 1]].push(links[i]); }
  const members = new Map();
  for (let i = 0; i < count; i += 1) { if (!members.has(groups[i])) members.set(groups[i], []); members.get(groups[i]).push(i); }
  const long = (n, at, other) => { let sum = 0; for (const m of to[n]) if (m !== other) sum += hypot(out[at * 3] - out[m * 3], out[at * 3 + 1] - out[m * 3 + 1], out[at * 3 + 2] - out[m * 3 + 2]); return sum; };
  let seed = 7;
  const dice = (n) => { seed = (seed * 48271) % 2147483647; return seed % n; };
  const busy = [...Array(count).keys()].filter((i) => to[i].length && members.get(groups[i]).length > 1);
  if (!busy.length) return;
  for (let r = 0; r < rounds; r += 1) {
    const i = busy[dice(busy.length)];
    const own = members.get(groups[i]);
    const j = own[dice(own.length)];
    if (i === j || long(i, j, j) + long(j, i, i) >= long(i, i, j) + long(j, j, i)) continue;
    for (let d = 0; d < 3; d += 1) { const v = out[i * 3 + d]; out[i * 3 + d] = out[j * 3 + d]; out[j * 3 + d] = v; }
  }
}

/**
 * Every entry in the lobe of its kind; a lobe is as large as what it holds.
 * `lobes`: the middle of each group's lobe.
 */
export function inLobes({ count, groups, links, lobes }) {
  const S = sizeFor(count);
  const out = new Float32Array(count * 3);
  if (!count) return out;
  const room = new Array(lobes.length).fill(0);
  for (const g of groups) room[g] += 1;
  // Few light up around the middles of the lobes, many fill all of it.
  // The cerebellum is a region of its own, as full as it happens to be; nothing
  // else spreads into it, unless there is far too much for it.
  const alone = lobes.indexOf(LOBES.place);
  const few = alone >= 0 && room[alone] < count * 0.2 ? room[alone] : -1;
  const all = max(count, 130);
  const spots = few < 0 ? points(all, ANY) : [...points(all - few, BIG), ...points(few, SMALL, 0.03)];
  const own = new Int32Array(spots.length).fill(-1);
  const away = (p, g) => hypot(p[0] - lobes[g][0], p[1] - lobes[g][1], (abs(p[2]) - lobes[g][2]) * 0.8);
  const near = new Float32Array(spots.length * lobes.length);
  spots.forEach((p, i) => lobes.forEach((_, g) => { near[i * lobes.length + g] = away(p, g) ** 2 + (few >= 0 && (i >= all - few) !== (g === alone) ? 50 : 0); }));
  if (count === spots.length) {
    // The borders move until every lobe has as many places as it needs.
    const pull = new Float64Array(lobes.length);
    const has = new Int32Array(lobes.length);
    for (let round = 0; round < 70; round += 1) {
      has.fill(0);
      for (let i = 0; i < spots.length; i += 1) {
        let best = -1, least = Infinity;
        for (let g = 0; g < lobes.length; g += 1) if (room[g] && near[i * lobes.length + g] - pull[g] < least) { least = near[i * lobes.length + g] - pull[g]; best = g; }
        own[i] = best;
        has[best] += 1;
      }
      for (let g = 0; g < lobes.length; g += 1) if (room[g]) pull[g] += ((room[g] - has[g]) / count) * (0.5 / (1 + round * 0.06));
    }
    for (let g = 0; g < lobes.length; g += 1) while (has[g] > room[g]) {
      // The few too many go to the nearest lobe with room.
      let move = null;
      for (let i = 0; i < spots.length; i += 1) if (own[i] === g) for (let to = 0; to < lobes.length; to += 1) if (has[to] < room[to]) {
        const cost = near[i * lobes.length + to] - near[i * lobes.length + g];
        if (!move || cost < move.cost) move = { i, to, cost };
      }
      if (!move) break;
      own[move.i] = move.to; has[g] -= 1; has[move.to] += 1;
    }
  } else {
    const wants = room.map((n, g) => ({ n, g })).sort((a, b) => a.n - b.n);
    for (const { n, g } of wants) for (let k = 0; k < n; k += 1) {
      let best = -1, least = Infinity;
      // Now in the one half, now in the other.
      for (let i = 0; i < spots.length; i += 1) if (own[i] < 0 && spots[i][2] > 0 === ((k + g) % 2 > 0) && near[i * lobes.length + g] < least) { least = near[i * lobes.length + g]; best = i; }
      if (best >= 0) own[best] = g;
    }
  }
  const free = lobes.map(() => []);
  spots.forEach((p, i) => { if (own[i] >= 0) free[own[i]].push(p); });
  const rest = [];
  for (let i = 0; i < count; i += 1) { const p = free[groups[i]].shift(); if (p) out.set(p, i * 3); else rest.push(i); }
  for (const i of rest) out.set((free.find((f) => f.length) || [CORE]).shift(), i * 3);
  untangle({ count, groups, links, out, rounds: min(60000, count * 40) });
  return out.map((v) => v * S);
}

/**
 * Around the core: `shares` say how far out each belongs, 0 the core, 1 the
 * rind, more is outside. What hangs together stands in one direction.
 */
export function aroundCore({ count, links, shares }) {
  const S = sizeFor(count);
  const out = new Float32Array(count * 3);
  const to = Array.from({ length: count }, () => []);
  for (let i = 0; i < links.length; i += 2) { to[links[i]].push(links[i + 1]); to[links[i + 1]].push(links[i]); }
  const seen = new Uint8Array(count);
  const order = [];
  for (const first of [...Array(count).keys()].sort((a, b) => to[b].length - to[a].length || a - b)) {
    const next = [first];
    while (next.length) {
      const n = next.pop();
      if (seen[n] || !shares[n]) continue;
      seen[n] = 1;
      order.push(n);
      next.push(...to[n]);
    }
  }
  // The rind in a direction, the cleft left out.
  const rind = (d) => {
    let r = 1.35;
    while (r > 0.2 && depth(CORE[0] + d[0] * r, CORE[1] + d[1] * r, max(0.09, abs(d[2] * r))) > -0.02) r -= 0.03;
    return r;
  };
  // Even along the rind as it is seen from the side; right below the core stands its name.
  const steps = 240;
  const way = (i) => { const a = (i / steps) * Math.PI * 2 - 2.2; return [cos(a), sin(a)]; };
  const sum = [0];
  for (let i = 0; i < steps; i += 1) { const [c, s] = way(i); sum.push(sum[i] + rind([c, s, 0.3]) ** 0.8 * (s > 0.72 ? 0.1 : 1)); }
  const layers = max(1, Math.round(count / 30));
  order.forEach((n, i) => {
    const at = ((i + 0.5) / order.length) * sum[steps];
    let k = 0;
    while (k < steps - 1 && sum[k + 1] < at) k += 1;
    const [c, s] = way(k + (at - sum[k]) / (sum[k + 1] - sum[k]));
    const z = (((i % 4) - 1.5) / 1.5) * 0.42 + (layers > 1 ? sin(i * 2.4) * 0.5 : 0);
    const l = hypot(c, s, z);
    const d = [c / l, s / l, z / l];
    const r = rind(d) * shares[n] * (1 + (layers > 1 ? sin(i * 5.1) * 0.08 : 0));
    const p = d.map((v) => v * r);
    // Seen as it opens, nothing stands behind the goal's name.
    const across = p[0] * 0.91 + p[2] * 0.41;
    if (p[1] > -0.02 && p[1] < 0.36 && abs(across) < 0.44) p[0] += (across < 0 ? -0.44 : 0.44) - across;
    out.set(p.map((v, e) => (CORE[e] + v) * S), n * 3);
  });
  for (let n = 0; n < count; n += 1) if (!shares[n]) out.set(CORE.map((v) => v * S), n * 3);
  return out;
}
