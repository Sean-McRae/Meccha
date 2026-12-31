'use strict';

// Everything a conversation can show. Names start with "tr-".

const { ATLAS, HOME, tool, text, thinking, user, reply, base, sessions, withChat, fixedDates } = require('./fixtures.js');

const scene = (name, messages, extra = {}) => {
  const { chat, ...rest } = extra;
  return { name: `tr-${name}`, state: withChat(messages, chat), sessions, ...rest };
};

const prose = `Here is how the importer fits together, with the parts that matter for your question.

## How a row becomes a booking

A row passes three stages. Each one can **reject the row**, *mark it for review*, or hand it on; nothing is written until all three agree. The rules live in \`src/import.ts\`, and the [file format](https://docs.example.com/import/format) lists every column.

### The three stages

1. **Read.** The file is split into rows.
   - Quoted cells may hold line breaks
   - Empty rows are skipped
     - but counted, so that line numbers stay right
2. **Check.** Every cell is compared with its column's rule.
3. **Write.** Rows go in as one transaction.

What is still open:

- [x] Plain dates as local time
- [x] A test in three time zones
- [ ] The 581 rows from before the fix

> A failed import leaves nothing behind.
> You can run it again as often as you like.

| Stage | Module | Rows a second | Can reject |
| :--- | :--- | ---: | :---: |
| Read | \`src/csv.ts\` | 48,000 | no |
| Check | \`src/rules.ts\` | 21,500 | yes |
| Write | \`src/store.ts\` | 6,200 | yes |

---

#### One more thing

Set \`IMPORT_DRY_RUN=1\` to see what *would* happen. ~~The old flag~~ no longer works. More at https://docs.example.com/import/dry-run.`;

const codes = `Three files change. First the parser:

\`\`\`ts
import { DateTime } from './time';

/** Reads "2026-03-01" as that day, wherever the server is. */
export function parseDate(text: string, zone = 'local'): Date {
  const plain = /^(\\d{4})-(\\d{2})-(\\d{2})$/.exec(text);
  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]); // local midnight, not UTC: see the note on zones in docs/import-format.md
  return DateTime.fromISO(text, { zone }).toJSDate();
}
\`\`\`

Then run it:

\`\`\`bash
npm test -- dates --reporter=verbose
\`\`\`

- The same in the nightly job:

  \`\`\`python
  def nightly(rows: list[Row]) -> int:
      """Import the rows and return how many were written."""
      return sum(1 for row in rows if store.write(row))
  \`\`\`

- And what it prints:

  \`\`\`
  read 1204   written 1204   rejected 0
  \`\`\``;

const languages = `日本語の返信も読みやすく表示されます。**「重要」**な部分は太字になり、\`parseDate\` のようなコードも混ざります。長い文章でも行の折り返しは自然で、英語の words と数字 2026 が並んでも崩れません。

- 一つ目の項目
- 二つ目の項目
  - 入れ子の項目

هذا رد باللغة العربية، ويظهر من اليمين إلى اليسار مع كلمة \`import\` في الوسط.

1. الخطوة الأولى
2. الخطوة الثانية

A very long word: Donaudampfschifffahrtselektrizitätenhauptbetriebswerkbauunterbeamtengesellschaft and a path C:\\code\\atlas\\packages\\importer\\src\\adapters\\legacy\\2019\\very-long-folder-name\\another-long-folder-name\\booking-dates-adapter.test.ts in the text.`;

const old = 'export function parseDate(text: string) {\n  return new Date(text);\n}';
const next = "const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n\nexport function parseDate(text: string, zone: string) {\n  const plain = PLAIN.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n  return new Date(text);\n}";
const longLog = `stdout:\n${Array.from({ length: 64 }, (_, i) => `  ✓ tests/case-${String(i + 1).padStart(2, '0')}.test.ts (${(i * 7) % 40 + 3} ms)`).join('\n')}\n\n Test Files  64 passed (64)\n      Tests  412 passed (412)\n\nExit code: 0`;

const kinds = [
  thinking('The person wants every kind of step. **First** the plan, then the search.\n\nNothing here is real; the point is to see each detail.'),
  tool('TodoWrite', { todos: [{ content: 'Find where dates are read', status: 'completed', activeForm: 'Finding where dates are read' }, { content: 'Fix the parser', status: 'in_progress', activeForm: 'Fixing the parser' }, { content: 'Add a test in three time zones', status: 'pending', activeForm: 'Adding a test' }] }, 'Updated 3 todos:'),
  tool('Grep', { pattern: 'parseDate\\(', path: `${ATLAS}\\src`, output_mode: 'content' }, 'src/dates.ts:12: export function parseDate(text: string) {\nsrc/import.ts:41: const when = parseDate(row.date);\nsrc/import.ts:88: const until = parseDate(row.until);\nsrc/api/routes.ts:17: from: parseDate(query.from),'),
  tool('Glob', { pattern: 'tests/**/*.test.ts' }, 'tests/dates.test.ts\ntests/import.test.ts\ntests/api/routes.test.ts'),
  tool('Read', { file_path: `${ATLAS}\\src\\dates.ts` }, Array.from({ length: 30 }, (_, i) => `${String(i + 1).padStart(6)}\t${['// Dates from the importer', '', "import { DateTime } from './time';", '', 'export function parseDate(text: string) {', '  return new Date(text);', '}', ''][i % 8]}`).join('\n')),
  tool('Bash', { command: 'npm test -- dates', description: 'Run the date tests' }, 'stdout:\nFAIL tests/dates.test.ts\n  \u001b[31m×\u001b[0m reads a plain date as local time\n    Expected: 2026-03-01\n    Received: 2026-02-28\n\nstderr:\nnpm warn: 1 test failed\n\nExit code: 1', { status: 'error' }),
  tool('Edit', { file_path: `${ATLAS}\\src\\dates.ts`, old_string: old, new_string: next }, `Updated src/dates.ts.\n--- before\n+++ after\n@@ -2,8 +2,12 @@\n import { DateTime } from './time';\n \n+const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n+\n-export function parseDate(text: string) {\n+export function parseDate(text: string, zone: string) {\n+  const plain = PLAIN.exec(text);\n+  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n   return new Date(text);\n }\n \n@@ -31,3 +35,3 @@\n export const DAY = 864e5;\n-export const WEEK = DAY * 7;\n+export const WEEK = 7 * DAY;\n`),
  tool('Write', { file_path: `${ATLAS}\\tests\\zones.test.ts`, content: "import { parseDate } from '../src/dates';\n\ntest('a plain date is the same day everywhere', () => {\n  expect(parseDate('2026-03-01').getDate()).toBe(1);\n});\n" }, 'Created tests/zones.test.ts (164 bytes).'),
  tool('Bash', { command: 'npm test' }, longLog),
  tool('WebSearch', { query: 'javascript date only string parsed as utc' }, 'Search results for: javascript date only string parsed as utc\nSources: one\n\n1. Date.parse and date-only strings\n   https://docs.example.com/js/date-parse\n   Date-only forms are treated as UTC, date-time forms as local time.\n   via one · 2025-04-02\n\n2. Why is my date one day off?\n   https://answers.example.org/q/1204\n   The string has no zone, so the engine picks UTC and the display picks yours.\n   via one\n'),
  tool('WebFetch', { url: 'https://docs.example.com/js/date-parse', prompt: 'how date-only strings are read' }, 'URL: https://docs.example.com/js/date-parse\nContent-Type: text/html\nTitle: Date.parse and date-only strings\n\n# Date.parse\n\nWhen the time zone offset is absent, date-only forms are interpreted as UTC and date-time forms as local time.'),
  tool('Agent', { description: 'find other date readers', subagent_type: 'Explore', prompt: 'Find every place in this folder that turns text into a date. Report the file and line of each, and whether it can receive a date without a time.' }, 'Two more places read dates:\n\n- `src/api/routes.ts:17` takes **date-only** text\n- `src/report.ts:52` always has a time'),
  tool('mcp__issues__create_issue', { title: 'Rows imported before the fix are a day early', labels: ['import', 'data'], assignee: null, body: 'Bookings from February and March may be one day early.' }, '{"id": 1204, "url": "https://issues.example.com/1204", "state": "open"}'),
  tool('Skill', { skill: 'release-notes' }, 'Loaded.'),
  tool('Bash', { command: 'git push origin fix/import-dates' }, 'Permission denied: pushing needs a yes.', { status: 'denied' }),
];

const longPaste = `Here is the log, what went wrong?\n\n${Array.from({ length: 40 }, (_, i) => `2026-03-01T02:${String(i).padStart(2, '0')}:11Z import row=${i + 1} status=${i % 9 ? 'ok' : 'rejected: date before today'}`).join('\n')}`;

const many = () =>
  Array.from({ length: 300 }, (_, i) => [
    user(i % 7 ? `Question ${i + 1}: what does part ${i + 1} of the importer do?` : longPaste),
    reply([
      tool('Read', { file_path: `${ATLAS}\\src\\part-${i}.ts` }, '     1\texport const a = 1;\n     2\texport const b = 2;'),
      tool('Bash', { command: 'npm test' }, 'stdout:\nok\n\nExit code: 0'),
      text(i % 5 ? `Part ${i + 1} reads one column. It takes the text of the cell, checks it with the rule of that column, and returns a value or a reason.\n\n- It never throws\n- It keeps the line number\n\n\`\`\`ts\nexport const part${i} = (cell: string) => rule${i}.check(cell.trim());\n\`\`\`` : prose),
    ]),
  ]).flat();

const top = (js) => js(`document.querySelector('.transcript-scroll').scrollTop = 0`);

/** Click the nth element that matches, as a person would. */
const press = (js, selector, n = 0) => js(`document.querySelectorAll(${JSON.stringify(selector)})[${n}].click()`);

const hang = 600000;
const streaming = (name, script, run, extra = {}) => ({
  name: `tr-${name}`,
  state: base(),
  sessions,
  script,
  ...extra,
  async run(t) {
    t.js(`window.__meccha.engine.send(${JSON.stringify(extra.ask || 'Bookings land on the wrong day in the US. Find out why and fix it.')})`);
    await run(t);
  },
});

const findBar = async ({ win, type }, words) => {
  win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'F', modifiers: ['control'] });
  win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'F', modifiers: ['control'] });
  await new Promise((r) => setTimeout(r, 200));
  if (words) await type(words);
  await new Promise((r) => setTimeout(r, 250));
};
/** What the find bar says, and whether the match it is at can be seen. */
const FOUND = `(() => {
  const total = (document.querySelector('.find-total') || {}).textContent;
  const more = document.querySelector('.find-more');
  const [range] = CSS.highlights.get('find-current') || [];
  const r = range && range.getBoundingClientRect();
  const s = document.querySelector('.transcript-scroll').getBoundingClientRect();
  const b = document.querySelector('.find-bar').getBoundingClientRect();
  return { total, more: more && !more.hidden ? more.firstChild.textContent : '', text: range ? range.toString() : '', seen: !!r && r.height > 0 && r.top >= s.top && r.bottom <= s.bottom && !(r.right > b.left && r.top < b.bottom) };
})()`;
const expectFound = async (js, want) => {
  const got = await js(FOUND);
  for (const [k, v] of Object.entries(want)) if (got[k] !== v) await js(`console.error(${JSON.stringify(`find: ${k} is ${JSON.stringify(got[k])}, not ${JSON.stringify(v)}`)})`);
};

const check = async (js, what, code) => (await js(code)) || js(`console.error(${JSON.stringify(`failed: ${what}`)})`);
/** Press a control with the keyboard, and see that the keyboard is somewhere after it. */
const pressAndKeep = async ({ js, key, wait }, selector, where) => {
  await check(js, `${selector} is there`, `(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (el) el.focus(); return !!el && document.activeElement === el; })()`);
  await key('Space');
  await wait(400);
  const at = await js(`document.activeElement.tagName + '.' + document.activeElement.className + '#' + document.activeElement.id`);
  await check(js, `after ${selector} the keyboard is at ${at}, not ${where}`, `document.activeElement.matches(${JSON.stringify(where)})`);
};
const COMPOSER = 'textarea';

module.exports = [
  scene('prose', [user('How does the importer work?'), reply([text(prose)])], {
    async run({ js, shot, wait }) {
      await top(js);
      await wait(100);
      await shot('1');
      await js(`document.querySelector('.transcript-scroll').scrollTop = 560`);
      await wait(100);
      await shot('2');
    },
  }),
  scene('code', [user('Show me the change.'), reply([text(codes)])], {
    async run({ js, shot, hover, click, wait }) {
      await top(js);
      await hover('.code-block');
      await shot();
      await click('.code-block .code-wrap');
      await wait(100);
      await shot('wrapped');
    },
  }),
  scene('languages', [user('日本語とアラビア語でも大丈夫？'), reply([text(languages)])]),
  scene('narrow', [user('How does the importer work, and what is left to do before the release on Friday?'), reply([...fixedDates[1].blocks.slice(0, 7), text(prose)])], {
    size: '720x520',
    async run({ js, shot, wait }) {
      await top(js);
      await wait(100);
      await shot('1');
      await js(`document.querySelector('.transcript-scroll').scrollTop = 700`);
      await wait(100);
      await shot('2');
    },
  }),
  scene('chat-900', fixedDates, { size: '900x700' }),
  scene('attachments', [
    user('These three show the problem. The last one is the export it came from.', [
      { path: `${HOME}\\Pictures\\error.png`, name: 'error.png', kind: 'image' },
      { path: `${HOME}\\Pictures\\calendar.png`, name: 'calendar.png', kind: 'image' },
      { path: `${ATLAS}\\data\\bookings-february-2026-with-a-long-name.csv`, name: 'bookings-february-2026-with-a-long-name.csv', kind: 'file' },
      { path: `${ATLAS}\\src`, name: 'src', kind: 'folder' },
    ]),
    reply([text('The calendar shows 28 February where the export says 1 March.')]),
    user(longPaste),
    reply([text('Five rows were rejected because their date had passed.')]),
    user('ok'),
  ], {
    async run({ js, shot, hover, wait }) {
      await top(js);
      await wait(150);
      await shot();
      await press(js, '.bubble .unfold');
      await hover('.bubble');
      await wait(100);
      await shot('unfolded');
    },
  }),
  scene('work', [user('Do one of everything.'), reply([text('Working through it.'), ...kinds, text('Everything was looked at once.')])], {
    async run({ js, shot, wait, hover }) {
      await wait(100);
      await shot('1-closed');
      await press(js, '.work-line');
      await wait(200);
      await top(js);
      await hover('.work-step:nth-child(4) .work-step-main');
      await shot('2-steps');
      const steps = await js(`document.querySelectorAll('.work-step-main').length`);
      for (let i = 0; i < steps; i += 1) await press(js, '.work-step-main', i);
      await wait(250);
      const height = await js(`document.querySelector('.transcript-scroll').scrollHeight`);
      for (let y = 0, page = 1; y < height && page < 9; y += 700, page += 1) {
        await js(`document.querySelector('.transcript-scroll').scrollTop = ${y}`);
        await wait(80);
        await shot(`3-open-${page}`);
      }
    },
  }),
  scene('single', [
    user('Four small things.'),
    reply([kinds[6], text('That is the parser.'), kinds[5], text('Still red, as expected.'), kinds[14], text('I may not push, so this waits for you.'), kinds[3], text('Three test files.'), thinking('Only a thought about the order of things, nothing more.'), text('Done.')]),
  ], {
    async run({ js, shot, wait }) {
      await wait(100);
      await shot('closed');
      await press(js, '.work-line', 0);
      await press(js, '.work-line', 1);
      await wait(200);
      await top(js);
      await shot('open');
    },
  }),
  scene('actions', fixedDates.concat([user('Thanks. Correct those rows too, please.'), reply([text('All 581 rows are correct now.')])]), {
    async run({ js, shot, hover, click, wait }) {
      await hover('.msg.user:nth-last-child(2) .bubble');
      await wait(200);
      await shot('person');
      await hover('.msg.reply:last-child .md');
      await wait(200);
      await click('.msg.reply:last-child [data-tip="About this reply"]');
      await wait(250);
      await shot('about');
      await js(`window.__meccha.closeMenu()`);
      await js(`document.querySelector('.transcript-scroll').scrollTop = 300`);
      await wait(400);
      await shot('jump');
    },
  }),
  scene('keyboard', fixedDates.slice(0, 2), {
    async run({ js, key, shot, wait, win }) {
      // A window nobody sees has no focus: tell the page that it does.
      if (!win.webContents.debugger.isAttached()) win.webContents.debugger.attach();
      await win.webContents.debugger.sendCommand('Emulation.setFocusEmulationEnabled', { enabled: true });
      await js(`document.querySelectorAll('.work-line')[1].focus()`);
      await key('Tab');
      await key('Tab');
      await wait(200);
      await shot('focus');
    },
  }),
  scene('denied', [
    user('Publish it.'),
    reply([text('The package is ready. Two steps need your yes.'), tool('Bash', { command: 'npm publish --access public' }, 'Permission denied', { status: 'denied' }), tool('Edit', { file_path: `${HOME}\\.npmrc`, old_string: 'a', new_string: 'b' }, 'Permission denied', { status: 'denied' })], {
      denials: [
        { tool: 'Bash', input: { command: 'npm publish --access public' }, reason: 'Commands that change things outside this folder need a yes', summary: 'npm publish --access public', toolUseId: 'a' },
        { tool: 'Edit', input: { file_path: `${HOME}\\.npmrc` }, reason: 'The file is outside this folder', summary: `${HOME}\\.npmrc`, toolUseId: 'b' },
      ],
    }),
  ], { chat: { title: 'Publish the package' } }),
  scene('denied-allow', [
    user('Tag it and send it.'),
    reply([tool('Bash', { command: 'git tag v2.4.0' }, 'Permission denied', { status: 'denied' }), text('These steps need your yes.')], {
      denials: [
        { tool: 'Bash', input: { command: 'git tag v2.4.0' }, reason: 'Bash requires approval', summary: 'git tag v2.4.0', toolUseId: 'a' },
        { tool: 'Bash', input: { command: `cd ${ATLAS.replace(/\\/g, '/')} && git push origin v2.4.0\ngit push origin main` }, reason: 'Bash requires approval', summary: 'git push origin v2.4.0', toolUseId: 'b' },
        { tool: 'mcp__issues__create_issue', input: { title: 'Release 2.4.0', labels: ['release'] }, reason: 'mcp__issues__create_issue requires approval', summary: 'Release 2.4.0', toolUseId: 'c' },
      ],
    }),
  ]),
  scene('denied-many', [
    user('Clean up.'),
    reply([text('These steps need your yes.')], {
      denials: [...Array.from({ length: 7 }, (_, i) => `git tag -d v1.${i}.0`), 'git push --force origin main'].map((command, i) => ({ tool: 'Bash', input: { command }, reason: 'Bash requires approval', summary: command, toolUseId: `d${i}` })),
    }),
  ], {
    async run({ js, shot, wait }) {
      const card = `document.querySelector('.refusal')`;
      await wait(200);
      await check(js, 'what is not shown is said', `${card}.querySelectorAll('li').length === 6 && /Show all 8/.test(${card}.textContent) && !${card}.textContent.includes('--force') && !!${card}.querySelector('.unfold')`);
      await shot();
      await press(js, '.refusal .unfold');
      await check(js, 'all of them are on the page', `${card}.querySelectorAll('li').length === 8 && ${card}.textContent.includes('--force')`);
      await shot('all');
    },
  }),
  scene('focus', [user('Do one of everything.'), reply([...kinds, text('Half of it is')], { stopped: true, meta: null })], {
    chat: { untrusted: true },
    script: [{ wait: 600 }, { tools: [{ name: 'Bash', input: { command: 'npm test' }, result: longLog, ms: 1800 }] }, { wait: 1200 }, { text: 'Done.' }],
    async run(t) {
      const { js, wait, waitFor, shot, key } = t;
      await pressAndKeep(t, '.trust-bar .notice > .btn', COMPOSER);
      await press(js, '.work-line');
      const steps = await js(`document.querySelectorAll('.work-step-main').length`);
      for (let i = 0; i < steps; i += 1) await press(js, '.work-step-main', i);
      await wait(200);
      await pressAndKeep(t, '.numbered > .unfold', '.box-body[tabindex="0"]');
      await shot('all-lines');
      await pressAndKeep(t, '.shell .unfold', '.box-body[tabindex="0"]');
      await pressAndKeep(t, '.reply-stopped .btn', COMPOSER);
      await check(js, 'a reply that starts is said', `document.querySelector('#transcript > [aria-live]').textContent === 'Meccha is working'`);

      // The only step of a run ends while its detail has the keyboard.
      const step = '.msg.reply:last-child .work';
      await waitFor(`/Running/.test(document.querySelector('${step}')?.textContent)`);
      await press(js, `${step}-line`);
      await js(`document.querySelector('${step}-step-main').focus()`);
      await key('Space');
      await js(`(() => { const el = document.querySelector('${step}-step .icon-btn'); el.focus(); return document.activeElement === el; })()`);
      await waitFor('window.__meccha.idle()');
      await wait(500);
      await check(js, 'the keyboard stays in a step that ends', `!!document.activeElement.closest('${step}-step')`);
      await check(js, 'the end is said', `/Meccha replied: Done/.test(document.querySelector('#transcript > [aria-live]').textContent)`);
      await shot('ended');
      await press(js, `${step}-line`);
      await press(js, `${step}-line`);
      await check(js, 'one step alone is laid out so when it opens again', `!!document.querySelector('${step}-body.lone')`);

      await pressAndKeep(t, '.msg.reply:last-child [aria-haspopup="dialog"]', '.reply-about');
      await key('Tab');
      await check(js, 'Tab reaches the copy button', `document.activeElement.matches('.reply-about .btn')`);
      await shot('about');
      await key('Escape');
      await wait(150);
      await check(js, 'Esc closes it and gives the keyboard back', `document.activeElement.matches('[aria-haspopup="dialog"][aria-expanded="false"]') && !document.querySelector('.reply-about')`);
      await t.click('.msg.reply:last-child [aria-haspopup="dialog"]');
      await wait(150);
      await t.click('.msg.reply:last-child [aria-haspopup="dialog"]');
      await wait(150);
      await check(js, 'a second click closes it', `!document.querySelector('.reply-about')`);
    },
  }),
  scene('focus-again', [user('Why?'), reply([], { error: true, meta: null, failure: { title: 'The model server is not answering', detail: 'Try again.' } })], {
    async run(t) {
      await pressAndKeep(t, '.failure-actions .btn', COMPOSER);
      await t.shot();
    },
  }),
  scene('denied-one', [user('Publish it.'), reply([tool('Bash', { command: 'npm publish' }, 'Permission denied', { status: 'denied' }), text('Publishing needs your yes.')], { denials: [{ tool: 'Bash', input: { command: 'npm publish' }, reason: '', summary: 'npm publish', toolUseId: 'a' }] })], { chat: { untrusted: true }, size: '720x520' }),
  scene('failed', [
    user('Why is the nightly import so slow?'),
    reply([], { error: true, meta: null, failure: { title: 'The model server is not answering', detail: 'Nothing answers at https://models.example.com. Check that the server is running, then try again.', raw: 'connect ECONNREFUSED models.example.com:443\nTried 5 times in 42 seconds.', action: { id: 'settings.open', label: 'Model settings', arg: 'model' } } }),
  ], {
    async run({ js, shot, wait }) {
      await check(js, 'the way to the settings is offered at launch', `/Model settings/.test(document.querySelector('.failure-actions').textContent)`);
      await shot();
      await press(js, '.reply-failure .disclosure');
      await wait(100);
      await shot('details');
    },
  }),
  scene('stopped', [
    user('Compare SQLite and Postgres for the importer.'),
    reply([tool('Bash', { command: 'npm run bench' }, '', { status: 'stopped' }), text('SQLite writes the February file in 0.4 seconds. Postgres needs')], { stopped: true, meta: null, notes: ['Skill "release-notes" has no description and was left out.', 'The hook "lint" took 3 seconds.'] }),
  ]),
  scene('empty-reply', [user('Go on.'), reply([], {})]),
  scene('untrusted', fixedDates, { chat: { untrusted: true } }),
  scene('untrusted-said', fixedDates, {
    chat: { untrusted: true },
    size: '1024x720',
    async run({ js, wait, shot }) {
      await js(`window.__meccha.toast('Remembered for this folder', { tone: 'ok', ms: 60000 }); 1`);
      await wait(400);
      await check(js, 'what is said for a moment lies under the band', `document.querySelector('.toast').getBoundingClientRect().top >= document.querySelector('.trust-bar').getBoundingClientRect().bottom`);
      await shot();
    },
  }),
  {
    name: 'tr-long',
    state: base(),
    sessions,
    async run({ js, shot, wait, waitFor }) {
      // Too much for the command line a scene's state travels on.
      await js(`window.__meccha.restoreChat(${JSON.stringify({ ...withChat([]).chats.x1, messages: many() })}); window.__meccha.openChat('x1');`);
      await wait(300);
      await shot('end');
      // Switch away and back, and take the time of it.
      const open = await js(`(async () => { const m = window.__meccha; m.openChat('c2'); await new Promise((r) => setTimeout(r, 200)); const t = performance.now(); m.openChat('x1'); const built = performance.now() - t; document.querySelector('.transcript-scroll').getBoundingClientRect(); const laid = performance.now() - t; return { built, laid }; })()`);
      console.log(`  600 messages: built in ${open.built.toFixed(0)} ms, laid out after ${open.laid.toFixed(0)} ms`);
      // Only what is near is built; the last of it is what one sees.
      await waitFor(`document.querySelector('.msg:last-child').childElementCount > 0`);
      const end = await js(`(() => { const s = document.querySelector('.transcript-scroll'); return s.scrollHeight - s.scrollTop - s.clientHeight; })()`);
      if (Math.abs(end) > 2) console.error(`  PROBLEM: ${end} px away from the end after filling`);
      await js(`document.querySelector('.transcript-scroll').scrollTop = 24000`);
      await wait(400);
      const before = await js(`(() => { const s = document.querySelector('.transcript-scroll').getBoundingClientRect(); const e = [...document.querySelectorAll('.msg')].find((x) => x.getBoundingClientRect().bottom > s.top); return [e.textContent.slice(0, 40), Math.round(e.getBoundingClientRect().top)]; })()`);
      await js(`(async () => { const m = window.__meccha; m.openChat('c2'); await new Promise((r) => setTimeout(r, 200)); m.openChat('x1'); })()`);
      await wait(1200);
      const after = await js(`(() => { const s = document.querySelector('.transcript-scroll').getBoundingClientRect(); const e = [...document.querySelectorAll('.msg')].find((x) => x.getBoundingClientRect().bottom > s.top); return [e.textContent.slice(0, 40), Math.round(e.getBoundingClientRect().top)]; })()`);
      console.log(`  place before ${before} and after ${after}`);
      await shot('middle');
    },
  },

  // ── While it works ──
  scene('find', fixedDates, {
    async run(t) {
      const { js, key, shot } = t;
      await findBar(t, 'date');
      await shot();
      await key('Enter');
      await key('Enter', ['shift']);
      await key('Enter', ['shift']);
      await js(FOUND);
      await shot('previous');
      await js(`document.querySelector('.find-bar input').select()`);
      await t.type('nowhere to be found');
      await t.wait(200);
      await expectFound(js, { total: 'No results' });
      await shot('none');
      await key('Escape');
      if (!(await js(`!document.querySelector('.find-bar') && document.activeElement.tagName === 'TEXTAREA' && !CSS.highlights.size`))) await js(`console.error('find: Esc did not clean up')`);
    },
  }),
  scene('find-keys', fixedDates, {
    async run(t) {
      const { js, key, wait } = t;
      const check = async (what, code) => (await js(code)) || js(`console.error(${JSON.stringify(`find: ${what}`)})`);
      await js(`window.__meccha.runAction('palette.open')`);
      await wait(200);
      await t.type('find in this');
      await wait(200);
      await key('Enter');
      await wait(300);
      await check('the palette opens it with the keyboard in it', `document.activeElement.matches('.find-bar input')`);
      await key('Escape');
      await findBar(t, 'date');
      await js(`window.__meccha.runAction('composer.focus')`);
      await findBar(t);
      await check('Ctrl+F takes the keyboard back to an open bar', `document.activeElement.matches('.find-bar input') && document.activeElement.value === 'date'`);
      await js(`window.__meccha.openChat('c2')`);
      await wait(200);
      await check('another chat closes it', `!document.querySelector('.find-bar') && !CSS.highlights.size && !document.querySelector('.finding')`);
      await js(`window.__meccha.openChat('x1'); window.__meccha.runAction('shortcuts.show')`);
      await wait(300);
      await check('it is in the sheet', `/Find in this chat/.test(document.querySelector('.shortcuts').textContent)`);
      await t.shot('sheet');
    },
  }),
  scene('find-steps', [user('Do one of everything.'), reply([text('Working through it.'), ...kinds, text('Everything was looked at once.')]), user('And the log?'), reply([tool('Bash', { command: 'npm test' }, longLog), text('All green.')])], {
    async run(t) {
      const { js, key, shot, wait } = t;
      await findBar(t, 'case-07');
      await expectFound(js, { total: '', more: 'In 2 closed steps' });
      await shot('closed');
      await key('Enter');
      await wait(200);
      await expectFound(js, { total: '1 of 2', more: '', text: 'case-07', seen: true });
      await shot('open');
    },
  }),
  scene('find-narrow', [user('Where are bookings read?'), reply([text(prose)]), user(longPaste), reply([text('Five rows were rejected.')])], {
    size: '720x520',
    async run(t) {
      const { js, key, shot, wait } = t;
      await findBar(t, 'row=33');
      await wait(200);
      await expectFound(js, { total: '1 of 1', seen: true });
      await shot('folded');
      await js(`document.querySelector('.find-bar input').select()`);
      await t.type('bookings');
      await wait(100);
      await key('Enter');
      await wait(200);
      await expectFound(js, { total: '1 of 1', text: 'bookings', seen: true });
      await shot('first');
    },
  }),
  {
    name: 'tr-find-long',
    state: base(),
    sessions,
    async run(t) {
      const { js, key, shot, wait, waitFor } = t;
      await js(`window.__meccha.restoreChat(${JSON.stringify({ ...withChat([]).chats.x1, messages: many() })}); window.__meccha.openChat('x1');`);
      await findBar(t, 'part12 =');
      await waitFor(`/of/.test(document.querySelector('.find-total').textContent)`);
      await wait(300);
      await expectFound(js, { total: '1 of 1', text: 'part12 =', seen: true });
      await shot();
      const took = await js(`(async () => { const f = document.querySelector('.find-bar input'); const out = {}; for (const w of ['e', 'er', 'importer', '']) { f.value = w; const t = performance.now(); f.dispatchEvent(new Event('input')); const own = performance.now() - t; await new Promise((r) => requestAnimationFrame(() => setTimeout(r))); out[w] = [Math.round(own), Math.round(performance.now() - t), document.querySelector('.find-total').textContent]; } return JSON.stringify(out); })()`);
      console.log(`  find in 600 messages [ms, ms to the picture, total]: ${took}`);
      // What the messages say has to be what the page says once it is built.
      const both = await js(`(async () => { const { page } = await import('./js/chat/transcript.js'); const f = document.querySelector('.find-bar input'); const total = async (w) => { f.value = w; f.dispatchEvent(new Event('input')); do await new Promise((r) => setTimeout(r, 200)); while (document.querySelector('.find-total').ariaBusy === 'true'); return document.querySelector('.find-total').textContent.split(' of ')[1]; }; const words = ['er', 'e', 'importer', 'read']; const before = []; for (const w of words) before.push(await total(w)); for (const v of page.views()) page.fill(v); const after = []; for (const w of words) after.push(await total(w)); return [before.join(' '), after.join(' ')]; })()`);
      if (both[0] !== both[1]) await js(`console.error(${JSON.stringify(`find: ${both[0]} in the messages, ${both[1]} on the page`)})`);
      await js(`document.querySelector('.find-bar input').value = 'column'; document.querySelector('.find-bar input').dispatchEvent(new Event('input')); 0`);
      for (let i = 0; i < 6; i += 1) {
        await key('Enter', i > 3 ? ['shift'] : []);
        await wait(120);
        await expectFound(js, { text: 'column', seen: true });
      }
    },
  },
  streaming('find-live', [{ text: `${prose}\n\n${codes}\n\n${prose}` }], async (t) => {
    const { js, shot, wait, waitFor } = t;
    await waitFor(`/One more thing/.test(document.querySelector('.reply-body')?.textContent)`);
    await findBar(t, 'rows');
    const place = `document.querySelector('.find-bar') && CSS.highlights.get('find-current').values().next().value?.getBoundingClientRect().top`;
    const before = await js(place);
    const count = await js(`document.querySelector('.find-total').textContent`);
    await shot('1');
    await wait(2500);
    const after = await js(place);
    const later = await js(`document.querySelector('.find-total').textContent`);
    console.log(`  while it streams: ${count} at ${before}, then ${later} at ${after}`);
    if (Math.abs(before - after) > 2) await js(`console.error('find: the match moved')`);
    await expectFound(js, { seen: true });
    await shot('2');
  }, { speed: 1 }),
  streaming('live-first', [{ wait: hang }], async ({ shot, wait }) => {
    await wait(700);
    await shot();
  }),
  streaming('live-tool', [{ text: "I'll look at how dates are parsed, then reproduce the failure." }, { tools: [{ name: 'Read', input: { file_path: `${ATLAS}\\src\\dates.ts` }, result: '     1\ta', ms: 60 }, { name: 'Bash', input: { command: 'npm test -- dates --reporter=verbose' }, ms: hang }] }], async ({ js, shot, wait, waitFor }) => {
    await waitFor(`/Running/.test((document.querySelector('.work-line') || {}).textContent)`);
    await wait(3300);
    await shot('line');
    await press(js, '.work-line');
    await wait(200);
    await shot('open');
  }),
  streaming('live-agents', [
    { system: { subtype: 'subagent_state', agent_id: 'a1', state: 'running' } },
    { system: { subtype: 'subagent_state', agent_id: 'a2', state: 'running' } },
    { system: { subtype: 'subagent_state', agent_id: 'a3', state: { queued: { position: 1 } } } },
    { tools: [{ name: 'Agent', input: { description: 'Read how the importer stores rows', prompt: 'x' }, ms: hang }, { name: 'Agent', input: { description: 'Measure the write speed with 10,000 rows', prompt: 'x' }, ms: hang }, { name: 'Agent', input: { description: 'Look for known limits of the database', prompt: 'x' }, ms: hang }] },
  ], async ({ shot, wait }) => {
    await wait(2600);
    await shot();
  }),
  streaming('live-status', [{ text: 'Looking at the import first.' }, { system: { subtype: 'api_retry', attempt: 2, max_retries: 5 } }, { wait: hang }], async ({ shot, wait }) => {
    await wait(900);
    await shot();
  }),
  streaming('live-text', [{ text: `${prose.slice(0, 1395)}` }, { wait: hang }], async ({ shot, waitFor }) => {
    await waitFor(`/Every cell is/.test(document.querySelector('.md')?.textContent)`);
    await shot('1-list');
    await waitFor(`!!document.querySelector('.md table tbody td')`);
    await shot('2-table');
  }),
  streaming('live-code', [{ text: codes }, { wait: hang }], async ({ shot, waitFor }) => {
    await waitFor(`/plain\\[1\\]/.test(document.querySelector('.code-block code')?.textContent)`);
    await shot('1-open');
    await waitFor(`document.querySelectorAll('.code-block').length > 2`);
    await shot('2-later');
  }),
];
