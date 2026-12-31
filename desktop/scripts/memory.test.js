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
