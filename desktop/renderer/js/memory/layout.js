// Where the nodes stand. Pure numbers, so that it runs in a worker, in the
// window when there is none, and in a test. Positions are x, y, z in one
// Float32Array; the picture is about 1000 across, whatever there is to show.

const GOLDEN = Math.PI * (3 - Math.sqrt(5));

/** The same picture for the same memory: no dice, a number from the place. */
const noise = (i, salt) => {
  const x = Math.sin(i * 127.1 + salt * 311.7) * 43758.5453;
  return x - Math.floor(x);
};

/** Even points on a ball. */
const onBall = (i, n) => {
  const y = n < 2 ? 0 : 1 - (2 * (i + 0.5)) / n;
  const r = Math.sqrt(Math.max(0, 1 - y * y));
  return [Math.cos(i * GOLDEN) * r, y, Math.sin(i * GOLDEN) * r];
};

/** How far a group of `n` reaches when it has come to rest. */
const reachOf = (n, flat) => 16 + (flat ? 14 * Math.sqrt(n) : 22 * Math.cbrt(n));

/** Where the groups gather: each an island of its own size, with open water between. */
function centres(groups, count, flat) {
  const sizes = [];
  for (const g of groups) sizes[g] = (sizes[g] || 0) + 1;
  const order = sizes.map((size, g) => ({ g, size: size || 0 })).filter((x) => x.size).sort((a, b) => b.size - a.size);
  const out = new Float32Array(Math.max(1, sizes.length) * 3);
  // Few stand almost in a plane: none hides behind another, whichever way it is turned.
  const depth = Math.min(1, 0.2 + count / 120);
  const level = flat || count <= 90;
  const at = order.map((_, i) => {
    if (!level) return onBall(i, order.length);
    const a = (i / order.length) * Math.PI * 2 + 0.5;
    return [Math.cos(a), Math.sin(a), 0];
  });
  let radius = 0;
  if (order.length > 1) for (let i = 0; i < order.length; i += 1) for (let j = 0; j < i; j += 1) {
    const gap = Math.hypot(...at[i].map((v, d) => v - at[j][d]));
    radius = Math.max(radius, ((reachOf(order[i].size, flat) + reachOf(order[j].size, flat)) * (count > 90 ? 1.08 : 0.8)) / gap);
  }
  order.forEach(({ g }, i) => out.set(at[i].map((v) => v * radius), g * 3));
  return { at: out, sizes, depth };
}

/** A first picture without any physics: every group a cloud of its own. */
export function begin({ count, groups, links = [], rings = null, flat = false }) {
  if (rings) return around({ count, links, rings, flat });
  const { at, sizes, depth } = centres(groups, count, flat);
  const seen = [];
  const out = new Float32Array(count * 3);
  for (let i = 0; i < count; i += 1) {
    const g = groups[i];
    const k = (seen[g] = (seen[g] || 0) + 1) - 1;
    const n = sizes[g];
    const r = (flat ? 13 * Math.sqrt(k + 0.5) : 21 * Math.cbrt(k + 0.5)) + noise(i, 1) * 5;
    const p = flat ? [Math.cos(k * GOLDEN), Math.sin(k * GOLDEN), 0] : onBall((k * 7919) % n, n);
    for (let d = 0; d < 3; d += 1) out[i * 3 + d] = at[g * 3 + d] + p[d] * r * (d === 2 ? depth : 1);
  }
  return out;
}

/** Around a middle, each at its own distance; what hangs together stands side by side. */
function around({ count, links, rings, flat }) {
  const to = neighbours(count, links);
  const seen = new Uint8Array(count);
  const order = [];
  const walk = (first) => {
    const next = [first];
    while (next.length) {
      const n = next.pop();
      if (seen[n]) continue;
      seen[n] = 1;
      order.push(n);
      next.push(...to[n]);
    }
  };
  [...Array(count).keys()].sort((a, b) => to[b].length - to[a].length || a - b).forEach(walk);
  const out = new Float32Array(count * 3);
  order.forEach((n, i) => {
    const a = (i / count) * Math.PI * 2;
    const r = rings[n] < 0 ? 120 : rings[n];
    out.set([Math.cos(a) * r, Math.sin(a) * r, flat ? 0 : (noise(n, 5) - 0.5) * 30], n * 3);
  });
  return out;
}

const neighbours = (count, links) => {
  const to = Array.from({ length: count }, () => []);
  for (let i = 0; i < links.length; i += 2) {
    to[links[i]].push(links[i + 1]);
    to[links[i + 1]].push(links[i]);
  }
  return to;
};

/** All on a ball, each group a patch of it. */
export function sphere({ count, groups }) {
  const order = [...Array(count).keys()].sort((a, b) => groups[a] - groups[b] || a - b);
  const radius = 90 + Math.sqrt(count) * 9;
  const out = new Float32Array(count * 3);
  order.forEach((node, i) => out.set(onBall(i, count).map((v) => v * radius), node * 3));
  return out;
}

/** Rings by the number of links from the one in the middle. */
export function radial({ count, groups, links, centre = 0 }) {
  const to = neighbours(count, links);
  const ring = new Int32Array(count).fill(-1);
  const angle = new Float32Array(count);
  const rings = [];
  if (count) {
    ring[centre] = 0;
    rings.push([centre]);
  }
  while (rings.length && rings[rings.length - 1].length) {
    const next = [];
    for (const n of rings[rings.length - 1]) for (const m of to[n]) if (ring[m] < 0) {
      ring[m] = rings.length;
      next.push(m);
    }
    if (!next.length) break;
    rings.push(next);
  }
  // What no link leads to stands outside, by group.
  const rest = [...Array(count).keys()].filter((i) => ring[i] < 0).sort((a, b) => groups[a] - groups[b]);
  const out = new Float32Array(count * 3);
  let radius = 0;
  const place = (nodes, first) => {
    let at = 0;
    while (at < nodes.length) {
      radius += first && !at ? 0 : 58;
      const room = Math.max(1, Math.floor((radius * Math.PI * 2) / 24));
      const here = nodes.slice(at, at + room);
      here.forEach((n, i) => {
        angle[n] = (i / here.length) * Math.PI * 2 - Math.PI / 2;
        out.set([Math.cos(angle[n]) * radius, Math.sin(angle[n]) * radius, 0], n * 3);
      });
      at += here.length;
    }
  };
  rings.forEach((nodes, i) => place(i < 2 ? nodes : nodes.slice().sort((a, b) => parentAngle(a) - parentAngle(b)), i === 0));
  if (rest.length) {
    radius += 40;
    place(rest, false);
  }
  function parentAngle(n) {
    const parent = to[n].find((m) => ring[m] === ring[n] - 1);
    return parent == null ? 0 : angle[parent];
  }
  return out;
}

/**
 * Physics: nodes push each other away, links pull, groups gather. Neighbours
 * push one by one; what is far pushes as a whole cell, on a whole cell at
 * once, so 5,000 nodes stay quick.
 * `rings`: how far from the middle each belongs, less than 0 for anywhere.
 * → { positions, step(): how much it still moves (0 when it rests), heat(v), pin(i, x, y, z), free() }
 */
export function physics({ count, groups, links, strength, sizes, rings = null, flat = false, positions }) {
  const p = positions ? Float32Array.from(positions) : begin({ count, groups, links, rings, flat });
  const v = new Float32Array(count * 3);
  const { at: home, depth } = centres(groups, count, flat);
  const level = rings ? 0.5 : (1 - depth) * 0.12; // how strongly it is kept shallow
  const degree = new Float32Array(count);
  for (const i of links) degree[i] += 1;
  const G = flat ? Math.max(5, Math.min(48, Math.round(Math.sqrt(count) * 1.1))) : Math.max(4, Math.min(28, Math.round(Math.cbrt(count) * 1.4)));
  const cells = flat ? G * G : G * G * G;
  const mass = new Float32Array(cells);
  const cx = new Float32Array(cells);
  const cy = new Float32Array(cells);
  const cz = new Float32Array(cells);
  const far = new Float32Array(cells * 3);
  const place = new Int16Array(cells * 3);
  for (let c = 0; c < cells; c += 1) place.set([c % G, Math.floor(c / G) % G, Math.floor(c / (G * G))], c * 3);
  // Blocks of 4 cells a side: what is far is weighed block by block.
  const Q = Math.ceil(G / 4);
  const blocks = flat ? Q * Q : Q * Q * Q;
  const blockOf = new Int32Array(cells);
  for (let c = 0; c < cells; c += 1) blockOf[c] = (place[c * 3] >> 2) + Q * ((place[c * 3 + 1] >> 2) + Q * (place[c * 3 + 2] >> 2));
  const members = Array.from({ length: blocks }, () => []);
  const block = new Float32Array(blocks * 7); // mass, middle, push
  const taken = [];
  const head = new Int32Array(cells);
  const next = new Int32Array(count);
  const cellOf = new Int32Array(count);
  const used = [];
  const PUSH = rings ? 1500 : flat ? 260 + 200 * Math.sqrt(count / 6) : 760;
  const HOLD = 0.16;
  let alpha = 1;
  let held = null;
  if (flat) for (let i = 0; i < count; i += 1) p[i * 3 + 2] = 0;

  function sort() {
    let lo = Infinity;
    let hi = -Infinity;
    for (let i = 0; i < count * 3; i += 1) {
      if (p[i] < lo) lo = p[i];
      if (p[i] > hi) hi = p[i];
    }
    const scale = (G - 0.001) / Math.max(1, hi - lo);
    mass.fill(0); cx.fill(0); cy.fill(0); cz.fill(0); head.fill(-1);
    for (let i = 0; i < count; i += 1) {
      const x = p[i * 3], y = p[i * 3 + 1], z = p[i * 3 + 2];
      const ix = ((x - lo) * scale) | 0, iy = ((y - lo) * scale) | 0, iz = flat ? 0 : ((z - lo) * scale) | 0;
      const c = ix + G * (iy + G * iz);
      cellOf[i] = c;
      const m = sizes ? sizes[i] : 1;
      mass[c] += m; cx[c] += x * m; cy[c] += y * m; cz[c] += z * m;
      next[i] = head[c];
      head[c] = i;
    }
    used.length = 0;
    for (let c = 0; c < cells; c += 1) if (mass[c]) {
      cx[c] /= mass[c]; cy[c] /= mass[c]; cz[c] /= mass[c];
      used.push(c);
    }
  }

  /** What all cells but a cell's neighbours do to it. */
  function fromAfar() {
    for (const b of taken) members[b].length = 0;
    taken.length = 0;
    for (const c of used) {
      far.fill(0, c * 3, c * 3 + 3);
      const b = blockOf[c], k = b * 7, m = mass[c];
      if (!members[b].length) { taken.push(b); block.fill(0, k, k + 7); }
      members[b].push(c);
      block[k] += m; block[k + 1] += cx[c] * m; block[k + 2] += cy[c] * m; block[k + 3] += cz[c] * m;
    }
    for (const b of taken) for (let d = 1; d < 4; d += 1) block[b * 7 + d] /= block[b * 7];
    for (let u = 0; u < taken.length; u += 1) {
      const p1 = taken[u], a = p1 * 7;
      const ax = p1 % Q, ay = ((p1 / Q) | 0) % Q, az = (p1 / (Q * Q)) | 0;
      for (let w = u; w < taken.length; w += 1) {
        const p2 = taken[w], b = p2 * 7;
        if (Math.abs((p2 % Q) - ax) <= 1 && Math.abs((((p2 / Q) | 0) % Q) - ay) <= 1 && Math.abs(((p2 / (Q * Q)) | 0) - az) <= 1) {
          cellByCell(members[p1], members[p2], p1 === p2);
          continue;
        }
        const dx = block[a + 1] - block[b + 1], dy = block[a + 2] - block[b + 2], dz = block[a + 3] - block[b + 3];
        const d2 = dx * dx + dy * dy + dz * dz;
        const f = PUSH / (d2 * Math.sqrt(d2) + 60);
        const fa = f * block[b], fb = f * block[a];
        block[a + 4] += dx * fa; block[a + 5] += dy * fa; block[a + 6] += dz * fa;
        block[b + 4] -= dx * fb; block[b + 5] -= dy * fb; block[b + 6] -= dz * fb;
      }
    }
    for (const c of used) for (let d = 0; d < 3; d += 1) far[c * 3 + d] += block[blockOf[c] * 7 + 4 + d];
  }
  function cellByCell(those, others, same) {
    for (let u = 0; u < those.length; u += 1) {
      const a = those[u];
      const ax = place[a * 3], ay = place[a * 3 + 1], az = place[a * 3 + 2];
      for (let w = same ? u + 1 : 0; w < others.length; w += 1) {
        const b = others[w];
        const ox = place[b * 3] - ax, oy = place[b * 3 + 1] - ay, oz = place[b * 3 + 2] - az;
        if (ox <= 1 && ox >= -1 && oy <= 1 && oy >= -1 && oz <= 1 && oz >= -1) continue;
        const dx = cx[a] - cx[b], dy = cy[a] - cy[b], dz = cz[a] - cz[b];
        const d2 = dx * dx + dy * dy + dz * dz;
        const f = PUSH / (d2 * Math.sqrt(d2) + 60);
        const fa = f * mass[b], fb = f * mass[a];
        far[a * 3] += dx * fa; far[a * 3 + 1] += dy * fa; far[a * 3 + 2] += dz * fa;
        far[b * 3] -= dx * fb; far[b * 3 + 1] -= dy * fb; far[b * 3 + 2] -= dz * fb;
      }
    }
  }

  function step() {
    if (alpha < 0.012 || !count) return 0;
    alpha *= 0.972;
    sort();
    fromAfar();
    const top = flat ? 0 : 1;
    for (let i = 0; i < count; i += 1) {
      const x = p[i * 3], y = p[i * 3 + 1], z = p[i * 3 + 2];
      const own = cellOf[i];
      const ox = place[own * 3], oy = place[own * 3 + 1], oz = place[own * 3 + 2];
      let fx = far[own * 3], fy = far[own * 3 + 1], fz = far[own * 3 + 2];
      for (let kz = Math.max(0, oz - top); kz <= Math.min(flat ? 0 : G - 1, oz + top); kz += 1) {
        for (let ky = Math.max(0, oy - 1); ky <= Math.min(G - 1, oy + 1); ky += 1) {
          for (let kx = Math.max(0, ox - 1); kx <= Math.min(G - 1, ox + 1); kx += 1) {
            for (let j = head[kx + G * (ky + G * kz)]; j >= 0; j = next[j]) {
              if (j === i) continue;
              let dx = x - p[j * 3], dy = y - p[j * 3 + 1], dz = z - p[j * 3 + 2];
              let d2 = dx * dx + dy * dy + dz * dz;
              if (d2 < 1) {
                dx += noise(i, j) - 0.5; dy += noise(j, i) - 0.5; dz += flat ? 0 : noise(i + j, 3) - 0.5;
                d2 = 1 + dx * dx + dy * dy + dz * dz;
              }
              const f = (PUSH * (sizes ? sizes[j] : 1)) / (d2 * Math.sqrt(d2) + 60);
              fx += dx * f; fy += dy * f; fz += dz * f;
            }
          }
        }
      }
      if (rings) {
        // To its own distance from the middle, in whatever direction it is.
        const d = Math.sqrt(x * x + y * y + z * z) || 1;
        const pull = rings[i] < 0 ? 0 : ((rings[i] - d) / d) * (rings[i] ? 0.22 : 1);
        fx += x * pull; fy += y * pull; fz += z * pull;
      } else {
        const g = groups[i] * 3;
        fx += (home[g] - x) * HOLD; fy += (home[g + 1] - y) * HOLD; fz += (home[g + 2] - z) * HOLD;
      }
      v[i * 3] += fx * alpha; v[i * 3 + 1] += fy * alpha; v[i * 3 + 2] += (fz - z * level) * alpha;
    }
    for (let l = 0; l < links.length; l += 2) {
      const a = links[l] * 3, b = links[l + 1] * 3;
      const dx = p[b] - p[a], dy = p[b + 1] - p[a + 1], dz = p[b + 2] - p[a + 2];
      const d = Math.sqrt(dx * dx + dy * dy + dz * dz) || 1;
      const s = strength ? strength[l / 2] : 1;
      const f = ((d - 34) / d) * 0.2 * s * alpha;
      // One that many hang on is not pulled about by each of them.
      const share = degree[links[l]] / (degree[links[l]] + degree[links[l + 1]]);
      v[a] += dx * f * (1 - share); v[a + 1] += dy * f * (1 - share); v[a + 2] += dz * f * (1 - share);
      v[b] -= dx * f * share; v[b + 1] -= dy * f * share; v[b + 2] -= dz * f * share;
    }
    let moved = 0;
    for (let i = 0; i < count * 3; i += 1) {
      v[i] = Math.max(-26, Math.min(26, v[i] * 0.62));
      p[i] += v[i];
      moved += Math.abs(v[i]);
    }
    if (flat) for (let i = 0; i < count; i += 1) p[i * 3 + 2] = 0;
    if (held) p.set(held.at, held.i * 3);
    return Math.max(1e-6, moved / count);
  }
  return {
    positions: p,
    step,
    heat: (to = 0.35) => { alpha = Math.max(alpha, to); },
    pin: (i, x, y, z) => { held = { i, at: [x, y, flat ? 0 : z] }; p.set(held.at, i * 3); },
    free: () => { held = null; },
  };
}
