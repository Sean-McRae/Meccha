// The rows behind a command's facts, the points to go back to and the first
// line of a mission: read without a page.
const test = require('node:test');
const assert = require('node:assert/strict');

const facts = import('../renderer/js/forms/facts.js');

test('rows are found in any list, with their names, states and what can be done', async () => {
  const { factLists, standsIn, typedOf } = await facts;
  const held = factLists({ kind: 'held', held: [{ id: 'H1', tool: 'Bash', target: 'npm publish', reason: 'Publishes outside', at: '2026-03-01T10:00:00Z', actions: [{ label: 'Approve', line: '/mission approve H1' }, { label: 'broken' }] }] });
  assert.equal(held[0].heading, 'May Meccha do this?');
  assert.deepEqual([held[0].rows[0].title, held[0].rows[0].code, held[0].rows[0].detail], ['npm publish', true, 'Publishes outside']);
  assert.deepEqual(held[0].rows[0].actions, [{ label: 'Yes', line: '/mission approve H1' }]);
  const { actionsOf } = await facts;
  const answers = ['approve', 'always', 'deny'].map((word) => ({ label: 'Theirs', line: `/mission ${word} H1` }));
  assert.deepEqual(actionsOf({ reason: 'Changes a cluster', actions: answers }).map((a) => a.label), ['Yes', 'Yes, and don’t ask again in this mission', 'No']);
  const unknown = factLists({ kind: 'something new', things: [{ name: 'One', status: 'in_progress' }] });
  assert.deepEqual([unknown[0].heading, unknown[0].rows[0].title, unknown[0].rows[0].state], ['', 'One', 'In progress']);
  assert.equal(standsIn({ kind: 'held', held: [{ target: 'npm publish', actions: [{ label: 'Approve', line: '/mission approve H1' }] }] }), true);
  assert.equal(standsIn({ kind: 'talk', people: [{ name: 'scout', ask: '/inbox post @scout ' }] }), true);
  assert.equal(standsIn({ kind: 'mission', goal: 'x', decisions: [{ question: 'q', actions: [{ label: 'a', line: '/a' }] }] }), false, 'a goal has more to say than its lists');
  assert.deepEqual(typedOf({ answer: '/inbox settle q1 ' }), { label: 'In your words', line: '/inbox settle q1 ' });
  assert.deepEqual(typedOf({ actions: [{ label: 'Overrule: B', line: '/mission overrule D1 B' }] }), { label: 'Something else', line: '/mission overrule D1 ' });
  for (const nothing of [{ answer: null }, { change: 'not a line ' }, { reply: '/inbox reply t1' }, {}]) assert.equal(typedOf(nothing), null);
  for (const nothing of [null, {}, { held: [] }, { held: ['text'] }, { a: 1 }, { actions: [{ label: 'Pause', line: '/mission pause' }] }]) assert.equal(standsIn(nothing), false);
});

test('what cannot be put back asks once more', async () => {
  const { isFinal } = await facts;
  for (const line of ['/mission clear', '/browser forget', '/plugins remove notes']) assert.equal(isFinal(line), true, line);
  for (const line of ['/mission pause', '/mission edit goal remove the old rows', '/mission approve H1']) assert.equal(isFinal(line), false, line);
});

test('every line of a page is a command, and every button leads on', async () => {
  const { PAGES } = await import('../renderer/js/forms/pages.js');
  for (const [name, page] of Object.entries(PAGES)) {
    assert.equal(new Set(page.tabs.map((t) => t.id)).size, page.tabs.length, name);
    for (const tab of page.tabs) {
      assert.ok(tab.line === null || /^\/[a-z]/.test(tab.line), `${name}#${tab.id}`);
      for (const it of [...(tab.buttons || []), ...(tab.more || []).flatMap((m) => m.more || [m])]) assert.ok(it.separator || it.open || page.tabs.some((t) => t.id === it.tab) || /^\/[a-z]/.test(it.line), it.label);
      if (tab.fields) assert.match(tab.fields.line(Object.fromEntries(tab.fields.names.map((n) => [n.name, 'x y']))), /^\/[a-z]+( [a-z]+)? .*x y/);
    }
  }
});

test('a point to go back to has what the program and the window know of it', async () => {
  const { pointsOf, withIds } = await import('../renderer/js/forms/rewind.js');
  const said = (text, at) => ({ role: 'user', text, at });
  const edit = { role: 'assistant', done: true, blocks: [{ type: 'tool', id: 't', name: 'Write', input: { file_path: '/w/a.txt', content: 'x' }, status: 'ok', result: '' }] };
  const points = pointsOf([said('Go on', 1), edit, said('Write the tests too', 2), said('Go on', 3)], '/w');
  assert.deepEqual(points.map((p) => [p.text, p.files.length]), [['Go on', 0], ['Write the tests too', 0], ['Go on', 1]]);
  const line = (id, scope) => ({ label: scope, line: `/rewind ${id} ${scope}` });
  const both = withIds(points, [{ id: 'p3', prompt: 'Go on', files: [], actions: [line('p3', 'conversation')] }, { id: 'p0', prompt: 'Said elsewhere', time: '2026-03-01T10:00:00Z', files: [{ path: '/w/b', name: 'b' }] }, { id: 'p1', prompt: 'Go on', files: [{ path: '/w/a.txt', name: 'a.txt' }], actions: [line('p1', 'all'), line('p1', 'diff'), line('p1', 'code')] }]);
  assert.deepEqual(both.map((p) => [p.id, p.at > 9 ? 'its own time' : p.at, p.files.length, p.names.length]), [['p3', 3, 0, 0], ['p0', 'its own time', 0, 1], ['p1', 1, 1, 1]]);
  assert.deepEqual(both.map((p) => p.scopes), [['conversation'], [], ['all', 'code']]);
});

test('a mission is started with all that was filled in', async () => {
  const { missionLine } = await import('../renderer/js/forms/start-mission.js');
  assert.equal(missionLine({ goal: 'Read dates\n the same way ', done: 'the tests pass', time: '3 hours', not: '' }), '/mission Read dates the same way. It is done when: the tests pass. Time for it: 3 hours.');
  assert.equal(missionLine({ goal: 'Look at the orders', sends: 'a report to Anna in Mail' }), '/mission Look at the orders. It is to send: a report to Anna in Mail.');
});

test('an answer that only says there is nothing is known as such, for every form', async () => {
  const { saysNothing, factWords } = await facts;
  const fs = require('node:fs');
  const lines = fs.readFileSync(require('node:path').join(__dirname, 'fixtures/live/commands.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l));
  const answer = (line) => {
    const { id } = lines.find((l) => l.in && l.in.type === 'command' && l.in.line === line).in;
    const said = lines.map((l) => l.out).filter((e) => e && e.type === 'output' && e.id === id);
    return { ok: true, markdown: said.map((e) => e.markdown).join(''), data: said.map((e) => e.data).filter(Boolean) };
  };
  for (const line of ['/inbox', '/inbox history', '/inbox who', '/catchup', '/digest', '/subagents', '/org', '/mission decisions', '/mission held']) assert.equal(saysNothing(answer(line)), true, line);
  for (const line of ['/diff', '/checkpoints', '/context', '/cost', '/status', '/mission config']) assert.equal(saysNothing(answer(line)), false, line);
  assert.equal(saysNothing({ ok: false, markdown: 'No model is connected', data: [] }), false, 'a fault is told');
  assert.equal(saysNothing({ ok: true, markdown: 'No tests failed\n\nAll 13 passed', data: [] }), false);
  for (const line of ['/context', '/cost', '/status', '/mission config']) {
    const { data, markdown } = answer(line);
    const rows = factWords(data[0], markdown);
    assert.ok(rows.length > 1, line);
    assert.doesNotMatch(JSON.stringify(rows), /undefined|NaN|null|settings\.json|\/compact|\/memory/, line);
  }
  // What only the words say is not lost: the price, the branch, a fault in the connection.
  const priced = Object.fromEntries(factWords({ kind: 'usage', usage: { input_tokens: 6000, output_tokens: 200 } }, '## Tokens\n\n6.0k in · 200 out · $0.12 · since you resumed it'));
  assert.deepEqual([priced.Price, priced.Counted], ['$0.12', 'Since this chat was opened again']);
  const status = Object.fromEntries(factWords({ kind: 'status', model: 'large', mode: 'default', folder: '/play', usage: null }, '- **model:** ⚠ No key is set → /provider\n- **folder:** /play · main · 3 files changed'));
  assert.deepEqual([status.Model, status.Folder], ['⚠ No key is set', '/play, main, 3 files changed']);
  assert.equal(Object.fromEntries(factWords(answer('/context').data[0], answer('/context').markdown))['Its tools'], '923 tokens, 9 tools');
  assert.equal(factWords({ kind: 'constructor' }), null);
});
