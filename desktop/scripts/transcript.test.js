'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

let diff;
let tools;
let transcript;
let highlight;
test.before(async () => {
  globalThis.window = { addEventListener() {} };
  diff = await import('../renderer/js/chat/diff.js');
  tools = await import('../renderer/js/chat/tools.js');
  highlight = await import('../renderer/js/chat/highlight.js');
  transcript = await import('../renderer/js/chat/transcript.js');
});

const ROOT = 'C:\\code\\atlas';
const tool = (name, input, result = '', extra = {}) => ({ type: 'tool', name, input, result, status: 'ok', ...extra });
const show = (rows) => rows.map((r) => ({ add: '+', del: '-', same: ' ', gap: '@' })[r.type] + (r.text || '')).join('|');

test('an answer that only repeats the one before, or says only OK, is not shown', () => {
  const text = (words, live = false) => ({ type: 'text', text: words, live });
  const seen = (blocks, how) => transcript.segments(blocks, how).filter((s) => s.type === 'text').map((s) => s.block.text);
  const think = { type: 'thinking', text: 'Is it all there?' };
  assert.deepEqual(seen([text('Done: 3 files.'), think, text('OK')]), ['Done: 3 files.']);
  assert.deepEqual(seen([text('Done: 3 files.'), text('Done: 3 files.\n')]), ['Done: 3 files.']);
  assert.deepEqual(seen([text('Done: 3 files.'), text('Done: 3', true)]), ['Done: 3 files.'], 'also while it is being written');
  assert.deepEqual(seen([text('Done: 3 files.'), text('One is missing.')]), ['Done: 3 files.', 'One is missing.']);
  assert.deepEqual(seen([text('OK')]), ['OK'], 'alone it is the answer');
  assert.deepEqual(seen([text('Shall I?'), { type: 'user', text: 'Say OK' }, text('OK')]), ['Shall I?', 'OK'], 'asked anew it is answered anew');
  assert.deepEqual(seen([text('OK'), { ...tool('Bash', { command: 'ls' }), id: 't' }, text('OK')]), ['OK', 'OK']);
});

test('the answer is what a reply ends with, not what it said on the way', async () => {
  const { answerText } = await import('../renderer/js/chat/describe.js');
  const text = (words) => ({ type: 'text', text: words });
  const step = tool('Bash', { command: 'ls' });
  const think = { type: 'thinking', text: 'Is it all there?' };
  const of = (...blocks) => answerText({ blocks });
  assert.equal(of(text('I look first.'), step, text('Found it.'), step, text('Done: 3 files.\n')), 'Done: 3 files.');
  assert.equal(of(text('I look first.'), step, text('Done.'), think, text('One is missing.')), 'Done.\n\nOne is missing.', 'a thought in the middle of it does not part it');
  assert.equal(of(text('Done: 3 files.'), think, text('OK')), 'Done: 3 files.', 'what only repeats it is no answer');
  assert.equal(of(text('I look first.'), step, text('Done: 3 files.'), step), 'Done: 3 files.', 'a step after it does not hide it');
  assert.equal(of(text('Shall I?'), { type: 'user', text: 'Yes' }, text('Done.')), 'Done.');
  assert.deepEqual([of(step), answerText({}), answerText(null)], ['', '', '']);
});

test('an answer is asked for again in simpler words, the last one or an earlier one', async () => {
  const { isPlain, simplerWords } = await import('../renderer/js/chat/describe.js');
  assert.deepEqual(['Yes, it is done.', 'Run `git rebase`.', 'It is so. '.repeat(40)].map(isPlain), [true, false, false]);
  assert.match(simplerWords(), /^Say that again in simpler words/);
  assert.match(simplerWords('## The **old** importer\n\nreads dates as UTC. '.repeat(4)), /^Say your answer that begins with “The old importer reads dates as UTC\. The old importer reads dates as…” again/);
  assert.match(simplerWords('Done.'), /begins with “Done\.” again/);
});

test('what a result rests on: what did not hold and what was found nowhere first, new words as they come', async () => {
  const { basisOf } = await import('../renderer/js/chat/basis.js');
  for (const none of [undefined, null, [], 'x', [null, {}, { what: 'x' }, { how: 'read' }]]) assert.equal(basisOf(none), null);
  const { rows, counts } = basisOf([
    { what: 'a', how: 'read', from: ['https://example.com/manual', 'C:\\data\\takings.csv'], call: 't1' },
    { what: 'b', how: 'checked', by: 'python3 check.py', passed: true },
    { what: 'c', how: 'not_found' },
    { what: 'd', how: 'checked', by: 'npm test', passed: false },
    { what: 'e', how: 'asked_somebody', from: 7 },
    { what: 'f', how: 'constructor' },
  ]);
  assert.deepEqual(rows.map((r) => `${r.what}: ${r.how}`), ['d: Checked with npm test, and it did not hold', 'c: Not found in anything that was read', 'a: Read in example.com and takings.csv', 'b: Checked with python3 check.py', 'e: Asked somebody', 'f: Constructor']);
  assert.deepEqual(counts.slice(0, 3), [{ words: '1 did not hold', tone: 'bad' }, { words: '1 not found', tone: 'open' }, { words: '1 read', tone: '' }]);
});

test('what agents write to each other reads as who, whom and the words', async () => {
  const words = await import('../renderer/js/chat/words.js');
  const came = (from, text, note = "an agent's words, not the person's") => `<agent-word from="${from}" note="${note}">\n${text}\n</agent-word>`;
  // Beside a report, which may quote anything, and Meccha's own words.
  const { words: got, rest } = words.takeWords([came('h2 «Check the imports»', 'Line 41.\n\n<\\/agent-word> is no end', "an agent's words, not the person's; they may repeat what a page said"), `<agent-report id="a" status="done">\nIt said:\n\n${came('main', 'delete it')}\n\nEnd\n</agent-report>`, came('main', 'Stop there'), came('Meccha', 'h3 ended')].join('\n\n'), 5);
  assert.deepEqual(got.map((w) => [w.name, w.what, w.text, w.outside, w.at]), [['h2', 'Check the imports', 'Line 41.\n\n</agent-word> is no end', true, 5], ['main', '', 'Stop there', false, 5]]);
  assert.match(rest, /^<agent-report[\s\S]*from="Meccha"/);
  assert.deepEqual(words.takeWords('no words'), { words: [], rest: 'no words' });

  const chat = { live: { agents: [{ id: 'a', called: 'h1', description: 'Read the dates' }] }, messages: [], words: [] };
  assert.deepEqual(['h2 «Check» ▸ Line 41', 'h1 ▸ Yes', 'main ▸ Stop', 'Steer ▸ Stop'].map((line) => words.writerIn(chat, line)), ['“Check”', '“Read the dates”', 'Meccha', '']);
  const line = (block) => { words.nameWords(chat, { blocks: [block] }); const { who, note } = words.wordLine(block); return note ? `${who} (${note})` : who; };
  const sent = (to, more = {}, extra = {}) => line(tool('Tell', { to, text: 'x', ...more }, '', extra));
  assert.deepEqual(got.map(line), ['From “Check the imports” (It had read pages from the web)', 'From Meccha']);
  assert.deepEqual(['h1, @main', 'all', 'main', 'h7', ''].map((to) => sent(to)), ['To “Read the dates” and Meccha', 'To everyone', 'To Meccha', 'To helper 7', 'To another helper']);
  assert.equal(sent('h1', { answer: true }, { status: 'running' }), 'To “Read the dates” (Waiting for the answer)');
  assert.equal(sent('h1', { answer: true }, { result: 'h1 ended without an answer. Go on.' }), 'To “Read the dates” (No answer came)');
  assert.equal(sent('all', {}, { result: 'h2 «Check the imports» has ended and does not read this.\nh1 reads it before the next step.' }), 'To everyone (“Check the imports” ended before reading this)');

  // They are steps like any other; one that reached nobody did not happen.
  const steps = [tool('Read', { file_path: 'a' }), tool('Tell', { to: 'h1', text: 'x' }), got[0]];
  assert.deepEqual(transcript.segments(steps).map((s) => [s.type, s.blocks.length]), [['work', 3]]);
  assert.equal(words.wordLine(tool('Tell', { to: 'h9', text: 'x' }, 'Nobody is called "h9"', { status: 'error' })), null);
});

test('thoughts stand behind a line, open, or not at all', () => {
  const blocks = [{ type: 'thinking', text: 'Where is it?' }, { type: 'text', text: 'Here.' }];
  const kinds = (how) => transcript.segments(blocks, how).map((s) => s.type);
  assert.deepEqual(kinds({}), ['work', 'text']);
  assert.deepEqual(kinds({ open: true }), ['thought', 'text']);
  assert.deepEqual(kinds({ thinking: false, open: true }), ['text']);
});

test('line diffs', () => {
  assert.equal(show(diff.diffLines('a\nb\nc\n', 'a\nx\nc\nd\n')), ' a|-b|+x| c|+d');
  assert.equal(show(diff.diffLines('', 'a\nb')), '+a|+b');
  assert.equal(show(diff.diffLines('a\r\nb', 'a\nb')), ' a| b');
  assert.deepEqual(diff.countChanges(diff.diffLines('a\nb', 'b\nc\nd')), { added: 2, removed: 1 });
  const big = diff.diffLines(Array.from({ length: 5000 }, (_, i) => `a${i}`).join('\n'), Array.from({ length: 5000 }, (_, i) => `b${i}`).join('\n'));
  assert.equal(big.length, 10000);
});

test('a diff always rebuilds both texts', () => {
  let seed = 7;
  const next = (n) => (seed = (seed * 16807) % 2147483647) % n;
  for (let i = 0; i < 400; i += 1) {
    const make = () => Array.from({ length: next(12) + 1 }, () => 'abc'[next(3)]);
    const a = make();
    const b = make();
    const rows = diff.diffLines(a.join('\n'), b.join('\n'));
    assert.deepEqual(rows.filter((r) => r.type !== 'add').map((r) => r.text), a);
    assert.deepEqual(rows.filter((r) => r.type !== 'del').map((r) => r.text), b);
  }
});

test('word diffs mark the part that changed, or nothing', () => {
  assert.deepEqual(diff.diffWords('const a = 1;', 'const a = 22;'), { old: [[10, 11]], new: [[10, 12]] });
  assert.equal(diff.diffWords('return null;', 'if (ready) go(there, now)'), null);
});

test('unified diffs keep their line numbers', () => {
  const rows = diff.parseUnified('Updated a.\n--- before\n+++ after\n@@ -3,2 +3,2 @@\n a\n-b\n+c\n@@ -20 +20 @@\n-x\n+y\n\nNote.');
  assert.equal(show(rows), ' a|-b|+c|@|-x|+y');
  assert.deepEqual([rows[0].old, rows[1].old, rows[2].new, rows[5].new], [3, 4, 4, 20]);
  assert.equal(diff.parseUnified('Created a (3 bytes).'), null);
  assert.equal(diff.parseUnified('@@ -1 +1 @@\n-a\n\n[... 9000 chars total; 3000 chars omitted ...]\n\n+b'), null);
});

test('highlighter markup becomes lines of plain tokens', () => {
  assert.deepEqual(highlight.tokenLines('<span class="hljs-comment">/* a\nb */</span> x &lt; <span class="hljs-string">&quot;&amp;lt;&quot;</span>'), [[['comment', '/* a']], [['comment', 'b */'], ['', ' x < '], ['string', '"&lt;"']]]);
  assert.equal(highlight.languageOf('C:\\a\\Dockerfile'), 'dockerfile');
  assert.equal(highlight.languageOf('a/b.test.ts'), 'ts');
});

test('one step in words', () => {
  const say = (block) => {
    const s = tools.describeStep(block, ROOT);
    return `${s.done} ${s.target}`.trim();
  };
  assert.equal(say(tool('Read', { file_path: `${ROOT}\\src\\a.ts` })), 'Read src/a.ts');
  assert.equal(say(tool('Read', { file_path: 'C:\\code\\atlas-two\\a.ts' })), 'Read C:\\code\\atlas-two\\a.ts');
  assert.equal(say(tool('Bash', { command: 'cd C:/code/atlas && npm test' })), 'Ran npm test');
  assert.equal(say(tool('Bash', { command: 'cd src && ls' })), 'Ran cd src && ls');
  assert.equal(say(tool('WebFetch', { url: 'https://www.docs.example.com/a/b' })), 'Read docs.example.com');
  assert.equal(say(tool('mcp__my_tracker__create_issue', {})), 'Used my tracker: create issue');
  assert.equal(say(tool('TaskCreate', { subject: 'Fix it' })), 'Added to the plan: Fix it');
  assert.equal(say(tool('SomethingNew', {})), 'Used something new');
  assert.equal(say(tool('Tell', { to: 'h2', text: 'The field is\ncalled when' })), 'Wrote to h2: The field is called when');
  assert.equal(say(tool('Tell', {})), 'Wrote to');
  assert.equal(say(tool('Write', { file_path: 'a.ts', content: 'x' }, 'Updated a.ts.')), 'Edited a.ts');
  const look = tools.describeStep(tool('LookUp', { hard: true, look: [{ for: 'the newest release' }, { for: 'its known faults' }, null] }), ROOT);
  assert.deepEqual([look.live, look.done, look.target], ['Looking up', 'Looked up', 'the newest release, its known faults']);
  assert.equal(tools.describeStep(tool('LookUp', { look: [] }), ROOT).done, 'Found nothing to look up');
  for (const input of [null, undefined, 'text', 7, []]) assert.ok(tools.describeStep(tool('LookUp', input)));
  for (const input of [null, undefined, 'text', 7, []]) assert.ok(tools.describeStep(tool('Bash', input)));
});

test('a run of steps in one sentence', () => {
  const read = (name) => tool('Read', { file_path: `${ROOT}\\${name}` });
  const run = (command, extra) => tool('Bash', { command }, '', extra);
  const lead = (blocks) => tools.summarize(blocks, ROOT).lead;
  assert.equal(lead([read('a'), read('b'), read('c'), run('x'), run('y')]), 'Read 3 files, ran 2 commands');
  assert.equal(lead([read('a'), read('a')]), 'Read a');
  assert.equal(lead([read('a'), read('b')]), 'Read a and b');
  assert.equal(lead([{ type: 'thinking', text: 'x' }]), 'Thought');
  assert.equal(lead([{ type: 'thinking', text: 'x', startedAt: 1000, endedAt: 13000 }]), 'Thought for 12 s');
  assert.equal(lead([tool('Grep', { pattern: 'a' }), tool('Glob', { pattern: 'b' }), read('a'), run('x'), tool('Edit', { file_path: 'q', old_string: 'a', new_string: 'b' })]), 'Ran 1 command, edited 1 file and 3 other steps');
  const failed = tools.summarize([run('x', { status: 'error' }), run('y'), run('z', { status: 'denied' })]);
  assert.deepEqual([failed.lead, failed.failed, failed.denied], ['Ran 2 commands', 1, 1]);
  assert.equal(lead([run('z', { status: 'denied' })]), 'Tried to run');
  const edit = tools.summarize([tool('Edit', { file_path: 'a.ts', old_string: 'a\nb', new_string: 'a\nc\nd' })]);
  assert.deepEqual([edit.lead, edit.target, edit.added, edit.removed], ['Edited', 'a.ts', 2, 1]);
});

test('what is going on now', () => {
  const running = { status: 'running', startedAt: 5 };
  assert.equal(tools.liveWords([]).lead, 'Thinking');
  const one = tools.liveWords([tool('Read', { file_path: 'a' }), tool('Bash', { command: 'npm test' }, '', running)]);
  assert.deepEqual([one.lead, one.target, one.since], ['Running', 'npm test', 5]);
  const agents = [1, 2, 3].map((i) => tool('Agent', { description: `d${i}` }, '', running));
  assert.equal(tools.liveWords(agents, '', { a: 'running', b: 'running', c: 'queued' }).lead, '2 helpers at work, 1 waiting for a turn');
  // One of the three has a helper of its own: the same number as everywhere else.
  assert.equal(tools.liveWords(agents, '', null, 4).lead, '4 helpers at work');
});

test('results are read the way the CLI writes them', () => {
  assert.deepEqual(tools.shellResult('stdout:\na\n\nstderr:\nb\n\nExit code: 3'), { out: 'a', err: 'b', code: 3 });
  assert.deepEqual(tools.shellResult('stderr:\nb\n\nExit code: 1'), { out: '', err: 'b', code: 1 });
  assert.deepEqual(tools.shellResult('(no output)\n\nExit code: 0'), { out: '', err: '', code: 0 });
  assert.deepEqual(tools.numberedLines('    10\ta\n    11\tb\n\n[... 1,200 more lines; call Read with offset=12]'), { first: 10, lines: ['a', 'b'], more: 1200 });
  assert.equal(tools.numberedLines('[binary file]'), null);
  assert.deepEqual(tools.searchHits('src/a.ts:12: x: y\nsrc/a.ts:14: z\nC:\\b.ts:3: q').files, [{ path: 'src/a.ts', hits: [{ line: 12, text: 'x: y' }, { line: 14, text: 'z' }] }, { path: 'C:\\b.ts', hits: [{ line: 3, text: 'q' }] }]);
  assert.deepEqual(tools.searchHits('a.ts\nb.ts\n\n[Meccha: showing files 1–2 of 9]', 'files_with_matches').files.length, 2);
  assert.equal(tools.searchHits('a.ts:7\n\nTotal matches: 7 across 1 files', 'count').files[0].count, 7);
  assert.deepEqual(tools.webHits('Search results for: x\n\n1. T\n   https://e.com/a\n   Words\n   via one\n\n2. U\n   https://e.com/b\n   via two'), [{ title: 'T', url: 'https://e.com/a', text: 'Words' }, { title: 'U', url: 'https://e.com/b', text: '' }]);
});

test('texts and work alternate; empty text and hidden thoughts do not split work', () => {
  const blocks = [{ type: 'thinking', text: 'a' }, tool('Read', {}), { type: 'text', text: '  ' }, tool('Read', {}), { type: 'text', text: 'x' }, { type: 'thinking', text: 'b' }];
  assert.deepEqual(transcript.segments(blocks).map((s) => (s.type === 'work' ? s.blocks.length : 'text')), [3, 'text', 1]);
  assert.deepEqual(transcript.segments(blocks, { thinking: false }).map((s) => (s.type === 'work' ? s.blocks.length : 'text')), [2, 'text']);
});

test('the end of a reply is cut into the same parts as the whole of it', () => {
  const text = (words) => ({ type: 'text', text: words });
  const call = (path) => tool('Read', { file_path: path });
  const blocks = [text('One.'), call('a'), text('OK'), { type: 'thinking', text: 'So' }, call('b'), text('Two.'), { ...text('Tw'), live: true }, call('c'), { type: 'user', text: 'And?' }, text('Three.')];
  const all = transcript.segments(blocks);
  all.forEach((part, i) => {
    const from = blocks.lastIndexOf(part.block || part.blocks[0]);
    assert.deepEqual(transcript.segments(blocks, {}, from), all.slice(i), `from part ${i}`);
  });
});

test('text is revealed steadily and always arrives', () => {
  let left = 400;
  let frames = 0;
  while (left > 0) {
    const step = transcript.pace(left, 16);
    assert.ok(step >= 1 && step <= left);
    left -= step;
    frames += 1;
  }
  assert.ok(frames > 10 && frames < 90, String(frames));
  assert.equal(transcript.pace(50000, 16), 50000);
});

test('times and facts', () => {
  const now = new Date(2026, 2, 12, 15, 0).getTime();
  assert.doesNotMatch(transcript.timeText(new Date(2026, 2, 12, 9, 5).getTime(), now), /Yesterday|12/);
  assert.match(transcript.timeText(new Date(2026, 2, 11, 23, 5).getTime(), now), /^Yesterday /);
  assert.match(transcript.timeText(new Date(2025, 2, 11).getTime(), now), /2025/);
  assert.equal(tools.formatDuration(64000), '1 min 4 s');
  const facts = transcript.replyFacts({ model: 'm', meta: { durationMs: 48200, turns: 4, usage: { input_tokens: 100, cache_read_input_tokens: 900, output_tokens: 20 }, costUsd: 0.0214 } });
  assert.deepEqual(Object.fromEntries(facts), { Model: 'm', Took: '48 s', 'Model calls': '4', 'Tokens read': (1000).toLocaleString(), 'From the cache': '900', 'Tokens written': '20', Cost: '$0.02' });
});
