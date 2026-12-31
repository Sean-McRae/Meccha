'use strict';

// What the program says of its searches and pages, as the window keeps it.

const { test, before } = require('node:test');
const assert = require('node:assert/strict');

let web;
let pictures;
before(async () => {
  globalThis.window = { addEventListener() {}, meccha: { initial: {} } };
  await import('../renderer/js/chat/transcript.js');
  web = await import('../renderer/js/chat/web.js');
  pictures = await import('../renderer/js/chat/pictures.js');
});

const hit = (n) => ({ title: `T${n}`, url: `https://example.org/${n}`, text: `words ${n}` });
const say = (list, id, state, fields = {}) => web.webWith(list, { type: 'web', id, kind: 'search', query: 'q', state, ...fields });

test('a search as it goes on, and what is said late', () => {
  let list = say([], 's', 'asked');
  list = say(list, 's', 'found', { place: 'A', results: [hit(1), { title: 'no address' }] });
  list = say(list, 's', 'found', { place: 'B', results: [hit(2)] });
  assert.deepEqual([list.length, list[0].state, list[0].places, list[0].results.map((r) => r.title)], [1, 'found', ['A', 'B'], ['T1', 'T2']]);
  list = say(list, 's', 'done', { results: [hit(2)] });
  assert.deepEqual(list[0].results.map((r) => r.title), ['T2'], 'in the end those the model was given');
  list = say(list, 's', 'picture', { path: 'a.jpg', width: 4, height: 3, place: 'A' });
  assert.deepEqual([list[0].state, list[0].picture.path], ['done', 'a.jpg']);
  assert.equal(say(list, 's', 'found')[0].state, 'done');
  assert.deepEqual(say(say([], 's', 'found', { results: [hit(1)] }), 's', 'done', { results: null })[0].results.map((r) => r.title), ['T1'], 'an earlier answer: what came in stays');
  const [shown] = pictures.picturesOf({ type: 'tool', id: 't', name: 'WebSearch', input: {}, status: 'ok', web: list }, '');
  assert.deepEqual([shown.path, shown.words], ['a.jpg', 'Searched for q in the browser']);
});

test('what goes on belongs to a step that runs in the reply that runs', () => {
  const step = (status) => ({ type: 'tool', id: 't', status, web: say([], 's', 'asked') });
  const chat = (status, done) => ({ messages: [{ role: 'user' }, { role: 'assistant', done, blocks: [step(status)] }] });
  assert.equal(web.webOf(chat('running', false)).live, true);
  assert.equal(web.webOf(chat('ok', false)).live, false, 'over with its step');
  assert.equal(web.webOf(chat('running', true)).live, false);
  assert.equal(web.webOf({ messages: [{ role: 'assistant', blocks: [] }] }), null);
  assert.equal(web.webOf(null), null);
  const beside = { messages: [{ role: 'assistant', done: false, blocks: [], web: say([], 'b', 'asked') }] };
  assert.deepEqual([web.webOf(beside).items[0].id, web.webOf(beside).live], ['b', true], 'looked up beside the steps');
  const helper = (running, later = []) => ({ live: { agents: [{ id: 'h', running }] }, messages: [{ role: 'assistant', done: true, blocks: [{ type: 'tool', id: 't', status: 'ok', web: [{ ...say([], 'x', 'asked')[0], agentId: 'h', begun: 1 }] }] }, ...later] });
  assert.deepEqual([web.webOf(helper(true)).live, web.webOf(helper(false)).live], [true, false], 'a helper goes on after the reply');
  const later = [{ role: 'assistant', done: true, blocks: [{ type: 'tool', id: 'u', status: 'ok', web: say([], 'y', 'done') }] }];
  assert.deepEqual([web.webOf(helper(true, later)).items.map((it) => it.id), web.webOf(helper(false, later)).items.map((it) => it.id)], [['x', 'y'], ['y']]);
  assert.notEqual(web.webSignature(web.webOf(chat('running', false))), web.webSignature(web.webOf(chat('ok', false))));
});

test('the newest is in front, long enough to be read', () => {
  const items = [{ id: 'a', live: true }, { id: 'b', live: true }, { id: 'c', live: false }];
  assert.deepEqual(web.inFront(items, new Map(), 1000).ids, ['b']);
  assert.deepEqual(web.inFront(items, new Map([['a', 500]]), 1000), { ids: ['a'], again: web.HOLD - 500 });
  assert.deepEqual(web.inFront(items, new Map([['a', 500]]), 5000), { ids: ['b'], again: 0 });
  assert.deepEqual(web.inFront(items, new Map([['c', 900]]), 1000, 4).ids, ['c', 'b', 'a'], 'side by side');
  assert.deepEqual(web.inFront(items, new Map(), 1000, 1).ids, ['b']);
  assert.deepEqual(web.inFront([{ id: 'x' }, { id: 'y' }], new Map(), 0, 3).ids, ['y'], 'at the end the last one');
});

test('why something failed in a word, and what came instead', () => {
  const page = (id, fields = {}) => ({ id, kind: 'page', url: `https://${id}.example`, state: 'done', page: `${id}.json`, changed: 5, results: [], ...fields });
  const failed = (note, kind = 'page') => web.whyFailed({ kind, note }).word;
  assert.deepEqual(['WebFetch got HTTP 403 for x.', 'WebFetch got HTTP 404 for x. The page does not exist.', 'WebFetch timed out fetching x.', 'WebFetch got HTTP 503 for x.', 'broken', ''].map((note) => failed(note)), ['Blocked', 'Not there', 'Too slow', 'Site is down', 'Failed', 'Failed']);
  assert.equal(web.whyFailed({ kind: 'search', note: 'The search took too long.' }).sentence, 'The search took too long.');
  const bad = page('bad', { state: 'failed', page: '', changed: 7 });
  assert.equal(web.wentOn(bad, [bad, page('b', { state: 'failed' }), page('c')]).id, 'c');
  assert.equal(web.wentOn(bad, [page('before', { changed: 3 }), bad]), null, 'what was read before came not instead');
  assert.equal(web.wentOn(bad, [page('beside', { changed: 9 }), bad]).id, 'beside');
  assert.equal(web.wentOn(bad, [bad, page('c', { agentId: 'h' })]), null, 'what a helper read is its own');
});

test('a page is called as it calls itself, else as the search did', () => {
  const search = say([], 's', 'found', { results: [hit(1)] })[0];
  const page = { id: 'p', kind: 'page', url: 'https://example.org/1/#top', at: '', state: 'done', results: [] };
  assert.equal(web.pageTitle(page, [search, page]), 'T1');
  assert.equal(web.pageTitle({ ...page, title: 'Own' }, [search]), 'Own');
  assert.equal(web.wasOpened(web.openedOnes([page]), 'https://example.org/1'), true);
  assert.equal(web.wasOpened(web.openedOnes([{ ...page, state: 'failed' }]), 'https://example.org/1'), false);
  assert.deepEqual(web.address('https://www.example.org/a%20b?c=1'), { host: 'example.org', path: '/a b?c=1' });
  assert.deepEqual(web.address('https://example.org/'), { host: 'example.org', path: '' });
  assert.deepEqual(web.address('nonsense'), { host: 'nonsense', path: '' });
});

test('the text of a page in pieces, with what was taken', () => {
  const read = (...parts) => web.pageBlocks(parts.map(([text, taken]) => ({ text, taken }))).map((b) => `${b.kind}${b.level || b.mark || ''}:${b.spans.map((s) => (s.taken ? `<${s.text}>` : s.text)).join('')}`);
  assert.deepEqual(read(['# A **b**\n\none\ntwo [link](https://x.org/a_(b)) end\n\n- p\n2. q\n---\n', false]), ['h1:A b', 'p:one\ntwo link end', 'li•:p', 'li2.:q']);
  assert.deepEqual(read(['first ', false], ['second\n\nthi', true], ['rd', false]), ['p:first <second>', 'p:<thi>rd'], 'cut in the middle of a line');
  assert.deepEqual(read(['```\na\n\n# b\n```\n| x | y |\n| --- | --- |\n| 1 | 2 |', false]), ['pre:a\n\n# b', 'pre:| x | y |\n| 1 | 2 |']);
  assert.deepEqual(read(['<img src=x onerror=1>', true]), ['p:<<img src=x onerror=1>>'], 'words, whatever they say');
  assert.deepEqual(read(), []);
});
