// What the memory view knows before it draws anything.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { graph, brain, places } = require('./memory-graph.js');

const load = (name) => import(pathToFileURL(path.join(__dirname, '..', 'renderer', 'js', 'memory', name)));
const inputs = (model) => ({
  count: model.nodes.length,
  groups: Uint16Array.from(model.nodes, (n) => n.island),
  rings: model.rings,
  strength: Float32Array.from(model.links, (l) => (model.rings ? 0.5 : l.from.island !== l.to.island ? 0.04 : l.loose ? 0.25 : 1)),
  links: Uint32Array.from(model.links.flatMap((l) => [l.from.at, l.to.at])),
  sizes: Float32Array.from(model.nodes, (n) => n.size),
});

test('links are looked up from both ends, and guesses stand apart', async () => {
  const { modelOf, connections, near, nameOf } = await load('model.js');
  const model = modelOf({ scope: 'folder', nodes: [{ id: 'a', kind: 'note', text: '# How *dates* work' }, { id: 'b', kind: 'note', text: 'b' }, { id: 'c', kind: 'fact', text: 'c' }], links: [{ from: 'a', to: 'b', kind: 'derived', why: 'x' }, { from: 'c', to: 'a', kind: 'similar', why: 'dates' }, { from: 'a', to: 'gone', kind: 'chat', why: '' }] });
  const [a, b, c] = model.nodes;
  assert.equal(model.links.length, 2);
  assert.deepEqual(connections(b).groups.map((g) => [g.title, g.items[0].node]), [['Led to', a]]);
  assert.deepEqual(connections(a).similar, [{ node: c, why: 'dates' }]);
  assert.deepEqual([...near(a)], [a, b]);
  assert.equal(nameOf(a), 'How dates work');
});

test('what was merged is one entry that says so, and is found by the words of each', async () => {
  const { modelOf, mergedFrom, found } = await load('model.js');
  const model = modelOf({ scope: 'brain', brain: { id: 'b', name: 'Mill' }, nodes: [{ id: 'E1', kind: 'result', text: 'The river is 41 metres wide', reach: 'brain', drawn: [{ id: 'E2', text: '41 m from bank to bank' }] }, { id: 'E2', kind: 'result', text: '41 m from bank to bank', gone: true, into: 'E1', reach: 'brain' }, { id: 'E3', kind: 'idea', text: 'A raft', gone: true, reach: 'brain' }], links: [] });
  assert.deepEqual(model.nodes.map((n) => n.id), ['goal', 'E1', 'E3']);
  assert.deepEqual(model.nodes.map(mergedFrom), ['', 'merged from 2', '']);
  assert.deepEqual([...found(model, { query: 'bank to bank' })].map((n) => n.id), ['E1']);
});

test('what came by itself since yesterday, and not what the person put there', async () => {
  const { modelOf } = await load('model.js');
  const { freshOf } = await load('fresh.js');
  const now = new Date(2026, 11, 31, 15).getTime();
  const at = (hours) => new Date(now - hours * 3600e3).toISOString();
  const node = (id, kind, hours, more = {}) => ({ id, kind, text: id, reach: 'folder', created: at(hours), can: ['forget'], ...more });
  const nodes = [node('kept', 'told', 38), node('older', 'told', 40), node('typed', 'asked', 1), node('merged', 'asked', 900, { drawn: [{ text: 'x', on: at(2) }, { text: 'y', on: at(80) }] })];
  assert.deepEqual(freshOf(modelOf({ scope: 'folder', nodes }), now).map((f) => [f.node.id, f.parts.length]), [['merged', 1], ['kept', 0]]);
  assert.deepEqual(freshOf(modelOf({ scope: 'chat', nodes }), now), []);
});

test('a search and the filters leave what fits all of them', async () => {
  const { modelOf, found } = await load('model.js');
  const now = Date.parse('2026-12-31T12:00:00Z');
  const model = modelOf({ nodes: [
    { id: 'a', kind: 'asked', text: 'Metric units', reach: 'everywhere', updated: '2026-12-31T10:00:00Z' },
    { id: 'b', kind: 'note', text: 'The units of the importer', reach: 'folder', updated: '2026-11-01T10:00:00Z', doubtful: 'old' },
    { id: 'p', kind: 'source', text: 'src/units.rs' },
  ], links: [] });
  const ids = (filter) => { const set = found(model, filter, now); return set && [...set].map((n) => n.id); };
  assert.equal(ids({}), null);
  assert.deepEqual(ids({ query: 'UNITS' }), ['a', 'b', 'p']);
  assert.deepEqual(ids({ query: 'units importer' }), ['b']);
  assert.deepEqual(ids({ reach: 'everywhere' }), ['a']);
  assert.deepEqual(ids({ days: 7 }), ['a']);
  assert.deepEqual(ids({ doubtful: true }), ['b']);
  assert.deepEqual(ids({ off: new Set(['you']) }), ['b', 'p']);
});

test('what is typed into a command stays words', async () => {
  const { lineOf } = await load('model.js');
  const model = { do: { change: '/memory change {id} {words}' } };
  assert.equal(lineOf(model, 'change', { id: 'a1', words: ' say {to}\n/memory forget  b2 ' }), '/memory change a1 say {to} /memory forget b2');
  assert.equal(lineOf(model, 'forget', { id: 'a1' }), null);
});

test('every way to stand gives each node a place of its own, the same each time', async () => {
  const { modelOf } = await load('model.js');
  const { begin, sphere, radial } = await load('layout.js');
  const model = modelOf(graph(300));
  for (const place of [begin, sphere, radial, (i) => begin({ ...i, flat: true })]) {
    const at = place(inputs(model));
    assert.ok(at.every(Number.isFinite));
    const spots = new Set([...Array(model.nodes.length).keys()].map((i) => [...at.slice(i * 3, i * 3 + 3)].map((v) => v.toFixed(1)).join()));
    assert.equal(spots.size, model.nodes.length);
    assert.deepEqual(place(inputs(model)), at);
  }
});

test('in a brain the goal is the middle, what holds is near it and what fell is outside', async () => {
  const { modelOf, isPlace, isBroken } = await load('model.js');
  const { physics } = await load('layout.js');
  for (const answer of [brain(), places()]) {
    const model = modelOf(answer);
    const sim = physics(inputs(model));
    while (sim.step());
    const far = (id) => { const of = model.nodes.filter((n) => n.group === id && !n.doubtful).map((n) => Math.hypot(...sim.positions.subarray(n.at * 3, n.at * 3 + 3))); return of.reduce((a, b) => a + b, 0) / of.length; };
    assert.ok(far('goal') < 25, `${far('goal')}`);
    assert.ok(far('holds') < far('open') && far('open') < far('refuted'), `${far('holds')}, ${far('open')}, ${far('refuted')}`);
    assert.ok(isPlace(model.byId.get('goal')) && model.links.some(isBroken));
  }
});

test('the physics comes to rest, brings linked nodes together and stays quick with 5,000', async () => {
  const { modelOf } = await load('model.js');
  const { physics } = await load('layout.js');
  for (const [count, most] of [[5, 200], [300, 300], [2000, 400], [5000, 400]]) {
    const model = modelOf(graph(count));
    const input = inputs(model);
    const sim = physics(input);
    const start = process.cpuUsage().user;
    let steps = 0;
    while (sim.step() && steps < most) steps += 1;
    const ms = (process.cpuUsage().user - start) / 1000 / steps; // its own time, whatever else the computer does
    console.log(`${model.nodes.length} nodes, ${model.links.length} links: ${steps} steps, ${ms.toFixed(2)} ms each`);
    assert.ok(steps < most, 'it rests');
    assert.ok(sim.positions.every((v) => Number.isFinite(v) && Math.abs(v) < 20000));
    const gap = (a, b) => Math.hypot(...[0, 1, 2].map((d) => sim.positions[a * 3 + d] - sim.positions[b * 3 + d]));
    if (count < 300) continue;
    // What is of one kind stands together, and linked ones of a kind closer still.
    const mean = (list) => list.reduce((sum, v) => sum + v, 0) / list.length;
    const pairs = model.nodes.map((n, i) => [n, model.nodes[(i * 7 + 3) % model.nodes.length]]).filter(([a, b]) => a !== b);
    const [inside, apart] = [true, false].map((same) => mean(pairs.filter(([a, b]) => (a.island === b.island) === same).map(([a, b]) => gap(a.at, b.at))));
    const linked = mean(model.links.filter((l) => !l.loose && l.from.island === l.to.island).map((l) => gap(l.from.at, l.to.at)));
    assert.ok(inside < apart * 0.6 && linked < inside * 0.8, `${linked}, ${inside}, ${apart}`);
    assert.ok(ms < 60, `${ms} ms a step`);
  }
});

test('a brain: every entry inside it, each kind in one lobe, as few as five and as many as five thousand', async () => {
  const { hull, inLobes, aroundCore, depth, sizeFor, LOBE_ORDER } = await import('../renderer/js/memory/brain.js');
  for (const count of [1, 5, 300, 5000]) {
    const groups = Array.from({ length: count }, (_, i) => (i * i) % 7);
    const links = Array.from({ length: count }, (_, i) => (i * 7919) % count);
    const began = process.cpuUsage();
    const at = inLobes({ count, groups, links: links.length % 2 ? links.slice(1) : links, lobes: LOBE_ORDER.slice(0, 7) });
    const ms = process.cpuUsage(began).user / 1000;
    const S = sizeFor(count);
    const seen = new Set();
    for (let i = 0; i < count; i += 1) {
      const p = [at[i * 3] / S, at[i * 3 + 1] / S, at[i * 3 + 2] / S];
      assert.ok(depth(...p) < 0, `${count}: entry ${i} is outside, at ${p}`);
      seen.add(p.join());
    }
    assert.equal(seen.size, count, 'no two in one place');
    assert.ok(ms < 1500, `${count} took ${ms} ms`);
  }
  // The skin is closed: every edge of a face belongs to an even number of faces.
  const { faces, folds } = hull();
  const edges = new Map();
  const corner = (f) => [0, 1, 2].map((d) => faces[f + d].toFixed(5)).join();
  for (let f = 0; f < faces.length; f += 18) for (let e = 0; e < 3; e += 1) {
    const key = [corner(f + e * 6), corner(f + ((e + 1) % 3) * 6)].sort().join('|');
    edges.set(key, (edges.get(key) || 0) + 1);
  }
  assert.ok([...edges.values()].every((n) => n % 2 === 0));
  assert.ok(folds.length > 0);
  // Of a project's brain the goal is the core, between the halves, what holds is inside, what fell outside.
  const shares = Float32Array.from([0, 0.5, 0.5, 0.93, 0.93, 1.27, 0.5, 1.16]);
  const at = aroundCore({ count: 8, links: [1, 2, 3, 4], shares });
  const deep = (i) => depth(...[0, 1, 2].map((d) => at[i * 3 + d] / sizeFor(8)));
  assert.ok(deep(0) < 0.04 && [1, 2, 3, 4, 6].every((i) => deep(i) < 0) && deep(5) > 0 && deep(7) > 0, [0, 1, 2, 3, 4, 5, 6, 7].map(deep).join());
});

test('clearing: what is ticked, how much it is, what the button says, and the line for it', async () => {
  const words = await load('clear-words.js');
  const { buttonOf, concerns, goneOf, lineOf, muchOf, nothing, wishOf } = words;
  const there = {
    all: { entries: 1214, notes: 41, brains: 2, skills: 2, short: 9, chats: 4 }, here: { entries: 5, notes: 1, brains: 1, skills: 0, short: 0, chats: 2 }, chat: { short: 0 },
    brains: [{ id: 'a1', name: 'A', entries: 3, here: true }, { id: 'b2', name: 'B', entries: 4, here: false }],
  };
  const some = (kinds, more = {}) => ({ ...wishOf('choose'), ticks: new Set(kinds), ...more });
  const both = (wish) => [buttonOf(there, wish), lineOf(wish)];
  assert.deepEqual(both(wishOf('all')), ['Clear everything', '/memory clear now all']);
  assert.deepEqual(both(wishOf('all', { here: true })), ['Clear everything in this folder', '/memory clear now all here']);
  assert.deepEqual(both(wishOf('long')), ['Clear long-term memory', '/memory clear now entries notes brains skills']);
  assert.deepEqual(both({ ...wishOf('short'), chat: true }), ['Clear this chat’s memory', '/memory clear now chat']);
  assert.deepEqual(both(some(['notes'])), ['Clear 41 notes', '/memory clear now notes']);
  assert.deepEqual(both(some(['notes'], { here: true })), ['Clear 1 note', '/memory clear now notes here']);
  assert.deepEqual(both(some(['skills'])), ['Clear 2 skills', '/memory clear now skills']);
  assert.deepEqual(both(some(['notes', 'entries'])), ['Clear entries and notes', '/memory clear now entries notes']);
  assert.deepEqual(both(some(['brains'], { brains: new Set(['b2']) })), ['Clear 1 brain', '/memory clear now brain:b2']);
  assert.deepEqual(both({ ...wishOf('all'), chat: true }), ['Clear entries, notes, brains, skills and short-term', '/memory clear now entries notes brains skills chat']);
  // All kinds, but one brain stays: that is not everything.
  assert.equal(lineOf({ ...wishOf('all'), brains: new Set(['a1']) }), '/memory clear now entries notes brain:a1 skills short');
  assert.equal(nothing(there, some([])), true);
  assert.equal(nothing(there, some(['skills'], { here: true })), true);
  assert.equal(nothing({ all: {} }, some(['notes'])), false); // not counted is not nothing
  // A chat that has noted nothing begins afresh all the same.
  assert.deepEqual([nothing(there, some(['short'], { here: true })), muchOf(there, 'short', some([], { here: true }))], [false, '2 chats']);
  assert.deepEqual([nothing(there, some(['short'], { chat: true })), nothing({ ...there, chat: null }, some(['short'], { chat: true }))], [false, false]);
  assert.deepEqual([muchOf(there, 'entries', some([])), muchOf(there, 'brains', some(['brains'], { brains: new Set(['b2']) })), muchOf({ all: {} }, 'notes', some([]))], ['1,214', '1 of 2', 'Not counted']);
  assert.deepEqual([{ what: 'notes' }, { what: 'skills' }, {}].map(concerns(some(['skills']))), [false, true, true]);
  assert.equal(goneOf({ entries: 1, notes: 0, brains: 2 }), 'Cleared: 1 entry and 2 brains');
  assert.equal(goneOf({}), 'There was nothing to clear');
});

test('the stand-in clears what was asked for and nothing else', () => {
  const { mind } = require('./memory-graph.js');
  const some = mind(5);
  const now = () => { const { all, chat } = some('/memory clear').data; return [all.entries, all.notes, all.brains, all.skills, chat.short]; };
  assert.deepEqual(now(), [4, 1, 2, 2, 2]);
  some('/memory clear now chat');
  assert.deepEqual(now(), [4, 1, 2, 2, 0]);
  some('/memory clear now notes brain:odd-sums-1a2b');
  assert.deepEqual(now(), [4, 0, 1, 2, 0]);
  some('/memory clear now entries here');
  assert.deepEqual(now(), [2, 0, 1, 2, 0]);
  assert.equal(some('/memory clear now everything-else').ok, false);
  some('/memory clear now all');
  assert.deepEqual(now(), [0, 0, 0, 0, 0]);
  assert.equal(some('/memory undo').ok, false);
});
