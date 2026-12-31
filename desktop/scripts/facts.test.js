// The rows behind a command's facts, the points to go back to and the first
// line of a mission: read without a page.
const test = require('node:test');
const assert = require('node:assert/strict');

const facts = import('../renderer/js/forms/facts.js');

test('rows are found in any list, with their names, states and what can be done', async () => {
  const { factLists, showsFacts } = await facts;
  const held = factLists({ kind: 'held', held: [{ id: 'H1', tool: 'Bash', target: 'npm publish', reason: 'Publishes outside', at: '2026-03-01T10:00:00Z', actions: [{ label: 'Approve', line: '/mission approve H1' }, { label: 'broken' }] }] });
  assert.equal(held[0].heading, 'Waits for your yes');
  assert.deepEqual([held[0].rows[0].title, held[0].rows[0].code, held[0].rows[0].detail], ['npm publish', true, 'Publishes outside']);
  assert.deepEqual(held[0].rows[0].actions, [{ label: 'Approve', line: '/mission approve H1' }]);
  const unknown = factLists({ kind: 'something new', things: [{ name: 'One', status: 'in_progress' }] });
  assert.deepEqual([unknown[0].heading, unknown[0].rows[0].title, unknown[0].rows[0].state], ['', 'One', 'In progress']);
  assert.equal(showsFacts({ kind: 'mission', goal: 'x', actions: [{ label: 'Pause', line: '/mission pause' }] }), true);
  for (const nothing of [null, {}, { held: [] }, { held: ['text'] }, { a: 1 }]) assert.equal(showsFacts(nothing), false);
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
      for (const it of [...(tab.buttons || []), ...(tab.more || [])]) assert.ok(it.separator || it.open || /^\/[a-z]/.test(it.line), it.label);
      if (tab.fields) assert.match(tab.fields.line(Object.fromEntries(tab.fields.names.map((n) => [n.name, 'x y']))), /^\/[a-z]+( [a-z]+)? .*x y/);
    }
  }
});

test('a point to go back to is found again in the list of the program', async () => {
  const { optionFor, pointsOf } = await import('../renderer/js/forms/rewind.js');
  const said = (text, at) => ({ role: 'user', text, at });
  const edit = { role: 'assistant', done: true, blocks: [{ type: 'tool', id: 't', name: 'Write', input: { file_path: '/w/a.txt', content: 'x' }, status: 'ok', result: '' }] };
  const points = pointsOf([said('Go on', 1), edit, said('Write the tests too', 2), said('Go on', 3)], '/w');
  assert.deepEqual(points.map((p) => [p.text, p.files.length]), [['Go on', 0], ['Write the tests too', 0], ['Go on', 1]]);
  const options = [{ label: '14:32 · Go on' }, { label: '14:05 · Write the te…' }, { label: '9:58 · Go on' }, { label: 'Never mind' }];
  assert.deepEqual(points.map((p) => optionFor(p, points, options).label), ['14:32 · Go on', '14:05 · Write the te…', '9:58 · Go on']);
  assert.equal(optionFor({ text: 'Something else' }, points, options), null, 'never a guess');
});

test('a mission is started with all that was filled in', async () => {
  const { missionLine } = await import('../renderer/js/forms/start-mission.js');
  assert.equal(missionLine({ goal: 'Read dates\n the same way ', done: 'the tests pass', time: '3 hours', not: '' }), '/mission Read dates the same way. It is done when: the tests pass. Time for it: 3 hours.');
});
