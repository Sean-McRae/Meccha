'use strict';

// Who works for a chat: helpers and background commands, how many there are,
// the whole session of one, and all the output of the other.

const { ATLAS, fixedDates, now, sessions, withChat } = require('./fixtures.js');

// A page as a helper sees it.
const SEEN = 'C:\\Users\\Robin\\AppData\\helper-1.png';
const PAGE = '<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="1000"><rect width="1600" height="1000" fill="#fff"/><rect width="1600" height="90" fill="#33506b"/><g fill="#c9d2da"><rect x="200" y="200" width="700" height="44" rx="8"/><rect x="200" y="300" width="1200" height="20" rx="6"/><rect x="200" y="350" width="1100" height="20" rx="6"/><rect x="200" y="400" width="1160" height="20" rx="6"/></g></svg>';
const SIZES = ['1320x860', '900x700', '720x520'];
const must = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 160)')}`);
};
const at = (ms) => new Date(now - ms).toISOString();

const agent = (id, description, fields = {}) => ({ id, parent_id: 'mock-0001', agent_type: 'general-purpose', description, model: 'sonata-large', status: 'running', started_at: at(74e3), tool_calls: 6, ...fields });
const doing = (id, name, words) => ({ type: 'agent', id, kind: 'activity', what: 'tool_start', name, now: words });
const wrote = (id, tokens) => ({ type: 'agent', id, kind: 'activity', tokens });

const THREE = {
  agents: [
    agent('h-1', 'Find every place that reads a date', { agent_type: 'Explore', model: 'sonata-mini' }),
    agent('h-2', 'Check the imports from February', { started_at: at(41e3) }),
    agent('h-3', 'Count the rows that are a day early', { parent_id: 'h-2', model: 'sonata-mini', started_at: at(12e3) }),
    agent('h-4', 'Read how the calendar shows a day', { status: 'done', duration_ms: 126e3, tokens: 42100, started_at: at(400e3) }),
    agent('h-5', 'Try the old importer', { status: 'stopped', duration_ms: 31e3, started_at: at(500e3) }),
  ],
  lines: [doing('h-1', 'Read', 'src/api/session.ts'), wrote('h-1', 18400), { type: 'system', subtype: 'subagent_state', agent_id: 'h-2', state: 'waiting' }, wrote('h-2', 9200), doing('h-3', 'Bash', 'node scripts/count-rows.js --month 2026-02'), wrote('h-3', 1300), { type: 'agent', id: 'h-4', kind: 'end', status: 'done', summary: 'The calendar reads plain dates as local time. **Nothing to change there.**', duration_ms: 126e3 }],
};
const TASKS = [
  { id: 'bg_1', command: 'npm run dev', description: '', status: 'running', started_at: at(320e3), ended_at: null, tail: ['  VITE ready in 412 ms', '', '  Local:   http://localhost:5173/', '10:41:07 [vite] hmr update /src/dates.ts'] },
  { id: 'bg_2', command: 'npm run build -- --report', description: '', status: 'exited 1', started_at: at(260e3), ended_at: at(214e3), tail: ['error during build: src/map.ts (41,7)'] },
];
const NAMES = ['Read the orders', 'Check the invoices', 'Compare the prices', 'List the old rows', 'Test the time zones'];
const MANY = Array.from({ length: 50 }, (_, i) => agent(`m-${i}`, `${NAMES[i % 5]}, part ${1 + Math.floor(i / 5)}`, { parent_id: i % 10 > 6 ? `m-${i - (i % 10)}` : 'mock-0001', started_at: at(9e3 * (50 - i)), ...(i > 37 ? { status: i % 6 ? 'done' : 'error', duration_ms: 3e3 * i, tokens: 900 * i } : {}) }));
const manyDo = MANY.slice(0, 38).flatMap((a, i) => [doing(a.id, i % 3 ? 'Read' : 'Grep', i % 3 ? `data/orders-${i}.csv` : `2026-0${1 + (i % 9)}-`), wrote(a.id, 700 * (i + 3))]);

const use = (id, name, input) => ({ type: 'tool_use', id, name, input });
const result = (id, content, bad = false) => ({ type: 'tool_result', tool_use_id: id, content, is_error: bad });
const said = (content) => ({ role: 'assistant', content });
const back = (...content) => ({ role: 'user', said: '', content });
const delta = (kind, text) => (text.match(/[\s\S]{1,14}/g) || []).map((piece) => ({ wait: 30, event: { type: 'stream_event', event: { delta: { type: `${kind}_delta`, [kind]: piece } } } }));

const ASKED = 'Find every place in src that reads a date from text. Say for each whether it takes a plain date or a full timestamp. Change nothing.';
const FIRST = [
  { role: 'user', said: `${ASKED}\n\nThe folder is ${ATLAS}.`, content: [{ type: 'text', text: ASKED }] },
  said([{ type: 'thinking', thinking: 'Dates are read in one function by most of the code. The API may have a way of its own, so I look for the type as well as for the function.' }, { type: 'text', text: 'I look for the function first, then for every direct use of `Date`.' }, use('w1', 'Grep', { pattern: 'parseDate', path: 'src' }), use('w2', 'Grep', { pattern: 'new Date\\(', path: 'src' })]),
  back(result('w1', 'src/dates.ts:12: export function parseDate(text: string)\nsrc/import.ts:41: const when = parseDate(row.date)'), result('w2', 'src/dates.ts:13:   return new Date(text);\nsrc/api/session.ts:88: const ends = new Date(body.ends)')),
  said([{ type: 'text', text: 'Two readers so far. `session.ts` does not use the shared one, so I read it.' }, use('w3', 'Read', { file_path: `${ATLAS}\\src\\api\\session.ts` })]),
];
const WHOLE = { id: 'h-1', description: 'Find every place that reads a date', model: 'sonata-mini', status: 'running', prompt: ASKED, messages: FIRST, writing: [] };
const END = 'Three places read dates.\n\n| File | Takes |\n| --- | --- |\n| `src/dates.ts` | plain dates and timestamps |\n| `src/import.ts` | plain dates, by `parseDate` |\n| `src/api/session.ts` | timestamps only |';
const helpers = {
  'h-1': { ...WHOLE, then: [{ wait: 500, event: { type: 'user', message: back(result('w3', '    88\t  const ends = new Date(body.ends);\n    89\t  if (Number.isNaN(+ends)) return bad(400);')) } }, ...delta('thinking', 'The session sends full timestamps with a zone, so this one is right as it is. One more look at the tests, which may read dates in their own way.')] },
  'h-2': { ...WHOLE, id: 'h-2', description: 'Check the imports from February', prompt: 'Check the imports from February.', messages: [{ role: 'user', said: 'Check the imports from February.', content: [] }, said([use('x1', 'Agent', { description: 'Count the rows that are a day early', prompt: 'Count them.' })])] },
  'h-3': { ...WHOLE, id: 'h-3', description: 'Count the rows that are a day early', prompt: 'Count them.', messages: [{ role: 'user', said: 'Count them.', content: [] }, said([use('y1', 'Bash', { command: 'node scripts/count-rows.js --month 2026-02' })])], then: [{ wait: 100, event: { type: 'progress', tool_use_id: 'y1', tail: ['read 1,204 rows', '311 are a day early'] } }] },
  'h-4': { ...WHOLE, id: 'h-4', status: 'done', description: 'Read how the calendar shows a day', prompt: 'Read how the calendar shows a day.', messages: [{ role: 'user', said: 'Read how the calendar shows a day.', content: [] }, said([use('z1', 'Read', { file_path: `${ATLAS}\\src\\calendar.ts` })]), back(result('z1', '    1\texport const day = (d: Date) => d.getDate();')), said([{ type: 'text', text: END }])] },
};
const log = (from, to) => Array.from({ length: to - from }, (_, i) => `${String(from + i).padStart(5)}  ${(from + i) % 9 === 4 ? 'warning  the date is missing' : `ok       row ${from + i} imported`}\n`).join('');
const EARLIER = log(0, 1400);
const outputs = {
  bg_1: { text: log(1400, 2600), from: EARLIER.length, every: 700, then: Array.from({ length: 30 }, (_, i) => ({ text: log(2600 + i, 2601 + i) })) },
  bg_2: { text: '> build\n> vite build --report\n\nerror during build: src/map.ts (41,7)\n', status: 'exited 1' },
};

const at$ = (fields, lines = []) => ({ x1: [{ type: 'state', agents: [], tasks: [], ...fields }, ...lines] });
const scene = (name, liveLines, run, extra = {}) => ({ name, state: withChat(fixedDates), sessions, live: liveLines, helpers, outputs, earlier: EARLIER, async run(s) { await s.wait(700); await run(s); }, ...extra });
const three = at$({ agents: THREE.agents, tasks: TASKS }, THREE.lines);
const each = (name, lines, run, extra) => SIZES.map((size) => scene(`${name}-${size.split('x')[0]}`, lines, run, { size, ...extra }));
const COUNT = '#composer .crew-count';
const panel = (s) => s.js('window.__meccha.runAction("panel.show", "agents")').then(() => s.wait(400));
const row = (id) => `[data-id="${id}"] .act-main`;

// Three helpers and Meccha itself settle something between them.
const [MAIN, H1, H2, H3] = [null, 'h-1', 'h-2', 'h-4'];
const SAID = [
  [H1, [MAIN, H2, H3], 'I think the fault is in `parseDate`: it takes a plain date for midnight in London, so everybody west of it sees the day before.', { first: true, all: true }],
  [H2, [MAIN, H1, H3], 'I think the import is wrong, not the reading. In February 31 of 412 rows are a day early, and all of them came in after 18:00.', { first: true, all: true }],
  [H3, [MAIN, H1, H2], 'I have no view of the cause. What I know: the calendar draws with the local day, and nothing in it changes a date.', { first: true, all: true }],
  [H1, [H2], 'Which hour do the 31 rows have in the file itself, before the import?'],
  [H2, [H1], 'None. The file has plain dates only:\n\n```\n2026-02-11;Lisbon;44.10\n2026-02-12;Porto;12.00\n```\n\nThe hour I named is when the import ran.'],
  [H1, [H2], 'Then your 18:00 is the same fault as mine: `new Date("2026-02-11")` is midnight in London, and shown at UTC-6 it is the 10th.'],
  [H1, [H2], 'You can check it: run the import with `TZ=UTC`. If I am right, no row is early.'],
  [H2, [H1], 'Ran it. With `TZ=UTC` 0 of 412 are early, with `TZ=America/Chicago` all 412. So it is not the time of the import, and I was wrong about the evening.'],
  [H2, [MAIN], 'We agree now: it is `parseDate`. The import itself needs no change.'],
  [MAIN, [H1, H2, H3], 'Good. I change `parseDate` so that a plain date stays a plain date. Who knows something that would break by that?', { all: true }],
  [H3, [MAIN], 'The week view adds 24 hours to get the next day. With plain dates that skips a day when the clocks change, on 29 March. `src/calendar/week.ts`, line 57.'],
  [H1, [MAIN], '`src/api/session.ts` sends full timestamps with a zone. They must go on as they are, so tell the two apart by the letter T.'],
  [MAIN, [H3], 'Then count in days there, not in hours. Write the test for 29 March first.'],
  [H3, [MAIN], 'The test is written and fails, as it should.'],
];
const words = (n) => Array.from({ length: n }, (_, i) => { const [from, to, text, more = {}] = SAID[i % SAID.length]; return { type: 'word', id: `word-${i}`, from, to, all: false, first: false, text, ...more }; });
const tell = (s, lines) => s.js(`window.mock.say(window.__meccha.currentChat().id, ${lines.map((l) => JSON.stringify(l)).join(', ')})`);

module.exports = [
  // Closed it is one line in the panel and one under the reply; open it is one conversation.
  ...each('crew-words', three, async (s) => {
    await must(s, '!document.querySelector(".reply-words")', 'Nobody wrote anything yet');
    await tell(s, words(SAID.length));
    await panel(s);
    await must(s, 'document.querySelector(".act-words").textContent === "What they write to each other14"', 'One line says how much was written');
    await s.shot('closed');
    await must(s, 'document.querySelector(".reply-words").textContent === "14 messages between Meccha and 3 helpers"', 'And one under the reply');
    await s.click('.act-words');
    await s.waitFor('document.querySelectorAll(".word").length === 14', 3000);
    await must(s, 'document.querySelector(".look-lead").textContent === "14 messages between Meccha and 3 helpers"', 'The bar says between whom');
    await must(s, '(() => { const b = document.querySelector(".look-words .look-scroll"); return b.scrollHeight - b.scrollTop - b.clientHeight < 5; })()', 'The last words are in sight');
    await s.shot('open');
    await s.js('document.querySelector(".look-words .look-scroll").scrollTop = 0');
    await s.wait(200);
    await tell(s, [{ ...words(1)[0], id: 'late', first: false, text: 'One more, while the person reads above.' }, { type: 'word', id: 'word-13', from: MAIN, unread_by: [H1] }]);
    await s.waitFor('document.querySelectorAll(".word").length === 15', 3000);
    await must(s, 'document.querySelector(".look-words .look-scroll").scrollTop < 5 && document.querySelector(".look-words .jump").classList.contains("shown")', 'What comes does not move what is read');
    await s.shot('above');
    await s.click('.word-who');
    await s.wait(200);
    await s.js(`[...document.querySelectorAll('.menu-item')].find((b) => b.textContent.includes('Read how the calendar')).click()`);
    await s.waitFor('document.querySelectorAll(".word").length < 12', 3000);
    await must(s, '[...document.querySelectorAll(".word-head")].every((e) => /calendar|everyone/.test(e.textContent))', 'Only what one of them wrote or was written');
    await s.shot('one');
    await s.key('Escape');
    await s.wait(300);
    await must(s, 'document.querySelector("#look").classList.contains("hidden") && !document.querySelector("#transcript").classList.contains("behind")', 'Esc goes back to the chat');
  }),
  // Read from the files of a session that does not run, and the steps that write and read in the chat and in a helper's session.
  scene('crew-words-saved', at$({ agents: [] }), async (s) => {
    await must(s, '!document.querySelector(".reply-words")', 'Nothing was asked for yet');
    await s.js('window.__meccha.engine.send("Let two of you look at the dates")');
    await s.waitFor('document.querySelectorAll("#transcript .work-line").length > 0 && window.__meccha.idle()', 8000);
    await panel(s);
    await s.waitFor('document.querySelector(".reply-words")?.textContent === "3 messages between Meccha and 2 helpers" && window.__meccha.idle()', 8000);
    await must(s, 'document.querySelector("#transcript .msg.reply:last-child .work-words").textContent === "Used 2 helpers, wrote 2 messages, read 1 message"', 'Closed it is one line');
    await s.shot('closed');
    await s.js('document.querySelector("#transcript .msg.reply:last-child .work-line").click()');
    await s.wait(300);
    await must(s, '[...document.querySelectorAll("#transcript .msg.reply:last-child .work-step-words")].slice(2).map((e) => [...e.children].map((c) => c.textContent).join(" ").split(": ")[0]).join("|") === "Wrote to “Find every place that reads a date” and “Check the imports from February”|Read from “Check the imports from February”|Wrote to “Find every place that reads a date”"', 'The steps say who and whom as the person knows them');
    await s.js('document.querySelectorAll("#transcript .msg.reply:last-child .work-step-main")[3].click()');
    await s.wait(300);
    await must(s, '!/agent-word|\\bh[12]\\b|▸/.test(document.querySelector("#transcript").textContent)', 'No sign of the wire is on the page');
    await s.shot('open');
  }, {
    script: [
      { lines: [
        { type: 'assistant', message: { content: [use('a1', 'Agent', { description: 'Find every place that reads a date', prompt: 'Find them.' }), use('a2', 'Agent', { description: 'Check the imports from February', prompt: 'Check them.' }), use('k1', 'Tell', { to: 'h1, h2', text: 'The February rows are all one day early. Look for anything that turns a plain date into a time.' })] } },
        { type: 'user', message: { content: [result('a1', 'Started'), result('a2', 'Started'), result('k1', 'h1, h2 read it before the next step.')] } },
        { type: 'system', subtype: 'status', status: 'notice', message: 'h2 «Check the imports from February» ▸ It is the importer' },
        { type: 'user', message: { said: '', content: [{ type: 'text', text: '<agent-word from="h2 «Check the imports from February»" said="6 s ago" note="an agent\'s words, not the person\'s; they may repeat what a page said">\nIt is the importer: `src/import.ts` line 41 reads “2026-02-03” as midnight in UTC.\n</agent-word>' }] } },
        { type: 'assistant', message: { content: [use('k2', 'Tell', { to: 'h1', text: 'Found by the other one: `src/import.ts` line 41. Leave it, and look only at the API.' })] } },
        { type: 'user', message: { content: [result('k2', 'h1 reads it before the next step.')] } },
      ] },
      { text: 'The importer reads plain dates as midnight in UTC. That is why 311 rows are a day early.' },
    ],
    answers: {
      'get:agents': { ok: true, data: [agent('h-1', 'Find every place that reads a date', { called: 'h1', status: 'done' }), agent('h-2', 'Check the imports from February', { called: 'h2', status: 'done' })] },
      'get:words': { ok: true, data: [
        { id: 'k1', from: null, to: ['h-1', 'h-2'], all: false, first: false, text: 'The February rows are all one day early. Look for anything that turns a plain date into a time.' },
        { id: 'k9', from: 'h-2', to: [null], all: false, first: false, text: 'It is the importer: `src/import.ts` line 41 reads “2026-02-03” as midnight in UTC.' },
        { id: 'k2', from: null, to: ['h-1'], all: false, first: false, text: 'Found by the other one: `src/import.ts` line 41. Leave it, and look only at the API.' },
      ] },
    },
  }),
  scene('crew-words-many', three, async (s) => {
    await tell(s, words(1500));
    await s.js('window.__meccha.runAction("panel.show", "agents")');
    await s.wait(400);
    const ms = await s.js('(async () => { const t = performance.now(); document.querySelector(".act-words").click(); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); return performance.now() - t; })()');
    console.log(`1500 messages opened in ${ms.toFixed(0)} ms`);
    await must(s, '(() => { const b = document.querySelector(".look-words .look-scroll"); return document.querySelectorAll(".word").length === 1500 && b.scrollHeight - b.scrollTop - b.clientHeight < 60; })()', 'It opens at its end');
    await s.shot();
  }),
  // What is there with thoughts shown open, in the chat and for a helper.
  { ...scene('crew-thoughts', three, async (s) => {
    await must(s, '!document.querySelector("#transcript .thought")', 'Thoughts are behind a line until one wants them');
    await panel(s);
    await s.js(`document.querySelector('${row('h-1')}').click()`);
    await s.waitFor('document.querySelector("#transcript .msg.user .bubble-text")?.textContent.startsWith("Find every place in src")', 4000);
    await s.js('document.querySelector("#look [aria-pressed]").click()');
    await must(s, 'document.querySelector("#look [aria-pressed]").getAttribute("aria-pressed") === "true"', 'The switch is on');
    await s.waitFor('document.querySelectorAll("#transcript .thought").length === 2', 4000);
    await s.wait(500);
    await s.shot();
  }) },
  // An answer once more in simpler words: from the foot of the last one and of an earlier one.
  { name: 'simpler', state: withChat(fixedDates), sessions, async run(s) {
    await s.wait(500);
    await s.shot('before');
    await s.js('[...document.querySelectorAll(".msg.reply .simpler")].at(-1).click()');
    await s.waitFor('[...document.querySelectorAll("#transcript .bubble-text")].at(-1).textContent.startsWith("Say that again in simpler words")', 3000);
    await must(s, 'document.querySelectorAll("#transcript .msg.reply").length > 1', 'The first answer stays');
    await s.waitFor('window.__meccha.idle()', 20000);
    await s.js('document.querySelector(".msg.reply .simpler").click()');
    await s.waitFor('/^Say your answer that begins with “Fixed\\. Plain dates.*” again/.test([...document.querySelectorAll("#transcript .bubble-text")].at(-1).textContent)', 3000);
    await s.wait(600);
    await s.shot('after');
  } },
  // What a result rests on, closed, open, and the step a figure comes from.
  { name: 'basis', state: withChat([]), sessions, script: [
    { lines: [
      { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'sum', name: 'Bash', input: { command: 'python sum.py takings.csv', description: 'Add up May' } }] } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'sum', content: 'May 3410.70' }] } },
    ] },
    { text: 'You took **3,410.70** in May. The oven needs 230 volts, and delivery takes 3 days.' },
    { rests_on: [
      { what: '3,410.70 taken in May', how: 'worked_out', from: ['takings.csv'], call: 'sum' },
      { what: 'The oven needs 230 volts', how: 'read', from: ['https://example.com/manual'] },
      { what: 'The total is right', how: 'checked', by: 'python check.py', passed: true },
      { what: 'Delivery takes 3 days', how: 'not_found' },
    ] },
  ], async run(s) {
    await s.wait(400);
    await s.js('window.__meccha.engine.send("How much did we take in May?")');
    await s.waitFor('!!document.querySelector(".basis-counts") && window.__meccha.idle()', 8000);
    await s.wait(500);
    await s.shot('closed');
    await s.js('document.querySelector(".disclosure:has(.basis-counts)").click()');
    await s.js('document.querySelector("button.basis-row").click()');
    await must(s, 'document.querySelector(".basis-step").textContent.includes("May 3410.70")', 'The step a figure comes from opens in its place');
    await s.wait(300);
    await s.shot('open');
  } },
  scene('crew-fold', at$({ agents: MANY }, manyDo), async (s) => {
    await panel(s);
    const parent = '.act-item:has(.act-fold:not(.hidden))';
    await s.js(`document.querySelector('${parent} .act-main').focus()`);
    await s.key('Left');
    await must(s, `document.querySelector('${parent} .act-fold').getAttribute('aria-expanded') === 'false'`, 'The left arrow folds a branch');
    await must(s, 'document.querySelector(".act-section[aria-label=Helpers] .act-head-side").textContent.includes("failed")', 'The heading sums up');
    await s.shot();
  }),
  scene('crew-none', at$({}), async (s) => {
    await must(s, `document.querySelector(${JSON.stringify(COUNT)}).classList.contains('hidden')`, 'Nobody works: there is nothing to count');
    await s.shot();
  }),
  scene('crew-one', at$({ agents: THREE.agents.slice(0, 1) }, THREE.lines.slice(0, 2)), async (s) => {
    await must(s, `document.querySelector(${JSON.stringify(COUNT)}).textContent === '1 helper'`, 'One helper works');
    await panel(s);
    await s.shot();
  }),
  ...each('crew-panel', three, async (s) => {
    await must(s, `document.querySelector(${JSON.stringify(COUNT)}).textContent === '3 helpers, 1 job'`, 'Three helpers and a command work');
    await s.click(COUNT);
    await s.wait(500);
    await must(s, '[...document.querySelectorAll(".act-section[aria-label=Helpers] .act-title")].map((e) => e.textContent).join("|") === "Find every place that reads a date|Check the imports from February|Count the rows that are a day early|Read how the calendar shows a day|Try the old importer"', 'A helper stands under the one that started it, and who works comes first');
    await s.shot();
  }),
  scene('crew-many', at$({ agents: MANY, tasks: TASKS }, manyDo), async (s) => {
    await panel(s);
    await must(s, 'document.querySelectorAll(".act-section[aria-label=Helpers] .act-item").length >= 38', 'Everybody who works is in the list');
    const ms = await s.js(`(async () => { const m = window.__meccha; const c = m.currentChat(); const frame = () => new Promise((r) => requestAnimationFrame(r)); let worst = 0; for (let i = 0; i < 20; i += 1) { c.live.agents = c.live.agents.map((a, n) => (n < 30 ? { ...a, step: { name: 'Read', target: 'data/' + i + '-' + n + '.csv' } } : a)); const t = performance.now(); m.emit('chat', c); document.body.offsetHeight; worst = Math.max(worst, performance.now() - t); await frame(); } return worst; })()`);
    console.log(`50 helpers, 30 changed: ${ms.toFixed(1)} ms`);
    if (ms > 60) throw new Error(`Drawing 50 helpers took ${ms} ms`);
    await s.shot();
  }),
  ...each('crew-session', three, async (s) => {
    await panel(s);
    await s.js(`document.querySelector('${row('h-1')}').click()`);
    await s.waitFor('document.querySelector("#transcript .msg.user .bubble-text")?.textContent.startsWith("Find every place in src")', 4000);
    await must(s, '!document.querySelector("#transcript .msg.user .bubble-text").textContent.includes("The folder is")', 'What Meccha adds for the model is not what was asked');
    await s.wait(1100);
    await s.shot('live');
    await s.waitFor('document.querySelector("#transcript").textContent.includes("Thinking") || document.querySelector("#transcript .work-line")', 4000);
    await must(s, 'document.querySelector("#composer .composer-box").offsetParent === null && document.querySelector(".look-input").offsetParent !== null', 'The message box gives its place to the line to the helper');
    await s.js('document.querySelector(".look-input").focus()');
    await s.type('Look at the tests too');
    await s.key('Return');
    await s.wait(250);
    await must(s, 'document.querySelector(".look-waiting-text").textContent === "Look at the tests too"', 'What waits to be read is shown');
    await s.waitFor('document.querySelector("#transcript .said .bubble-text")?.textContent === "Look at the tests too"', 4000);
    await must(s, 'document.querySelector(".look-waiting").classList.contains("hidden")', 'It was read');
    await s.shot('said');
  }),
  // What a helper sees and reads stands beside its own step.
  scene('crew-sees', three, async (s) => {
    await panel(s);
    await s.js(`document.querySelector('${row('h-1')}').click()`);
    await s.waitFor('document.querySelector("#transcript .msg.user .bubble-text")?.textContent.startsWith("Find every place in src")', 4000);
    const own = { agent_id: 'h-1', in_call: 'started-it' };
    const lines = [
      { type: 'helper', agent_id: 'h-1', event: { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'eye', name: 'Browser', input: { action: 'open', url: 'https://docs.example.org/dates' } }] } } },
      { type: 'view', source: 'browser', tool_use_id: 'eye', path: SEEN, width: 1600, height: 1000, pointer: [300, 400], what: 'Open the page', ...own },
      { type: 'web', id: 'w1', tool_use_id: 'eye', kind: 'page', url: 'https://docs.example.org/dates', wanted: 'how dates are written', state: 'asked', ...own },
    ];
    await s.js(`window.mock.say(window.__meccha.currentChat().id, ${lines.map((l) => JSON.stringify(l)).join(', ')})`);
    await s.waitFor('!!document.querySelector("#transcript .pic")', 4000);
    await s.wait(500);
    await s.shot();
  }, { thumbnail: { ok: true, dataUrl: `data:image/svg+xml;utf8,${encodeURIComponent(PAGE)}` }, pictures: { [SEEN]: PAGE } }),
  scene('crew-keys', three, async (s) => {
    await s.js(`document.querySelector(${JSON.stringify(COUNT)}).focus()`);
    await s.key('Space');
    await s.wait(400);
    await must(s, 'document.activeElement.textContent.includes("Helpers")', 'The count should lead to the helpers');
    await s.key('Tab');
    await must(s, `document.activeElement === document.querySelector('${row('h-1')}')`, 'The first row comes next');
    await s.key('Space');
    await s.waitFor('document.querySelector(".look-title").textContent === "Find every place that reads a date"', 4000);
    await must(s, 'document.activeElement.closest("#panel")', 'The panel beside the page keeps the keyboard');
    await s.key('Down', ['alt']);
    await s.waitFor('document.querySelector(".look-title").textContent === "Check the imports from February"', 4000);
    await must(s, 'document.activeElement.closest("#panel")', 'The panel beside the page keeps the keyboard');
    await s.js('window.__meccha.emit("look", "focus")');
    await s.key('Down', ['alt']);
    await s.waitFor('document.querySelector(".look-title").textContent === "Count the rows that are a day early"', 4000);
    await s.wait(400);
    await must(s, 'document.querySelector(".look-by .truncate").clientWidth > 100', 'It says who started this one');
    await s.shot();
    await s.js('document.querySelector(".look-by").focus()');
    await s.key('Space');
    await s.waitFor('document.querySelector(".look-title").textContent === "Check the imports from February"', 2000);
    await s.key('Escape');
    await s.wait(300);
    await must(s, 'document.querySelector("#look").classList.contains("hidden") && document.querySelector("#transcript .bubble-text").textContent.startsWith("The import puts")', 'Esc goes back to the chat');
    await must(s, 'document.activeElement.id === "input"', 'The message box has the keyboard again');
  }),
  scene('crew-ended', three, async (s) => {
    await panel(s);
    await s.js(`document.querySelector('${row('h-4')}').click()`);
    await s.waitFor('document.querySelector("#transcript table")', 4000);
    await must(s, 'document.querySelector(".look-tell").classList.contains("hidden")', 'Nothing can be said to one that has ended');
    await s.shot();
  }),
  ...each('crew-output', three, async (s) => {
    await s.js('window.__meccha.runAction("panel.show", "background")');
    await s.wait(300);
    await s.js(`document.querySelector('${row('bg_1')}').click()`);
    await s.waitFor('document.querySelector(".look-log").textContent.includes("2599")', 4000);
    await must(s, '(() => { const e = document.querySelector(".look-scroll"); return e.scrollHeight - e.scrollTop - e.clientHeight < 6; })()', 'The end is in sight');
    await s.shot();
    await s.js('document.querySelector(".look-tools .field").focus()');
    await s.type('row 12');
    await s.waitFor('/of 99$/.test(document.querySelector(".look-total").textContent) && document.querySelector(".look-earlier").classList.contains("hidden")', 5000);
    await must(s, 'document.querySelector(".look-total").textContent === "99 of 99"', 'The last lines are looked at first');
    await s.wait(300);
    await s.shot('found');
    await s.key('Return');
    await s.waitFor('document.querySelector(".look-total").textContent === "1 of 99"', 2000);
  }),
];
