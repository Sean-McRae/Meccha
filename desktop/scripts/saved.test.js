'use strict';

// What the program keeps of a conversation, as the window shows it, and how
// it comes together with what the window has.

const { test } = require('node:test');
const assert = require('node:assert/strict');

globalThis.window = { addEventListener() {}, meccha: { initial: {} } };
const load = () => import('../renderer/js/chat/saved.js');

const T = Date.parse('2026-03-02T10:00:00Z');
const at = (minutes) => new Date(T + minutes * 60e3).toISOString();
const asks = (text, m, extra = {}) => ({ role: 'user', content: [{ type: 'text', text }], said: text, at: at(m), ...extra });
const says = (text, m) => ({ role: 'assistant', content: [{ type: 'text', text }], at: at(m) });
const calls = (id, m) => ({ role: 'assistant', content: [{ type: 'tool_use', id, name: 'Read', input: { file_path: 'a.txt' } }], at: at(m) });
const back = (id, content, m, bad = false) => ({ role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content, is_error: bad }], at: at(m) });
const CUT = '[The reply stops here: the session ended while it was being written.]';
const DANGLING = 'This tool call did not finish: the session ended before it returned.';
/** In short: "you: …", "summed up", what a step came to. */
const read = (messages) => messages.map((m) => (m.role === 'user' ? `you: ${m.text}` : `${m.blocks.map((b) => (b.type === 'summary' ? '|' : b.type === 'tool' ? b.status : b.type === 'user' ? `(${b.text})` : b.text)).join(' ')}${m.stopped ? ' stopped' : ''}`));

test('what other agents wrote stands where it was read, and is nobody else’s words', async () => {
  const { messagesFromCli } = await load();
  const word = (from, text) => `<agent-word from="${from}">\n${text}\n</agent-word>`;
  const got = messagesFromCli({ messages: [
    asks('go', 0),
    { role: 'user', content: [{ type: 'text', text: word('h1 «Read the dates»', 'Line 41') }], said: '', at: at(1) },
    { role: 'assistant', content: [{ type: 'tool_use', id: 'k', name: 'Tell', input: { to: 'h1', text: 'Sure?', answer: true } }], at: at(2) },
    back('k', word('h1 «Read the dates»', 'Yes'), 3),
    says('done', 4),
    asks(word('h1', 'quoted by me'), 5),
    says('ok', 6),
  ] });
  assert.deepEqual(got.map((m) => (m.blocks || [{ type: 'you' }]).map((b) => `${b.type}${b.type === 'word' ? ` ${b.what}: ${b.text}` : ''}`)), [['you'], ['word Read the dates: Line 41', 'tool', 'word Read the dates: Yes', 'text'], ['you'], ['text']]);
  assert.equal(got[1].blocks[1].result, '');
});

test('all of it: a summary is a line in the reply, what was said meanwhile is in it too, Meccha’s own words are nobody’s', async () => {
  const { messagesFromCli } = await load();
  const got = messagesFromCli({
    meta: { model: 'm' },
    messages: [asks('build it', 0), calls('t1', 1), back('t1', 'text', 1), asks('blue', 2, { steer: true }), says('built', 2), { type: 'summary', text: 'Built it.', at: at(3) }, { role: 'user', content: [{ type: 'text', text: '<turn_context>…' }], said: '', at: at(3) }, says('and checked', 4), asks('thanks', 5), says('sure', 5)],
  });
  assert.deepEqual(read(got), ['you: build it', 'ok (blue) built | and checked', 'you: thanks', 'sure']);
  assert.equal(got[1].blocks[3].text, 'Built it.');
  assert.deepEqual([got[0].at, got[1].startedAt, got[1].endedAt, got[1].model], [T, T + 60e3, T + 240e3, 'm']);
});

test('one that did not end is stopped, also before its first word; one in the middle too', async () => {
  const { messagesFromCli } = await load();
  assert.deepEqual(read(messagesFromCli({ messages: [asks('a', 0)] })), ['you: a', ' stopped']);
  assert.deepEqual(read(messagesFromCli({ messages: [asks('a', 0), says(`half\n\n${CUT}`, 1)] })), ['you: a', 'half stopped']);
  assert.deepEqual(read(messagesFromCli({ messages: [asks('a', 0), says('half\n\n[The user stopped this reply here.]', 1), asks('b', 2), says('done', 3)] })), ['you: a', 'half stopped', 'you: b', 'done']);
  assert.deepEqual(read(messagesFromCli({ messages: [asks('a', 0), calls('t', 1), back('t', DANGLING, 1, true)] })), ['you: a', 'stopped stopped']);
  assert.deepEqual(read(messagesFromCli({ messages: [asks('a', 0), calls('t', 1), back('t', 'no such file', 1, true), says('gone', 2)] })), ['you: a', 'error gone']);
  assert.deepEqual(messagesFromCli({ messages: [] }), []);
});

test('a program from before the times: words are read as they stand, wrapped ones are Meccha’s', async () => {
  const { messagesFromCli } = await load();
  assert.deepEqual(read(messagesFromCli({ messages: [{ role: 'user', content: 'hi' }, { role: 'assistant', content: 'hello' }, { role: 'user', content: [{ type: 'text', text: '<environment>\nx' }] }] })), ['you: hi', 'hello']);
});

test('what only the program has comes in front and behind; what the window has stays its own', async () => {
  const { joinWhole, messagesFromCli } = await load();
  const all = messagesFromCli({ messages: [asks('one', 0), says('1', 1), { type: 'summary', text: 's', at: at(2) }, asks('two', 10), says('2', 11), asks('three', 20), says('3', 21)] });
  // Opened by an older window, with the live part only, and gone on with there.
  const own = [{ role: 'user', text: '<conversation_summary>' }, { role: 'assistant', blocks: [], done: true }, { role: 'user', text: 'two', at: T + 10 * 60e3 - 300, files: 1 }, { role: 'assistant', done: true, startedAt: T + 10 * 60e3, endedAt: T + 11 * 60e3 + 900, blocks: [{ type: 'text', text: '2' }], meta: { costUsd: 1 } }];
  const joined = joinWhole(own, all);
  assert.deepEqual(read(joined.messages), ['you: one', '1 |', 'you: two', '2', 'you: three', '3']);
  assert.equal(joined.messages[2], own[2]);
  assert.equal(joined.before, 0);
  assert.equal(joinWhole(joined.messages, all), null, 'a second time nothing is new');
  // Nothing of its own: all of it.
  assert.deepEqual(joinWhole([{ role: 'user', text: 'x' }], all), { messages: all, before: 5 });
  assert.equal(joinWhole([], []), null);
});

test('a reply the window went away from, and one read while it was written, are taken whole', async () => {
  const { joinWhole, messagesFromCli } = await load();
  const all = messagesFromCli({ messages: [asks('go', 0.1), says('a long answer to the end', 3)] });
  const own = [{ role: 'user', text: 'go', at: T }, { role: 'assistant', startedAt: T, stopped: true, done: true, blocks: [{ type: 'text', text: 'a long' }] }];
  assert.deepEqual(read(joinWhole(own, all).messages), ['you: go', 'a long answer to the end']);
  // The window has more than the program wrote down: that stays.
  own[1].blocks[0].text = 'a long answer to the end, and one more word';
  assert.equal(joinWhole(own, all), null);
  const early = messagesFromCli({ messages: [asks('go', 0.1), says(`a long\n\n${CUT}`, 1)] });
  assert.deepEqual(read(joinWhole(early, all).messages), ['you: go', 'a long answer to the end']);
});

test('the window’s own reply is not read again; a turn from elsewhere is, also right after it', async () => {
  const { isOwn, joinWhole, messagesFromCli } = await load();
  const messages = [{ role: 'user', text: 'go', at: T }, { role: 'assistant', startedAt: T, endedAt: T + 2400, done: true, blocks: [{ type: 'text', text: 'All\n\ndone.' }] }];
  // The program cuts the time to whole seconds.
  const wrote = (seconds, count, last_reply, extra) => ({ updated_at: new Date(T + seconds * 1e3).toISOString(), message_count: count, last_reply, unfinished: false, ...extra });
  const replied = { messages, updatedAt: T + 2400, seenCount: 2, seenFor: T - 60e3 };
  assert.equal(isOwn(replied, wrote(2, 4, 'All done.')), true, 'its own reply, seen for the first time');
  assert.equal(isOwn(replied, wrote(2, 6, 'All done.', { elsewhere: true })), false, 'somebody is at work there');
  assert.equal(isOwn(replied, wrote(4, 6, null, { unfinished: true })), false, 'killed there, seconds after it');
  assert.equal(isOwn(replied, wrote(2, 6, 'Short.')), false, 'a short one, over in the same second');
  assert.equal(isOwn(replied, wrote(3, 6, 'All done.')), false, 'the same words, but later');
  const seen = { ...replied, seenCount: 4, seenFor: replied.updatedAt };
  assert.equal(isOwn(seen, wrote(2, 4, 'All done.')), true);
  assert.equal(isOwn(seen, wrote(2, 6, 'All done.')), false, 'more messages and no reply here since');
  // Read, both come to the screen.
  const mine = [asks('go', 0), says('All\n\ndone.', 0.03)];
  assert.deepEqual(read(joinWhole(messages, messagesFromCli({ messages: [...mine, asks('more', 0.05), says(`half\n\n${CUT}`, 0.08)] })).messages).slice(2), ['you: more', 'half stopped']);
  assert.deepEqual(read(joinWhole(messages, messagesFromCli({ messages: [...mine, asks('more', 0.05), says('Short.', 0.06)] })).messages).slice(2), ['you: more', 'Short.']);
  // Killed before a word was written: a reply that stopped, to try again.
  assert.deepEqual(read(joinWhole(messages, messagesFromCli({ messages: [...mine, asks('more', 0.05)] })).messages).slice(2), ['you: more', ' stopped']);
});
