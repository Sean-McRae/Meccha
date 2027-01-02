'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/chat-list.js');
const at = (...parts) => new Date(...parts).getTime();
const NOW = at(2026, 2, 18, 14, 30); // a Wednesday

test('in the sidebar a time is as short as it can be', async () => {
  const { briefTime } = await load();
  assert.equal(briefTime(at(2026, 2, 18, 9, 0), NOW), '5 h');
  assert.equal(briefTime(at(2026, 2, 17, 6, 0), at(2026, 2, 18, 14, 30)), '1 d');
  assert.equal(briefTime(at(2026, 2, 12, 8, 0), NOW), '6 d');
  assert.equal(briefTime(at(2026, 1, 2, 8, 0), NOW), '2 Feb');
  assert.equal(briefTime(0, NOW), '');
  assert.equal(briefTime(1, NOW), '', 'a time that was never written down is no year 1969');
});

test('times are relative while recent and dates when old', async () => {
  const { shortTime } = await load();
  const say = (when) => shortTime(when, NOW);
  assert.equal(say(NOW - 20e3), 'now');
  assert.equal(say(NOW + 5e3), 'now'); // a clock that was set back
  assert.equal(say(NOW - 3 * 60e3), '3 min');
  assert.equal(say(NOW - 59.9 * 60e3), '59 min');
  assert.equal(say(at(2026, 2, 18, 9, 0)), '5 h');
  assert.equal(say(at(2026, 2, 18, 0, 5)), '14 h');
  assert.equal(say(at(2026, 2, 17, 23, 50)), 'Yesterday');
  assert.equal(say(at(2026, 2, 16, 23, 50)), 'Mon');
  assert.equal(say(at(2026, 2, 12, 8, 0)), 'Thu');
  assert.equal(say(at(2026, 2, 11, 8, 0)), '11 Mar'); // not "Wed": that is today
  assert.equal(say(at(2025, 11, 9)), '9 Dec');
  assert.equal(say(at(2024, 5, 9)), 'Jun 2024');
  assert.equal(say(0), '');
  assert.equal(say(NaN), '');
});

test('just after midnight, two hours ago is not yesterday', async () => {
  const { shortTime } = await load();
  assert.equal(shortTime(at(2026, 2, 17, 23, 10), at(2026, 2, 18, 1, 20)), '2 h');
});

test('days are counted by the calendar when the clocks change', async () => {
  const { shortTime } = await load();
  // Whatever zone this runs in, every day of the year has a yesterday.
  for (let d = 1; d <= 365; d += 1) assert.equal(shortTime(at(2026, 0, d - 1, 1, 0), at(2026, 0, d, 23, 0)), 'Yesterday');
});

const chat = (id, updatedAt, fields = {}) => ({ id, title: id, workspace: '/a', updatedAt, messages: [], ...fields });
const session = (id, time, title = id) => ({ id, title, updated_at: new Date(time).toISOString() });

test('chats and saved sessions are one list in time order', async () => {
  const { mergeEntries } = await load();
  const list = mergeEntries([chat('old', NOW - 9e6), chat('new', NOW)], [session('s1', NOW - 5e6), session('gone', NOW)], '/a', ['gone']);
  assert.deepEqual(list.map((e) => e.key), ['new', 'session:s1', 'old']);
  assert.equal(list[1].kind, 'session');
  assert.equal(list[1].path, '/a');
});

test('a session without a title or a time still has a row', async () => {
  const { mergeEntries } = await load();
  const [entry] = mergeEntries([], [{ id: 'x', title: '  ' }], '/a');
  assert.equal(entry.title, 'Untitled chat');
  assert.equal(entry.at, 0);
});

test('five rows, then more, and the open chat is always there', async () => {
  const { cutEntries, nextLimit, PAGE } = await load();
  const entries = Array.from({ length: 12 }, (_, i) => ({ key: `c${i}` }));
  assert.deepEqual([PAGE, nextLimit(5), nextLimit(10)], [5, 10, 20]);
  assert.equal(cutEntries(entries, 5).more, 7);
  const cut = cutEntries(entries, 5, 'c9');
  assert.deepEqual(cut.shown.map((e) => e.key), ['c0', 'c1', 'c2', 'c3', 'c4', 'c9']);
  assert.equal(cut.more, 6);
  assert.equal(cutEntries(entries, 5, 'c2').shown.length, 5);
  assert.equal(cutEntries(entries, 20).more, 0);
});

test('the model: pinned apart, closed folders keep their count, folders taken off are left out', async () => {
  const { listModel, chatOrder } = await load();
  const chats = Object.fromEntries(
    [chat('a1', 3), chat('a2', 5), chat('p1', 1, { pinned: true, pinnedAt: 10 }), chat('p2', 9, { pinned: true, pinnedAt: 4 }), chat('b1', 8, { workspace: '/b' }), chat('x', 9, { workspace: '/gone', pinned: true })].map((c) => [c.id, c])
  );
  const model = listModel({ workspaces: [{ path: '/a' }, { path: '/b', collapsed: true }], chats, sessionsIn: () => [], removed: ['/gone'] });
  assert.deepEqual(model.pinned.map((e) => e.id), ['p1', 'p2']);
  assert.deepEqual(model.folders[0].shown.map((e) => e.id), ['a2', 'a1']);
  assert.equal(model.folders[1].open, false);
  assert.equal(model.folders[1].count, 1);
  assert.deepEqual(chatOrder(model), ['p1', 'p2', 'a2', 'a1']);
});

test('folders nobody opened here stand below, whoever wrote their name how', async () => {
  const { folderKey, listModel, nameFolders } = await load();
  assert.equal(folderKey('\\\\?\\C:\\Code\\Atlas\\'), folderKey('c:/code/atlas'));
  assert.notEqual(folderKey('/home/Atlas'), folderKey('/home/atlas'));
  assert.equal(folderKey('/'), '/');
  // A link and a short name are the folder they lead to.
  nameFolders([['/tmp/atlas', '/private/tmp/atlas'], ['C:\\Users\\ROBIN~1\\atlas', 'C:\\Users\\Robin Hall\\atlas']]);
  assert.equal(folderKey('/tmp/atlas/'), folderKey('/private/tmp/atlas'));
  assert.equal(folderKey('c:/users/robin~1/atlas'), folderKey('C:\\Users\\Robin Hall\\atlas'));
  // Both names open: one folder, with the chats of both, each once.
  const twice = listModel({
    workspaces: [{ path: '/tmp/atlas' }, { path: '/private/tmp/atlas' }],
    chats: { a: { id: 'a', workspace: '/tmp/atlas', title: 'a', updatedAt: 1, messages: [] }, b: { id: 'b', workspace: '/private/tmp/atlas', title: 'b', updatedAt: 2, messages: [] } },
    sessionsIn: () => [{ id: 's1', title: 's', updated_at: '2026-03-01T10:00:00Z' }],
    sessionFolders: ['/private/tmp/atlas'],
  });
  assert.equal(twice.folders.length + twice.others.length, 1);
  assert.equal(twice.folders[0].count, 3);
  nameFolders();
  assert.notEqual(folderKey('/tmp/atlas'), folderKey('/private/tmp/atlas'));
  const sessions = { [folderKey('C:\\code\\atlas')]: [{ id: 's1', title: 'a', updated_at: '2026-03-01T10:00:00Z' }], '/old': [{ id: 's2', title: 'b', updated_at: '2026-01-01T10:00:00Z' }], '/new': [{ id: 's3', title: 'c', updated_at: '2026-02-01T10:00:00Z' }], '/gone': [{ id: 's4', title: 'd' }], '/hid': [{ id: 's5', title: 'e' }] };
  const model = listModel({
    workspaces: [{ path: 'c:\\Code\\atlas' }],
    chats: { k: chat('k', 3, { workspace: '/old' }) },
    sessionsIn: (path) => sessions[folderKey(path)] || [],
    sessionFolders: ['C:\\code\\atlas', '/old', '/new', '/gone', '/hid'],
    removed: ['/gone/'],
    hidden: ['s5'],
  });
  assert.deepEqual(model.folders.map((f) => f.shown.map((e) => e.id)), [['s1']]);
  assert.deepEqual(model.others.map((f) => [f.ws.path, f.open, f.shown.map((e) => e.id)]), [['/new', false, ['s3']], ['/old', false, ['s2', 'k']]]);
});

test('next and previous go round', async () => {
  const { neighbour } = await load();
  assert.equal(neighbour(['a', 'b', 'c'], 'c', 1), 'a');
  assert.equal(neighbour(['a', 'b', 'c'], 'a', -1), 'c');
  assert.equal(neighbour(['a', 'b', 'c'], null, 1), 'a');
  assert.equal(neighbour(['a', 'b', 'c'], null, -1), 'c');
  assert.equal(neighbour([], null, 1), null);
});

test('a dragged folder lands where the line was', async () => {
  const { moveItem } = await load();
  assert.deepEqual(moveItem(['a', 'b', 'c'], 0, 3), ['b', 'c', 'a']);
  assert.deepEqual(moveItem(['a', 'b', 'c'], 2, 0), ['c', 'a', 'b']);
  assert.deepEqual(moveItem(['a', 'b', 'c'], 0, 2), ['b', 'a', 'c']);
  assert.deepEqual(moveItem(['a', 'b', 'c'], 1, 1), ['a', 'b', 'c']);
});

test('a folder with tens of thousands of saved chats is sorted once, not whenever the list is drawn', async () => {
  const { listModel } = await load();
  let read = 0;
  const many = Array.from({ length: 30000 }, (_, i) => ({ id: `s${i}`, title: `s${i}`, get updated_at() { read += 1; return new Date(NOW - i * 1000).toISOString(); } }));
  const draw = (hidden, chats = {}) => listModel({ workspaces: [{ path: '/a' }], chats, sessionsIn: () => many, hidden, currentId: 'old' });
  const first = draw(['s0', 's2', 'elsewhere']).folders[0];
  assert.deepEqual(first.shown.map((e) => e.id), ['s1', 's3', 's4', 's5', 's6']);
  assert.deepEqual([first.count, first.more], [29998, 29993]);
  const before = read;
  const next = draw([], { a: chat('a', NOW), old: chat('old', 1) }).folders[0];
  assert.deepEqual(next.shown.map((e) => e.id), ['a', 's0', 's1', 's2', 's3', 'old'], 'the open one is there, however old');
  assert.deepEqual([next.count, next.more, read], [30002, 29996, before]);
});
