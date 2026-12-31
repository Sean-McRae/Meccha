'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

let find;
test.before(async () => {
  globalThis.window = { addEventListener() {} };
  find = await import('../renderer/js/chat/find.js');
});
const hits = (text, query) => find.matchesIn(text, find.pattern(query)).map(([a, b]) => text.slice(a, b));

test('any case, and signs stand for themselves', () => {
  assert.deepEqual(hits('Date, date and DATE', 'date'), ['Date', 'date', 'DATE']);
  assert.deepEqual(hits('a.b axb a.b', 'a.b'), ['a.b', 'a.b']);
  for (const sign of '\\^$.*+?()[]{}|/-&#~`!@%=:;<>,_') assert.deepEqual(hits(`x${sign}y`, `x${sign}y`), [`x${sign}y`], sign);
  assert.deepEqual(hits('ÄRGER ärger', 'Ärger'), ['ÄRGER', 'ärger']);
  assert.deepEqual(hits('日本語の日本', '日本'), ['日本', '日本']);
  assert.deepEqual(hits('ok 👍 ok', '👍'), ['👍']);
});

test('places stay right where changing the case changes the length', () => {
  assert.deepEqual(find.matchesIn('İİ date', find.pattern('DATE')), [[3, 7]]);
});

test('quotes and spaces as people type them', () => {
  assert.deepEqual(hits('it’s “so”', "it's \"so\""), ['it’s “so”']);
  assert.deepEqual(hits('one\u00a0two one  two', 'one two'), ['one\u00a0two', 'one  two']);
  assert.deepEqual(hits('one\ntwo', 'one two'), []);
});

test('nothing typed finds nothing', () => {
  assert.equal(find.pattern(''), null);
  assert.equal(find.pattern('   '), null);
  assert.deepEqual(find.matchesIn('a', null), []);
});

test('an offset belongs to the stretch it is in', () => {
  const parts = [{ at: 0 }, { at: 4 }, { at: 9 }];
  assert.deepEqual([0, 3, 4, 8, 9, 50].map((n) => find.partAt(parts, n)), [0, 0, 1, 1, 2, 2]);
});

test('what the bar says', () => {
  assert.equal(find.countText(2, 12), '3 of 12');
  assert.equal(find.countText(-1, 0), 'No results');
  assert.equal(find.countText(-1, 0, true), 'Searching');
});

test('what a closed step holds', () => {
  const has = (block, query, seen) => find.stepHas({ type: 'tool', status: 'ok', ...block }, find.pattern(query), seen);
  const run = { name: 'Bash', input: { command: 'npm test' }, result: 'stdout:\nall green\n\nExit code: 0' };
  assert.equal(has(run, 'green'), true);
  assert.equal(has(run, 'stdout'), false);
  assert.equal(has(run, 'npm'), true);
  assert.equal(has(run, 'npm', 'Ran npm test'), false);
  assert.equal(has({ name: 'Read', input: { file_path: 'a.ts' }, result: '    12\tlet a;' }, '12'), false);
  assert.equal(has({ name: 'Edit', input: { file_path: 'a.ts', old_string: 'x', new_string: 'zebra' }, result: 'Updated a.ts.' }, 'zebra'), true);
  assert.equal(has({ name: 'mcp__a__b', input: { deep: { list: ['needle'] } }, result: '' }, 'NEEDLE'), true);
  assert.equal(find.stepHas({ type: 'thinking', text: 'Perhaps the zone' }, find.pattern('zone')), true);
});

test('a message that is not on the page reads as it would there', () => {
  const read = (msg) => find.textOf(msg);
  assert.equal(read({ role: 'user', text: 'Look at\nthis', attachments: [{ name: 'plan.pdf' }] }), 'plan.pdf\nLook at\nthis');
  const reply = { role: 'assistant', blocks: [{ type: 'text', text: 'All **of** it, see [the plan](plan.md).\n\n- one\n- two\n\n```js\nconst a = 1;\n```' }, { type: 'tool', name: 'Bash', input: { command: 'npm test' }, result: 'needle here', status: 'done' }] };
  assert.match(read(reply), /^All of it, see the plan\.\none\ntwo\nconst a = 1;\n.*npm test$/);
});

test('a message is passed over only when the words cannot be in it', () => {
  const may = (raw, words) => find.mayHold(raw, find.pattern(words));
  assert.equal(may('the bold word', 'BOLD  word'), true);
  assert.equal(may('the bold word', 'bold words'), false);
  assert.equal(may('caf&eacute;', 'café'), true);
  assert.equal(may('anything', '=>'), true, 'signs alone are looked for in earnest');
});

test('a step that got its result is read again', () => {
  const block = { type: 'tool', name: 'Bash', status: 'running', input: { command: 'x' }, result: '' };
  assert.equal(find.stepHas(block, find.pattern('done')), false);
  Object.assign(block, { status: 'ok', result: 'done' });
  assert.equal(find.stepHas(block, find.pattern('done')), true);
});
