'use strict';

// What the real program said (fixtures/live, by record-live.js) is what the
// window and the stand-in are held to. The window hears every recording and
// has to come out of it whole; the stand-in is led through the same sessions
// and has to say the same, in the same shapes.

const { test } = require('node:test');
const assert = require('node:assert');
const path = require('node:path');

const { SESSIONS, lead, recording } = require('./record-live.js');

const outs = (lines) => lines.map((l) => l.out).filter(Boolean);
const all = Object.fromEntries(Object.keys(SESSIONS).map((name) => [name, recording(name)]));

// ── Shapes ────────────────────────────────────────────────────────────────

/** What kind of line it is. */
const kindOf = (e) => [e.type, e.subtype, e.type === 'agent' ? e.what || e.kind : e.kind, e.about, e.what && e.type === 'got' ? e.what : '', e.data ? `data ${e.data.kind}` : ''].filter(Boolean).join(' ');

/** Every field of a value with what it may hold: { 'input.command': Set('string') }. */
function shape(value, at = '', out = new Map()) {
  const type = value === null ? 'null' : Array.isArray(value) ? 'list' : typeof value;
  if (at) out.set(at, (out.get(at) || new Set()).add(type));
  // What a tool takes, and what each model used, is named by others.
  if (/(^|\.)(input|modelUsage)$/.test(at)) return out;
  if (type === 'list') value.forEach((v) => shape(v, `${at}[]`, out));
  else if (type === 'object') for (const [name, v] of Object.entries(value)) shape(v, at ? `${at}.${name}` : name, out);
  return out;
}

/** kind → { fields, always }: every field seen, and those that never lacked. */
function shapes(events) {
  const out = new Map();
  for (const event of events) {
    const now = shape(event);
    const had = out.get(kindOf(event));
    if (!had) out.set(kindOf(event), { fields: now, always: new Set(now.keys()) });
    else {
      for (const [name, types] of now) had.fields.set(name, new Set([...(had.fields.get(name) || []), ...types]));
      for (const name of had.always) if (!now.has(name)) had.always.delete(name);
    }
  }
  return out;
}

const real = shapes(Object.values(all).flatMap(outs));

/** Where `events` say something the real program does not, or leave out what it always says. */
function differences(events) {
  const wrong = [];
  for (const [kind, { fields, always }] of shapes(events)) {
    const theirs = real.get(kind);
    if (!theirs) {
      wrong.push(`${kind}: the program says no such thing`);
      continue;
    }
    for (const [name, types] of fields) {
      const known = theirs.fields.get(name);
      if (!known) wrong.push(`${kind}: ${name} is not there`);
      else for (const type of types) if (!known.has(type)) wrong.push(`${kind}: ${name} is ${[...known].join(' or ')}, not ${type}`);
    }
    // An empty list has no entries to compare.
    for (const name of theirs.always) if (!always.has(name) && !name.includes('[]')) wrong.push(`${kind}: ${name} is always there`);
  }
  return wrong;
}

// ── The same story ────────────────────────────────────────────────────────

/** What a session comes to, without what depends on the moment. */
function story(lines) {
  return lines.flatMap(({ in: said, out: e }) => {
    if (said) return ['user', 'command', 'answer', 'interrupt'].includes(said.type) ? [`> ${said.type} ${said.id || ''}`.trim()] : [];
    if (!e) return [];
    if (e.type === 'turn' || e.type === 'steered') return [`${e.type} ${e.id}`];
    if (e.type === 'ask') return [`ask ${e.kind} ${e.tool || ''} ${e.title || ''} ${e.prompt || ''}`.trim()];
    if (e.type === 'ask_closed') return [`closed ${e.why}`];
    if (e.type === 'assistant') return e.message.content.map((c) => `${c.type} ${c.text || c.name || ''}`.trim());
    if (e.type === 'user') return e.message.content.filter((c) => c.type === 'tool_result').map((c) => `came back ${c.is_error ? 'bad' : 'good'}`);
    if (e.type === 'result') return [`result ${e.subtype} ${e.is_error} ${e.num_turns} ${e.result}`];
    if (e.type === 'draft') return [`draft ${e.text}`];
    if (e.type === 'output' && e.done) return [`command ${e.id} ${e.ok}`];
    return [];
  });
}

const standIn = { file: process.execPath, args: [path.join(__dirname, 'fake-live.js')] };
// What it can play from beginning to end.
for (const name of ['reply', 'asks', 'steer', 'helpers', 'pair', 'polish', 'typed', 'again']) {
  test(`the stand-in says what the program says: ${name}`, { concurrency: true }, async () => {
    const { lines, failed } = await lead(standIn, name);
    assert.ifError(failed);
    assert.deepStrictEqual(story(lines), story(all[name]));
    assert.deepStrictEqual(differences(outs(lines)), []);
  });
}

// ── The pictures ──────────────────────────────────────────────────────────

test('the facts in the pictures of the settings are facts the program gives', () => {
  // Never there in a recording: a rule or a secret comes from a longer talk. As in src/interactive/commands.rs.
  const known = { rules: ['number', 'text', 'actions', 'actions[]', 'actions[].label', 'actions[].line'].map((f) => `rules[].${f}`), secrets: ['kind', 'secrets', 'secrets[]', 'secrets[].name', 'secrets[].source', 'secrets[].hosts', 'secrets[].hosts[]'] };
  const names = (data) => [...shape(data).keys()].map((name) => name.replace(/^hooks\.\w+/, 'hooks.EVENT'));
  const seen = {};
  for (const { data } of Object.values(all).flatMap(outs)) if (data && data.kind) seen[data.kind] = new Set([...(seen[data.kind] || known[data.kind] || []), ...names(data)]);
  const wrong = [];
  for (const [line, { data }] of Object.entries(require('./mock-answers.js'))) {
    if (!data) continue;
    const fields = seen[data.kind] || new Set(known[data.kind]);
    for (const name of names(data)) if (!fields.has(name) && !/^rules\[\]$/.test(name)) wrong.push(`${line}: ${name}`);
  }
  assert.deepStrictEqual(wrong, []);
});

// ── The window ────────────────────────────────────────────────────────────

let hear = null;
const went = []; // [name, payload] to the main process
globalThis.window = {
  addEventListener() {},
  meccha: {
    initial: { platform: 'win32', prefs: {} },
    ...Object.fromEntries(['liveOpen', 'liveAhead', 'liveSend', 'liveUnqueue', 'liveInterrupt', 'liveAnswer', 'liveCommand', 'liveSet', 'liveGet', 'liveStopTask', 'liveClose'].map((name) => [name, async (p) => { went.push([name, p]); return { ok: true, run: 1, full: true }; }])),
    onLiveEvent: (cb) => { hear = cb; },
    onLiveStderr() {},
    onLiveClosed() {},
    sessionsList: async () => ({ ok: true, sessions: [] }),
    storeLoad: async () => null,
    storeSave: async () => ({ ok: true, missing: [] }),
    storeSaveNow: () => ({ ok: true, missing: [] }),
    notify: async () => {},
  },
};
const parts = (async () => {
  const store = await import('../renderer/js/state.js');
  const engine = await import('../renderer/js/chat/engine.js');
  engine.installEngine();
  return { store, engine };
})();

/** A recorded session in the window: what went in is done by the person here, what came out is heard. */
async function replay(name) {
  const { store, engine } = await parts;
  Object.assign(store.state, store.migrate({ workspaces: [{ path: '/play', name: 'play' }] }));
  const chat = store.createChat();
  const ids = new Map(); // the recording's id → the window's
  const mine = (e) => (Array.isArray(e.ids) ? { ...e, ids: e.ids.map((id) => ids.get(id) || id) } : ids.has(e.id) && e.type !== 'ask' && e.type !== 'ask_closed' ? { ...e, id: ids.get(e.id) } : e);
  for (const { in: said, out: event } of all[name]) {
    if (event) hear({ chat: chat.id, run: 1, events: [mine(event)] });
    if (!said) continue;
    if (said.type === 'user') await engine.send(said.text, { when: said.when, plain: true });
    else if (said.type === 'command') await engine.command(said.line);
    else if (said.type === 'answer') await engine.answer(chat.id, said.id, said);
    else if (said.type === 'interrupt') engine.stop(chat.id);
    else if (said.type === 'unqueue') engine.unqueue(chat.id, ids.get(said.id));
    if (said.type === 'user' || said.type === 'command') ids.set(said.id, went.findLast(([n]) => n === 'liveSend' || n === 'liveCommand')[1].id);
  }
  return { chat, engine };
}

for (const name of Object.keys(all)) {
  test(`the window comes out of it whole: ${name}`, async () => {
    const { chat, engine } = await replay(name);
    assert.deepStrictEqual([engine.isRunning(chat.id), chat.asks, chat.queue || []], [false, [], []]);
    assert.ok(chat.messages.every((m) => m.role === 'user' || m.done), 'something is never done');
    assert.ok(!chat.messages.some((m) => m.error), JSON.stringify(chat.messages.find((m) => m.error)));
    assert.ok(!chat.live.agents.some((a) => a.running || a.parentId), 'a helper of the chat itself');
    const lines = all[name];
    const commands = lines.filter((l) => l.in && l.in.type === 'command').map((l) => l.in);
    const ended = (id) => outs(lines).find((e) => e.type === 'output' && e.id === id && e.done);
    assert.deepStrictEqual(chat.messages.filter((m) => m.role === 'command').map((m) => [m.line, m.ok]), commands.map((c) => [c.line, ended(c.id).ok]));
    // Notes are for what stands nowhere else.
    assert.ok(!chat.messages.some((m) => (m.notes || []).some((n) => /^(Steer|Polished) |^Sent polished/.test(n))));
  });
}

const textOf = (m) => m.blocks.filter((b) => b.type === 'text').map((b) => b.text).join('\n');

test('a reply that was stopped has not failed', async () => {
  const { chat } = await replay('asks');
  const stopped = chat.messages.filter((m) => m.stopped);
  assert.deepStrictEqual(stopped.map((m) => [m.error, !!m.failure, textOf(m)]), [[false, false, 'This needs a folder.']]);
});

test('what waited since a stop goes first, and the new message into its reply', async () => {
  const { chat } = await replay('steer');
  const said = chat.messages.filter((m) => m.role === 'user').map((m) => m.text);
  assert.deepStrictEqual(said, ['PLAY: slow STEER', 'PLAY: next one', 'PLAY: endless', 'PLAY: next one']);
  assert.deepStrictEqual(chat.messages.at(-1).blocks.filter((b) => b.type === 'user').map((b) => b.text), ['PLAY: hello']);
});

test('what a reply took is its own, not that of the whole session', async () => {
  const { chat } = await replay('reply');
  assert.deepStrictEqual(chat.messages.filter((m) => m.role === 'assistant').map((m) => m.meta.usage.input_tokens), [1200, 3600]);
  assert.ok(chat.messages.filter((m) => m.role === 'assistant').every((m) => m.model === 'play-large'));
});

test('a mission is a reply, and its report is in it', async () => {
  const { chat } = await replay('mission');
  const at = chat.messages.findIndex((m) => m.line === '/mission PLAY: mission');
  const reply = chat.messages[at + 1];
  assert.strictEqual(reply.role, 'assistant');
  assert.match(textOf(reply), /MISSION-DONE[^]*Mission report/);
  assert.strictEqual(chat.live.mission, null, 'it was cleared at the end');
});

test('clearer words stand under what the person wrote; what was not sent is gone', async () => {
  const { chat } = await replay('polish');
  assert.deepStrictEqual(chat.messages.filter((m) => m.role === 'user').map((m) => [m.text, m.clearer || '']), [['PLAY: polish this', 'PLAY: polished words'], ['PLAY: hello', ''], ['PLAY: polish this', '']]);
});

test('a rewound message is back in the box, and gone from the chat', async () => {
  const { chat } = await replay('back');
  assert.deepStrictEqual(chat.messages.filter((m) => m.role === 'user').map((m) => m.text), ['PLAY: work', 'PLAY: hello']);
});
