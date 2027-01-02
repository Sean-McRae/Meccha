'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

let events;
let done;
const calls = [];
let status;
globalThis.window = {
  addEventListener() {},
  meccha: {
    voiceStatus: async () => status,
    voiceStart: async ({ id }) => ({ ok: true, id }),
    voiceStop: async () => calls.push('stop'),
    voiceCancel: async () => calls.push('cancel'),
    voiceDownload: async () => ({ ok: false, error: 'The connection was lost · Try again' }),
    onVoiceEvent: (cb) => { events = cb; },
    onVoiceDone: (cb) => { done = cb; },
    onVoiceProgress() {},
  },
};

const ready = { ready: true, state: 'ready', microphones: [] };
const load = import('../renderer/js/voice.js').then((m) => {
  m.installVoice();
  return m;
});

/** A message box that remembers; starts listening with this text and selection. */
async function listen(value, start = value.length, end = start) {
  const m = await load;
  status = ready;
  const box = { value, start, end, thrown: null };
  m.setVoiceBox({
    read: () => ({ key: 'chat:1', value: box.value, start: box.start, end: box.end }),
    write: (key, text, from, to) => Object.assign(box, { value: text, start: from, end: to }),
    focus() {},
    discarded: (lost) => { box.thrown = lost; },
  });
  m.voice.problem = null;
  await m.startVoice();
  assert.equal(m.voice.active, true);
  const { id } = m.voice;
  return { ...m, box, say: (event) => events({ id, event }), exit: (code) => done({ id, code }) };
}

test('words land at the cursor with spaces where they belong', async () => {
  const { composeSpoken } = await load;
  assert.equal(composeSpoken('Fix', 'the date', 'today').value, 'Fix the date today');
  assert.equal(composeSpoken('Fix ', 'the date', '.').value, 'Fix the date.');
  assert.equal(composeSpoken('(', 'maybe', ')').value, '(maybe)');
  assert.equal(composeSpoken('日付', '修正', '').value, '日付修正');
  assert.deepEqual(composeSpoken('a', '  ', 'b'), { value: 'ab', end: 1 });
});

test('live words follow the recognizer, the last pass wins', async () => {
  const { box, say, voice } = await listen('Please ');
  say({ type: 'text', text: 'read plane dates' });
  assert.equal(box.value, 'Please read plane dates');
  say({ type: 'final', text: 'read plain dates' });
  assert.equal(box.value, 'Please read plain dates');
  assert.equal(voice.active, false);
  assert.equal(voice.text, '3 words added');
});

test('words that were on screen stay when the last pass finds none', async () => {
  const { box, say } = await listen('');
  say({ type: 'text', text: 'keep me' });
  say({ type: 'final', text: '' });
  assert.equal(box.value, 'keep me');
});

test('nothing heard: the text and its selection are as before, and it says so', async () => {
  const { box, say, voice } = await listen('replace this word', 8, 12);
  say({ type: 'final', text: '' });
  assert.equal(box.value, 'replace this word');
  assert.deepEqual([box.start, box.end], [8, 12]);
  assert.equal(voice.problem.tone, 'warn');
});

test('cancel puts back what was selected and offers the spoken words', async () => {
  const { box, say } = await listen('replace this word', 8, 12);
  say({ type: 'text', text: 'that' });
  assert.equal(box.value, 'replace that word');
  say({ type: 'cancelled' });
  assert.equal(box.value, 'replace this word');
  assert.equal(box.thrown.value, 'replace that word');
});

test('an error keeps the words and tells the fix', async () => {
  const { box, say, voice } = await listen('');
  say({ type: 'text', text: 'half a sentence' });
  say({ type: 'error', message: 'The microphone was unplugged', fix: 'Plug it in and start again', text: '' });
  assert.equal(box.value, 'half a sentence');
  assert.equal(voice.active, false);
  assert.deepEqual(voice.problem, { tone: 'error', message: 'The microphone was unplugged', fix: 'Plug it in and start again' });
});

test('a process that just ends keeps the words and says why', async () => {
  const { box, say, exit, voice } = await listen('');
  say({ type: 'text', text: 'half a sentence' });
  say({ type: 'stderr', message: 'out of memory' });
  exit(1);
  assert.equal(box.value, 'half a sentence');
  assert.equal(voice.active, false);
  assert.equal(voice.problem.message, 'out of memory');
});

test('without its model voice offers the download, and a failed one stays visible', async () => {
  const { voice, startVoice, downloadVoiceModel } = await load;
  status = { ready: false, state: 'needs_model', offer: { name: 'Model', bytes: 5 } };
  await startVoice();
  events({ id: voice.id, event: { type: 'needs_model', offer: status.offer } });
  assert.equal(voice.active, false);
  assert.equal(voice.model, 'offer');
  assert.equal(await downloadVoiceModel(), false);
  assert.equal(voice.model, 'failed');
  assert.deepEqual(voice.modelError, { message: 'The connection was lost', fix: 'Try again' });
});

test('Esc at once reaches the program, also before it said that it listens', async () => {
  const { voice, startVoice, cancelVoice } = await load;
  calls.length = 0;
  const starting = startVoice();
  const { id } = voice;
  cancelVoice();
  assert.deepEqual(calls, ['cancel']);
  assert.equal(voice.active, false, 'nothing is waited for');
  events({ id, event: { type: 'state', state: 'listening' } });
  await starting;
  assert.equal(voice.active, false);
  assert.equal(voice.problem, null);
});

test('words it was unsure of are named, and it is sent only when the person set that', async () => {
  const { voice, say, doubted } = await listen('');
  const sent = [];
  (await load).setVoiceBox({ read() {}, write() {}, focus() {}, discarded() {}, send: (key) => sent.push(key) });
  say({ type: 'final', text: 'the 🌊 tide table', doubts: [[7, 11]], send: false });
  assert.equal(voice.text, '4 words added, please check “tide”');
  assert.deepEqual(sent, []);
  assert.deepEqual(doubted('a b a', [[0, 1], [4, 5], 'x']), ['a']);
  const again = await listen('');
  (await load).setVoiceBox({ read() {}, write() {}, focus() {}, discarded() {}, send: (key) => sent.push(key) });
  again.say({ type: 'final', text: 'go on', doubts: [], send: true });
  assert.deepEqual(sent, ['chat:1']);
});

test('a download that ends, fails or is stopped leaves no progress behind', async () => {
  const { voice, downloadVoiceModel, cancelVoiceDownload } = await load;
  const bridge = globalThis.window.meccha;
  const clean = () => assert.deepEqual([voice.text, voice.progress, voice.download], ['', null, null]);
  assert.equal(await downloadVoiceModel(), false);
  assert.equal(voice.model, 'failed');
  assert.deepEqual(voice.modelError, { message: 'The connection was lost', fix: 'Try again' });
  clean();
  let stop;
  bridge.voiceDownload = () => new Promise((resolve) => { stop = () => resolve({ ok: false, cancelled: true, error: 'x' }); });
  bridge.voiceDownloadCancel = async () => stop();
  const running = downloadVoiceModel();
  voice.download = { done: 5, total: 10 };
  cancelVoiceDownload();
  assert.equal(await running, false);
  assert.equal(voice.model, 'offer');
  assert.equal(voice.offer.done, 5);
  clean();
  bridge.voiceDownload = async () => ({ ok: true });
  assert.equal(await downloadVoiceModel(), true);
  assert.equal(voice.model, 'ready');
  clean();
});
