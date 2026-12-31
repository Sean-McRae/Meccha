'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const calls = [];
let sound;
const nodes = [];
globalThis.AudioContext = class {
  currentTime = 1;
  state = 'running';
  createBuffer(_channels, length, rate) { return { duration: length / rate, copyToChannel: (samples) => { this.last = samples; } }; }
  createBufferSource() {
    const node = { connect() {}, start: (at) => { node.at = at; }, stop: () => { node.stopped = true; } };
    nodes.push(node);
    return node;
  }
};
globalThis.document = { querySelector: () => null, createElement: () => ({}) };
globalThis.window = {
  addEventListener() {},
  meccha: {
    voiceSay: async (what) => { calls.push(what); return { ok: true }; },
    voiceHush: async () => calls.push('hush'),
    voiceSet: async ({ voice }) => (voice === 'nobody' ? { ok: false, error: 'There is no such voice.' } : { ok: true }),
    onVoiceSound: (cb) => { sound = cb; },
    onVoiceProgress() {},
  },
};
const load = import('../renderer/js/aloud/own.js').then((m) => { m.installOwn(); return m; });
const samples = (n) => Buffer.alloc(n * 2).toString('base64');
const said = [];
const sentence = (m, name) => m.speakOwn({ say: name, started: () => said.push(`${name} begins`), done: (ok) => said.push(`${name} ${ok ? 'ends' : 'fails'}`) });

test('two sentences sound without a gap, and each is told when it begins and ends', async () => {
  const m = await load;
  const [a, b] = [sentence(m, 'a'), sentence(m, 'b')];
  sound({ type: 'sound', id: a.id, rate: 24000, samples: samples(2400) });
  sound({ type: 'sound', id: a.id, rate: 24000, samples: samples(2400) });
  sound({ type: 'said', id: a.id, who: 'Everly' });
  sound({ type: 'sound', id: b.id, rate: 24000, samples: samples(2400) });
  sound({ type: 'said', id: b.id, who: 'Everly' });
  assert.deepEqual(said, ['a begins']);
  assert.deepEqual(nodes.map((n) => +n.at.toFixed(3)), [1.03, 1.13, 1.23]);
  nodes[0].onended();
  assert.deepEqual(said, ['a begins']);
  nodes[1].onended();
  assert.deepEqual(said, ['a begins', 'a ends', 'b begins']);
  nodes[2].onended();
  assert.equal(said.at(-1), 'b ends');
});

test('what is hushed says nothing more, and a sentence that fails lets the next one go on', async () => {
  const m = await load;
  const from = nodes.length;
  said.length = 0;
  const a = sentence(m, 'a');
  sound({ type: 'sound', id: a.id, rate: 24000, samples: samples(2400) });
  m.hushOwn();
  sound({ type: 'sound', id: a.id, rate: 24000, samples: samples(2400) });
  assert.equal(nodes.length, from + 1);
  assert.equal(nodes[from].stopped, true);
  assert.equal(calls.at(-1), 'hush');
  const [b, c] = [sentence(m, 'b'), sentence(m, 'c')];
  sound({ type: 'error', id: b.id, message: 'gone' });
  sound({ type: 'sound', id: c.id, rate: 24000, samples: samples(2400) });
  assert.deepEqual(said, ['a begins', 'b fails', 'c begins']);
});

test('a choice that could not be saved is not shown as saved', async () => {
  const m = await load;
  m.takeStatus({ speaks: { voice: 'Everly', speed: 1 } });
  assert.equal(await m.setOwn({ voice: 'nobody' }), 'There is no such voice.');
  assert.equal(m.own.voice, 'Everly');
  assert.equal(await m.setOwn({ voice: 'Maeve' }), '');
  assert.equal(m.own.voice, 'Maeve');
});
