'use strict';

// What the activity panel reads out of a chat's messages.

const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/activity.js');
const CWD = 'C:\\code\\atlas';
let n = 0;
const tool = (name, input, result = '', extra = {}) => ({ type: 'tool', id: `t${(n += 1)}`, name, input, result, status: 'ok', startedAt: 1000, endedAt: 3000, ...extra });
const reply = (blocks, extra = {}) => ({ role: 'assistant', blocks, done: true, ...extra });
const read = async (blocks, extra) => (await load()).activityOf([{ role: 'user', text: 'go' }, reply(blocks, extra)], { cwd: CWD });

test('the window of the model: what is told is shown, what is not is left out', async () => {
  const a = await import('../renderer/js/activity.js');
  const facts = (context, chat = {}) => a.contextFacts({ live: { context }, ...chat });
  assert.equal(facts(null), null);
  const plain = facts({ used: 4000, window: 200000 });
  assert.deepEqual([plain.level, plain.rows.map((r) => r.label), plain.at, plain.parts], ['calm', ['In use', 'Free'], 0, false]);
  const parts = [{ name: 'own', tokens: 6000 }, { name: 'messages', tokens: 20000 }, { name: 'tool_results', tokens: 10000, count: 1 }, { name: 'new_thing', tokens: 1000 }, { name: 'skills', tokens: 0 }];
  const all = facts({ used: 38000, window: 200000, parts, compacts_at: 160000, answer: 8000, compacted: { times: 2, last: '2026-03-04T10:00:00Z' } });
  assert.deepEqual(all.rows.map((r) => [r.label, r.tokens]), [['Messages', 20000], ['What its steps found', 10000], ['Meccha’s own instructions', 6000], ['new thing', 1000], ['Free', 154000], ['Kept free for the answer', 8000]]);
  assert.deepEqual([all.rows[1].count, all.left, all.times, all.last], ['1 result', 122000, 2, Date.parse('2026-03-04T10:00:00Z')]);
  // What the parts do not cover is said.
  assert.equal(facts({ used: 60000, window: 200000, parts }).rows.find((r) => r.label === 'Not told apart').tokens, 23000);
  assert.equal(facts({ used: 137000, window: 200000, compacts_at: 160000 }).level, 'near');
  assert.equal(facts({ used: 190000, window: 200000 }).level, 'full');
  // Opened again: as it was.
  assert.equal(facts(null, { context: { used: 5, window: 10 } }).old, true);
});

test('when the older part is summed up, in one sentence', async () => {
  globalThis.document ||= { createElementNS() {} };
  const { contextSentences, percent } = await import('../renderer/js/composer/context-ring.js');
  assert.deepEqual(contextSentences({ at: 160000, left: 122000, times: 0 }), ['Meccha sums up the older part at about 160k tokens, that is 122k from now.']);
  assert.deepEqual(contextSentences({ at: 160000, left: -1, times: 1, last: Date.now() }), ['Meccha sums up the older part before its next step.', 'It did so once in this chat, just now.']);
  assert.deepEqual(contextSentences({ at: 0, times: 3, last: null }), ['It did so 3 times in this chat.']);
  assert.deepEqual([percent(0), percent(0.004), percent(0.19)], ['0%', 'under 1%', '19%']);
});

test('a chat of words alone has no activity', async () => {
  const { activityOf } = await load();
  assert.equal(activityOf([]).empty, true);
  assert.equal(activityOf(undefined).empty, true);
  assert.equal((await read([{ type: 'text', text: 'Hello' }, tool('Read', { file_path: 'a' }, 'x')])).empty, true);
});

test('odd blocks do no harm', async () => {
  const a = await read([tool('Edit', null), tool('Write', {}), tool('TodoWrite', { todos: 'x' }), tool('TodoWrite', { todos: [null] }), tool('Bash', { command: 5 }), tool('WebFetch', { url: 'about:blank' }), tool('ApplyPatch', {}), tool('Agent', {}), tool(undefined, {})]);
  assert.deepEqual([a.files.length, a.commands.length, a.sources.length, a.plan], [0, 0, 0, null]);
});

// ── Plan ─────────────────────────────────────────────────────────────────

test('the plan is the latest list, and a refused one does not count', async () => {
  const todo = (...s) => ({ todos: s.map((status, i) => ({ content: `step ${i}`, status, activeForm: `doing ${i}` })) });
  const { plan } = await read([tool('TodoWrite', todo('in_progress', 'pending')), tool('TodoWrite', todo('completed', 'in_progress', 'pending')), tool('TodoWrite', todo('pending'), 'bad', { status: 'error' })]);
  assert.deepEqual([plan.done, plan.total], [1, 3]);
  assert.deepEqual(plan.steps[1], { text: 'step 1', active: 'doing 1', status: 'in_progress' });
});

test('tasks are made, renamed, finished and dropped', async () => {
  const { plan } = await read([
    tool('TaskCreate', { subject: 'Read the data' }, 'Created task T1: Read the data\n{}'),
    tool('TaskCreate', { subject: 'Draw it', activeForm: 'Drawing it' }, 'Created task T2: Draw it\n{}'),
    tool('TaskUpdate', { taskId: 'T1', status: 'completed' }),
    tool('TaskUpdate', { taskId: 'T2', subject: 'Draw the map', status: 'in_progress' }),
    tool('TaskUpdate', { taskId: 'T7', status: 'pending' }, 'Updated task T7.\n{\n  "id": "T7",\n  "subject": "Say \\"hi\\"" }'),
    tool('TaskStop', { task_id: 'T7' }),
  ]);
  assert.deepEqual(plan.steps.map((s) => [s.text, s.status]), [['Read the data', 'completed'], ['Draw the map', 'in_progress'], ['Say "hi"', 'stopped']]);
});

test('of todos and tasks the one touched last is the plan', async () => {
  const todos = tool('TodoWrite', { todos: [{ content: 'todo', status: 'pending' }] });
  const task = tool('TaskCreate', { subject: 'task' }, 'Created task T1: task');
  assert.equal((await read([todos, task])).plan.steps[0].text, 'task');
  assert.equal((await read([task, todos])).plan.steps[0].text, 'todo');
});

// ── Diffs ────────────────────────────────────────────────────────────────

test('lineOps finds the change between two texts', async () => {
  const { lineOps } = await load();
  const show = (a, b) => lineOps(a, b).map((o) => ({ same: ' ', add: '+', del: '-' })[o.kind] + o.text);
  assert.deepEqual(show('a\nb\nc', 'a\nx\nc'), [' a', '-b', '+x', ' c']);
  assert.deepEqual(show('', 'a\nb\n'), ['+a', '+b']);
  assert.deepEqual(show('a\r\nb', 'a\nb'), [' a', ' b']);
  assert.deepEqual(show('a\nb\nc\nd', 'b\nc\ne\nd'), ['-a', ' b', ' c', '+e', ' d']);
  const long = Array.from({ length: 5000 }, (_, i) => `line ${i}`);
  const ops = lineOps(long.join('\n'), long.map((l, i) => (i % 2 ? l : `${l}!`)).join('\n'));
  assert.equal(ops.filter((o) => o.kind === 'add').length >= 2500, true);
});

test('hunks of an answer are read by their counts, notes after them are not', async () => {
  const { readHunks } = await load();
  const { hunks, cut } = readHunks('Updated a.\n--- before\n+++ after\n@@ -4,3 +4,4 @@\n a\n-b\n+x\n+y\n c\nMemory note: - not a line');
  assert.equal(cut, false);
  assert.deepEqual(hunks, [{ old: 'a\nb\nc', new: 'a\nx\ny\nc', line: 4 }]);
  assert.equal(readHunks('@@ -1,9 +1,9 @@\n a\n\n[... 9000 chars total; 3000 chars omitted ...]\n\n b').cut, true);
  assert.deepEqual(readHunks('nothing'), { hunks: [], cut: false });
});

// ── Files ────────────────────────────────────────────────────────────────

test('one file under several names is one file', async () => {
  const { pathInfo } = await load();
  const key = pathInfo('src/dates.ts', CWD).key;
  for (const p of ['C:\\code\\atlas\\src\\dates.ts', 'c:/code/atlas/src/dates.ts', './src/dates.ts', 'src\\api\\..\\dates.ts', 'SRC/Dates.ts']) assert.equal(pathInfo(p, CWD).key, key, p);
  assert.deepEqual(pathInfo('src/a.ts', '/home/robin/x'), { key: '/home/robin/x/src/a.ts', path: '/home/robin/x/src/a.ts', name: 'a.ts', dir: 'src' });
  assert.notEqual(pathInfo('/a/B', '/a').key, pathInfo('/a/b', '/a').key);
  assert.equal(pathInfo('D:\\other\\a.ts', CWD).dir, 'D:/other');
  assert.equal(pathInfo('src/a.ts', CWD).path, 'C:\\code\\atlas\\src\\a.ts');
});

test('edits are counted, the latest file comes first', async () => {
  const { files } = await read([
    tool('Edit', { file_path: 'a.ts', old_string: 'one\ntwo', new_string: 'one\n2\n3' }),
    tool('MultiEdit', { file_path: 'b.ts', edits: [{ old_string: 'x', new_string: 'y' }, { old_string: 'p', new_string: '' }] }),
    tool('Edit', { file_path: `${CWD}\\a.ts`, old_string: 'k', new_string: 'k\nl' }),
  ]);
  assert.deepEqual(files.map((f) => [f.name, f.kind, f.add, f.del, f.changes.length]), [['a.ts', 'changed', 3, 1, 2], ['b.ts', 'changed', 1, 2, 1]]);
});

test('the answer of an edit knows more than its input', async () => {
  const input = { file_path: 'a.ts', old_string: 'x', new_string: 'y', replace_all: true };
  const answer = 'Replaced all 2 occurrences in a.ts.\n--- before\n+++ after\n@@ -1,1 +1,1 @@\n-x\n+y\n@@ -9,1 +9,1 @@\n-x\n+y';
  const [file] = (await read([tool('Edit', input, answer)])).files;
  assert.deepEqual([file.add, file.del, file.changes[0].parts[1].line], [2, 2, 9]);
  const [cut] = (await read([tool('Edit', input, `${answer}\n@@ -20,8 +20,8 @@\n a\n[... 9 chars total ...]`)])).files;
  assert.deepEqual([cut.add, cut.changes[0].partial], [1, false], 'a cut answer is worth less than the input');
});

test('what failed, was refused or was stopped changed nothing', async () => {
  const input = { file_path: 'a.ts', old_string: 'x', new_string: 'y' };
  for (const status of ['error', 'denied', 'stopped']) assert.equal((await read([tool('Edit', input, '', { status })])).files.length, 0, status);
});

test('a new file edited afterwards is one new file with its latest text', async () => {
  const { files } = await read([
    tool('Write', { file_path: 'n.ts', content: 'a\nb\n' }, 'Created n.ts (4 bytes).'),
    tool('Edit', { file_path: 'n.ts', old_string: 'b', new_string: 'b$&\nc' }),
  ]);
  assert.equal(files[0].kind, 'created');
  assert.deepEqual([files[0].add, files[0].del, files[0].changes.length], [3, 0, 1]);
  assert.equal(files[0].changes[0].parts[0].new, 'a\nb$&\nc\n');
});

test('writing over a file shows what the answer kept', async () => {
  const [file] = (await read([tool('Write', { file_path: 'a.md', content: 'new' }, 'Overwrote a.md (3 bytes).\n--- before\n+++ after\n@@ -1,2 +1,1 @@\n-old\n-older\n+new')])).files;
  assert.deepEqual([file.kind, file.add, file.del], ['changed', 1, 2]);
});

test('a patch may touch, move and delete several files', async () => {
  const patch = '*** Begin Patch\n*** Update File: a.py\n*** Move to: b.py\n@@ def f():\n x\n-y\n+z\n*** Add File: n.txt\n+one\n+two\n*** Delete File: old.txt\n*** End Patch';
  const { files } = await read([tool('Write', { file_path: 'old.txt', content: 'x' }, 'Created'), tool('ApplyPatch', { patch })]);
  const by = Object.fromEntries(files.map((f) => [f.name, [f.kind, f.add, f.del]]));
  assert.deepEqual(by, { 'b.py': ['changed', 1, 1], 'n.txt': ['created', 2, 0], 'old.txt': ['deleted', 0, 0] });
});

test('a file being written shows at once', async () => {
  const { files } = await read([tool('Write', { file_path: 'a.ts', content: 'x' }, '', { status: 'running', endedAt: 0 })], { done: false });
  assert.deepEqual([files.length, files[0].running, files[0].changes.length], [1, true, 0]);
});

test('notebooks, whole symbols and pictures are files too', async () => {
  const { files } = await read([tool('NotebookEdit', { notebook_path: 'n.ipynb', new_source: 'a\nb' }), tool('SymbolEdit', { file_path: 's.rs', symbol: 'f', action: 'replace', text: 'fn f() {}' }), tool('Paint', { to: 'fox.png' })]);
  assert.deepEqual(files.map((f) => [f.name, f.add]), [['fox.png', 0], ['s.rs', 1], ['n.ipynb', 2]]);
  assert.equal(files[0].image, true);
});

// ── Commands ─────────────────────────────────────────────────────────────

test('commands: latest first, exit code taken out of the output', async () => {
  const { commands } = await read([
    tool('Bash', { command: 'npm test', description: 'Run the tests' }, '\x1b[31mFAIL\x1b[0m\n\nExit code: 1', { status: 'error' }),
    tool('Script', { code: '\n// look\nread()' }, 'ok'),
    tool('Repl', { action: 'list' }, ''),
    tool('Bash', { command: 'sleep 1' }, '', { status: 'running', endedAt: 0 }),
  ]);
  assert.deepEqual(commands.map((c) => c.title), ['sleep 1', '// look', 'Run the tests']);
  assert.deepEqual([commands[2].output, commands[2].exit, commands[2].ms], ['FAIL', 1, 2000]);
  assert.equal(commands[0].ms, null);
});

test('a command in the background goes on until its end is seen', async () => {
  const start = tool('Bash', { command: 'npm run dev', run_in_background: true }, 'Started in the background: bg_1');
  const look = (state, text) => tool('BashOutput', { task_id: 'bg_1' }, `Task bg_1 [${state} · 0m 05s elapsed · 9 B output]\nCommand: x\nOutput file: y\n\nNew output:\n${text}`);
  assert.equal((await read([start])).commands[0].status, 'background');
  const [ended] = (await read([start, look('running', 'ready'), look('exited 2', 'boom')])).commands;
  assert.deepEqual([ended.status, ended.exit], ['error', 2]);
  assert.match(ended.output, /ready\nboom$/);
  assert.equal((await read([start, tool('TaskStop', { task_id: 'bg_1' })])).commands[0].status, 'stopped');
});

test('a background command says how it ended when the program is gone', async () => {
  const a = await import('../renderer/js/activity.js');
  const start = tool('Bash', { command: 'npm run dev', run_in_background: true }, 'Started in the background: bg_1');
  const word = async (block, tasks = [], elsewhere = false) => a.notInBackground((await read([block])).commands, tasks, elsewhere).map((c) => c.status).join();
  assert.equal(await word(start), 'ended');
  assert.equal(await word(start, [], true), 'background');
  assert.equal(await word({ ...start, job: { status: 'stopped', exit: null, ms: 900 } }), 'stopped');
  const messages = [{ role: 'assistant', done: true, blocks: [start] }];
  assert.equal(a.jobStep(messages, { id: 'bg_1', code: 'npm run dev' }), start);
  assert.equal(a.jobStep(messages, { id: 'bg_1', code: 'npm run docs' }), null);
});

test('what the program adds for the model hides neither the exit code nor the helper', async () => {
  const [cmd] = (await read([tool('Bash', { command: 'npm test' }, 'stdout:\nno\n\nExit code: 3\n[took 12 s]', { status: 'error' })])).commands;
  assert.equal(cmd.exit, 3);
  const [agent] = (await read([tool('Agent', { description: 'Look' }, 'All seen.\n\n[agent_id: s-sub-1]\n[took 1m 01s: 3 files a_#.png, 20 s each]')])).agents;
  assert.deepEqual([agent.report, agent.session], ['All seen.', 's-sub-1']);
});

// ── Agents ───────────────────────────────────────────────────────────────

test('a page that was refused is called the same everywhere', async () => {
  const { whyFailed } = await import('../renderer/js/chat/web.js');
  const { sources } = await read([tool('WebFetch', { url: 'https://a.example/' }, 'WebFetch got HTTP 403 for https://a.example/.', { status: 'error' })]);
  assert.equal(whyFailed(sources[0]).word, 'Blocked');
});

test('what stands under On the web is no source a second time', async () => {
  const a = await import('../renderer/js/activity.js');
  const { sources } = await read([tool('WebSearch', { query: 'harbor hours' }, ''), tool('WebFetch', { url: 'https://a.example/hours#top' }, 'Title: Hours'), tool('WebFetch', { url: 'https://b.example/' }, 'Title: Boats')]);
  const web = { items: [{ kind: 'search', query: 'harbor hours' }, { kind: 'page', url: 'https://a.example/hours/' }] };
  assert.deepEqual(a.notOnTheWeb(sources, web).map((s) => s.host), ['b.example']);
  assert.equal(a.notOnTheWeb(sources, null).length, 3);
});

test('a command in the background stands in the panel once', async () => {
  const a = await import('../renderer/js/activity.js');
  const { commands } = await read([tool('Bash', { command: 'npm run dev', run_in_background: true }, 'Started in the background: bg_1'), tool('Bash', { command: 'npm test' }, 'ok')]);
  const job = (command) => a.tasksOf({ tasks: [{ id: 'bg_1', command, status: 'running' }] });
  assert.deepEqual(a.notInBackground(commands, job('npm run dev')).map((c) => c.code), ['npm test']);
  // Another program began to count anew: that is another command.
  assert.equal(a.notInBackground(commands, job('npm run docs')).length, 2);
  assert.equal(a.notInBackground(commands, []).length, 2);
});

test('helpers: report without its trailer, background ones by their report', async () => {
  const id = 's1-sub-1-abc123';
  const start = tool('Agent', { description: 'Check the importer', subagent_type: 'Explore', prompt: 'Look', run_in_background: true }, `Started background agent ${id} (Check). It works on its own.\n\n[agent_id: ${id}]`);
  const plain = tool('Agent', { description: 'Count', subagent_type: 'general-purpose', prompt: 'Count' }, 'There are 4.\n\n[agent_id: s1-sub-2-x]');
  const live = await read([start, plain], { done: false });
  assert.deepEqual(live.agents.map((a) => [a.title, a.status, a.report]), [['Check the importer', 'running', ''], ['Count', 'ok', 'There are 4.']]);
  assert.equal((await read([start], { done: false, agents: { [id]: 'queued' } })).agents[0].status, 'queued');
  const [done] = (await read([start, tool('AgentWait', {}, `<agent-report id="${id}" description="Check" status="done">\nAll well.\n</agent-report>`)], { done: false })).agents;
  assert.deepEqual([done.status, done.report], ['ok', 'All well.']);
  assert.equal((await read([start], { stopped: true })).agents[0].status, 'stopped');
});

// ── Sources ──────────────────────────────────────────────────────────────

test('sources: pages once, with a title, and searches with their results', async () => {
  const { sources } = await read([
    tool('WebSearch', { query: 'plain dates' }, 'Search results for: plain dates\n\n1. Dates in JS\n   https://www.example.com/dates\n   Snippet\n   via x\n\n2. Zones\n   https://zones.example.org/a\n'),
    tool('WebFetch', { url: 'https://docs.example.com/x#top' }, 'URL: https://docs.example.com/x\nContent-Type: text/html\nTitle: The X page\n\nText'),
    tool('WebFetch', { url: 'https://docs.example.com/x' }, 'URL: https://docs.example.com/x\n'),
    tool('Browser', { action: 'batch', steps: [{ action: 'navigate', url: 'https://www.example.com/dates' }, { action: 'click', index: 1 }] }),
    tool('Browser', { action: 'navigate', params: { url: 'https://shop.example' } }),
  ]);
  assert.deepEqual(sources.map((s) => s.title || s.query || s.host), ['shop.example', 'Dates in JS', 'The X page', 'plain dates']);
  assert.equal(sources[3].results.length, 2);
});

// ── The rest ─────────────────────────────────────────────────────────────

test('a call made through ToolSearch counts as the tool it calls', async () => {
  assert.equal((await read([tool('ToolSearch', { tool: 'Write', input: { file_path: 'a.ts', content: 'x' } }, 'Created')])).files.length, 1);
});

test('the signature changes with what happens and not with words', async () => {
  const { activitySignature } = await load();
  const block = tool('Bash', { command: 'x' }, '', { status: 'running' });
  const msg = reply([{ type: 'text', text: 'a' }, block], { done: false });
  const before = activitySignature([msg]);
  msg.blocks[0].text += ' more';
  assert.equal(activitySignature([msg]), before);
  block.status = 'ok';
  assert.notEqual(activitySignature([msg]), before);
});

test('words for time and numbers', async () => {
  const { duration, count } = await load();
  assert.deepEqual([0, 420, 1000, 48200, 60000, 125000, 3600000, 3900000].map(duration), ['0.1 s', '0.4 s', '1 s', '48 s', '1 min', '2 min 5 s', '1 h', '1 h 5 min']);
  assert.deepEqual([count(1, 'file'), count(2, 'command')], ['1 file', '2 commands']);
});

test('a long chat is read quickly', async () => {
  const { activityOf } = await load();
  const messages = Array.from({ length: 200 }, (_, m) => reply([0, 1, 2, 3, 4].flatMap((i) => [tool('Edit', { file_path: `f${(m * 5 + i) % 300}.ts`, old_string: 'a\nb', new_string: 'a\nc' }), tool('Bash', { command: `echo ${i}` }, 'x')])));
  activityOf(messages, { cwd: CWD });
  // The best of five: a machine that pauses for a moment says nothing of it.
  const took = Array.from({ length: 5 }, () => {
    const began = performance.now();
    activityOf(messages, { cwd: CWD });
    return performance.now() - began;
  });
  assert.ok(Math.min(...took) < 60, `${took.map(Math.round).join(', ')} ms`);
});

test('a live session: background commands, helpers, mission and how full it is', async () => {
  const a = await load();
  const live = {
    context: { used: 124000, window: 200000 },
    tasks: [{ id: 'bg_1', command: 'npm run build', status: 'exited 1', tail: ['x'] }, { id: 'bg_2', command: 'npm run dev', status: 'running', tail: ['ready'] }, { id: 'bg_3', command: 'sleep 5', status: 'exited 0' }],
    agents: [{ id: 's-1', description: 'Check the tests', type: 'Explore', doing: 'Read a.ts', running: true }, { id: 's-2', description: 'Read the docs', summary: 'Short', running: false }],
    mission: { goal: 'Ship it', phase: 'verify_all', criteria: [{ text: 'Tests pass', state: 'met' }, { text: 'It starts', state: 'open' }], next: 'Start it', blockers: [{ question: 'Which port?' }] },
  };
  assert.deepEqual(a.tasksOf(live).map((t) => [t.id, t.status]), [['bg_2', 'running'], ['bg_1', 'error'], ['bg_3', 'ok']]);
  const helpers = a.helpersOf(live, [{ id: 't1', title: 'Read the docs', task: 'Read all', report: 'Long', status: 'ok' }, { id: 't2', title: 'Older', task: '', report: '', status: 'ok' }]);
  assert.deepEqual(helpers.map((x) => [x.id, x.task, x.report]), [['s-1', '', ''], ['s-2', 'Read all', 'Long'], ['t2', '', '']]);
  const m = a.missionOf(live);
  assert.deepEqual([m.phase, m.done, m.criteria[1].status, m.next, m.blockers], ['Checking', 1, 'pending', ['Start it'], ['Which port?']]);
  assert.deepEqual(m.sends, [], 'an older program says nothing of it');
  const sends = [{ place: 'Mail', recipient: 'Anna' }, { place: 'mail.example', recipient: 'Anna, Ben' }, { place: 'blog.example', recipient: '' }, {}, null];
  assert.deepEqual(a.missionOf({ mission: { goal: 'x', sends } }).sends, ['To Anna in Mail', 'To Anna, Ben on mail.example', 'Whatever it publishes on blog.example']);
  assert.equal(a.missionOf({ mission: null }), null);
  assert.equal(a.contextOf(live).share, 0.62);
  assert.equal(a.contextOf({ context: { used: 5, window: 0 } }), null);
  assert.deepEqual([950, 1000, 12400, 1250000].map(a.tokens), ['950', '1k', '12k', '1.3M']);
});

test('fifty helpers: a tree, what failed first, nobody lost', async () => {
  const a = await load();
  const agents = Array.from({ length: 50 }, (_, i) => ({ id: `h${i}`, description: `Part ${i}`, running: i !== 40 && i !== 41, ended: i === 40 ? 'error' : i === 41 ? 'ok' : null, parentId: i === 10 ? 'h2' : null, startedAt: 1000 + i }));
  const helpers = a.helpersOf({ agents, tasks: [] }, []);
  assert.equal(helpers.length, 50);
  assert.equal(helpers[0].id, 'h40', 'the one that failed stands first');
  assert.equal(helpers.at(-1).id, 'h41', 'what is done comes last');
  const child = helpers.findIndex((x) => x.id === 'h10');
  assert.deepEqual([helpers[child - 1].id, helpers[child].depth, helpers[child].by], ['h2', 1, 'Part 2']);
  const deep = a.helpersOf({ agents: [...agents, { id: 'x', description: 'Under one that is done', ended: 'error', running: false, parentId: 'h41', startedAt: 9 }], tasks: [] }, []);
  assert.deepEqual(deep.slice(0, 3).map((x) => x.id), ['h40', 'h41', 'x'], 'also one that stands under another');
  const old = a.helpersOf({ agents: agents.map((x) => ({ ...x, old: true })), tasks: [] }, []);
  assert.notEqual(old[0].id, 'h40', 'a failure of long ago does not push itself forward');
});

test('what Meccha hears is named by the session, and by the step that listens', async () => {
  const { listeningOf, controlOf } = await load();
  const step = (tail, status = 'running') => ({ type: 'tool', id: '1', name: 'Computer', input: { action: 'listen', program: 'Firefox' }, status, tail });
  const chat = (listening, blocks = [], done = false) => ({ live: { listening }, messages: [{ role: 'assistant', done, blocks }] });
  assert.equal(listeningOf(chat([])), null);
  assert.equal(listeningOf(null), null);
  assert.deepEqual(listeningOf(chat(['Firefox', 'VLC'], [], true)), { names: ['Firefox', 'VLC'], what: '' }, 'it goes on after the reply');
  const hears = chat([], [step(['Listening to Firefox · 0:12 · and the tide · turns'])]);
  assert.deepEqual(listeningOf(hears), { names: ['Firefox'], what: '0:12 · and the tide · turns' });
  assert.deepEqual(listeningOf(chat(['Firefox'], [step(['Listening to Firefox · 0:12'])])), { names: ['Firefox'], what: '0:12' });
  assert.equal(listeningOf(chat([], [step(['Listening to Firefox · 0:12'], 'ok')])), null);
  assert.equal(controlOf(hears), null, 'it works in no window');
});

test('the computer is in use only while the running reply uses it', async () => {
  const { controlOf, controlWords, screenOf } = await load();
  const view = { source: 'computer', path: 'a.png', width: 10, height: 10, pointer: [1, 2], what: 'Click “Save”' };
  const click = { type: 'tool', id: '1', name: 'Computer', status: 'ok', views: [view] };
  const other = (id) => ({ type: 'tool', id, name: 'Read', status: 'ok' });
  const chat = (blocks, done = false) => ({ messages: [{ role: 'user', text: 'x' }, { role: 'assistant', done, blocks }] });
  assert.deepEqual(controlOf(chat([click])), { app: '', what: 'Click “Save”', wait: '', window: null });
  const inExcel = controlOf(chat([{ ...click, views: [{ ...view, app: 'Excel', window: 'w7', wait: 'window' }] }]));
  assert.deepEqual(inExcel, { app: 'Excel', what: 'Click “Save”', wait: 'window', window: 'w7' });
  assert.equal(controlWords(inExcel), 'Waiting: you are in this window');
  assert.equal(controlWords({ app: 'Excel', wait: '' }), 'Working in Excel');
  assert.equal(controlWords({ app: 'Excel', wait: 'pause' }), 'Waiting until you pause');
  assert.equal(controlWords({ app: 'Excel', ask: { about: 'mouse' } }), 'May Meccha use your mouse for a moment?');
  assert.equal(controlOf(chat([click], true)), null);
  assert.equal(controlOf(chat([click, other('2'), other('3'), other('4')])), null);
  assert.equal(controlOf(chat([{ ...click, name: 'Browser', views: [{ ...view, source: 'browser' }] }])), null);
  assert.equal(controlOf(null), null);
  assert.deepEqual(screenOf(chat([click])), { view, live: true });
  assert.equal(screenOf(chat([other('1')])), null);
});
