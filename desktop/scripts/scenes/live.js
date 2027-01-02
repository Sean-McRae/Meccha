'use strict';

// One window: what Meccha asks, commands and their output, steering, the live
// part of the activity panel, and what it sees.
// asks and live are not saved with a chat, so they are put in once it is open.

const { ATLAS, fixedDates, now, sessions, withChat } = require('./fixtures.js');

const SIZES = ['1320x860', '900x700', '720x520'];
const E = '\x1b[';
const give = (s, fields) => s.js(`(() => {
  const m = window.__meccha; const c = m.currentChat();
  Object.assign(c, ${JSON.stringify(fields)});
  for (const name of ['ask', 'live']) m.emit(name, c.id);
})()`);
const must = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 160)')}`);
};
const ask = (fields) => ({ id: 'a1', run: 'r', kind: 'permission', agent: null, tool: 'Bash', toolUseId: 't', input: {}, title: 'Run a command', warnings: [], said: '', reason: '', always: null, text: '', questions: [], at: now, answering: false, ...fields });
const PUSH = ask({ input: { command: 'git push --force origin fix/import-dates', description: 'Publish the fix' }, title: 'Run a command', warnings: ['Overwrites the history of a remote branch. This cannot be undone from here.'], said: 'Publish the fix', always: "Yes, and don't ask again for this exact command" });
const EDIT = ask({ id: 'a2', at: now + 1, tool: 'Edit', title: 'Change src/dates.ts', input: { file_path: `${ATLAS}\\src\\dates.ts`, old_string: 'export function parseDate(text: string) {\n  return new Date(text);\n}', new_string: 'const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n\nexport function parseDate(text: string) {\n  const plain = PLAIN.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n  return new Date(text);\n}' }, always: "Yes, and don't ask again for edits in this folder" });
const LONG = ask({ id: 'a3', title: 'Run a script', tool: 'Bash', input: { command: `for f in $(ls backups); do\n${Array.from({ length: 40 }, (_, i) => `  check --row ${i + 1} "$f" || exit ${i + 1}`).join('\n')}\ndone` }, always: "Yes, and don't ask again for this exact command" });
const SENDS = ask({ id: 'a7', tool: 'GoalUpdate', title: 'Let this mission send without asking you each time?', input: { sends: [{ place: 'Mail', recipient: 'Anna', what: 'the weekly report' }, { place: 'blog.example', recipient: '', what: 'the news of the week' }] }, warnings: ['Sends to Anna in Mail: “the weekly report”', 'Sends or publishes something on blog.example: “the news of the week”', 'Yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked'], reason: 'yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked', allow: 'Yes', deny: 'No, ask me each time' });
// The other reasons there are to ask, and more than one of them at once.
const ASKS = {
  rule: ask({ input: { command: 'npm publish' }, warnings: ['Publishes a package', 'Your rule Bash(npm publish:*) asks every time'], reason: 'ask rule `Bash(npm publish:*)`', always: null }),
  outside: ask({ tool: 'Write', title: 'Create notes.txt', input: { file_path: 'C:\\Users\\Robin\\notes.txt', content: 'Tides at six.\n' }, warnings: ['Write outside the folder: C:\\Users\\Robin\\notes.txt'], reason: 'write outside the working directory: C:\\Users\\Robin\\notes.txt', always: 'Yes, allow all edits this session' }),
  many: ask({ input: { command: 'node get.js && git push', description: 'Load the tides and publish them' }, warnings: ['Pushes to a remote repository', 'Runs outside the sandbox: it can change any file and use the network', 'Goes on running after Meccha exits', 'Get.js came from tides.example in this session and has not run before'], reason: 'get.js came from tides.example in this session and has not run before', always: null }),
  works: ask({ tool: 'Browser', title: 'Use the browser · mail.example', input: { action: 'click', index: 4, '@page': { sites: ['mail.example'], acts: ['sends or publishes something'], alone: true, names: { 4: 'Send' }, sends: [{ place: 'mail.example', to: 'Anna', what: 'Lunch at one?' }] } }, warnings: ['Sends to Anna on mail.example: “Lunch at one?”', 'A lasting yes is for working there: sending is asked for by itself'], reason: 'Browser requires approval', always: 'Yes, and let Meccha work on mail.example in this chat' }),
  plain: ask({ input: { command: 'npm test', description: 'Run the tests' }, reason: 'Bash requires approval', always: "Yes, and don't ask again for `npm test` commands" }),
};
const PLAN = ask({ id: 'a4', kind: 'plan', tool: 'ExitPlanMode', title: 'Start on this plan?', text: '## Read dates the same way everywhere\n\n1. Read plain dates as local time in `src/dates.ts`.\n2. Add a test that runs in three time zones.\n3. Find bookings that were imported a day early and list them, without changing them.\n\n**Not part of this:** the export, which already writes full timestamps.', always: 'Yes, and accept edits as you go' });
const ONE = ask({ id: 'a5', kind: 'question', tool: 'AskUserQuestion', title: '', questions: [{ header: 'Old rows', question: 'What should happen to the 581 bookings that were imported a day early?', multi: false, options: [{ label: 'Correct them', description: 'Moves each one by a day and keeps a list of what changed.' }, { label: 'Only list them', description: 'Writes a file you can check first.' }, { label: 'Leave them', description: '' }] }] });
const MANY = ask({ id: 'a6', kind: 'question', tool: 'AskUserQuestion', title: '', questions: [
  { header: 'Zones', question: 'Which time zones should the tests cover?', multi: true, options: [{ label: 'New York', description: '' }, { label: 'London', description: '' }, { label: 'Tokyo', description: '' }] },
  { header: 'Name', question: 'What should the branch be called?', multi: false, options: [] },
] });

const COMMANDS = { commands: [
  { usage: '/help [name]', group: 'Start', description: 'What you can ask for' },
  { usage: '/clear', group: 'Start', description: 'Begin a new chat', aliases: ['new'] },
  { usage: '/resume', group: 'Start', description: 'Go on with an earlier chat' },
  { usage: '/plan [task]', group: 'Work', description: 'Think it through first, then ask before starting' },
  { usage: '/review [what]', group: 'Work', description: 'Read the changes and look for mistakes' },
  { usage: '/compact [what to keep]', group: 'Session', description: 'Sum up the chat so far to make room' },
  { usage: '/context', group: 'Session', description: 'What fills the memory of the model' },
  { usage: '/rewind', group: 'Session', description: 'Go back to an earlier point' },
  { usage: '/mission <goal>', group: 'Long runs', description: 'Work towards a goal until it is reached', subcommands: [['status', 'How far it is'], ['pause', 'Stop for now'], ['resume', 'Go on']] },
  { usage: '/tasks', group: 'Long runs', description: 'Commands and helpers in the background' },
  { usage: '/model [name]', group: 'Setup', description: 'Choose the model' },
  { usage: '/memory', group: 'Setup', description: 'What Meccha knows about this folder' },
  { usage: '/doctor', group: 'Setup', description: 'Look for what is not right' },
  { usage: '/permissions', group: 'Setup', description: 'What Meccha may do on its own' },
  { usage: '/release [version]', group: 'Yours', description: 'Write the notes and tag the release' },
  { usage: '/spreadsheets', group: 'Skills', description: 'Read, write and check spreadsheets' },
  { usage: '/diagrams', group: 'Skills', description: 'Draw how something fits together' },
] };
const commands = (s) => s.js(`import('./js/composer/commands.js').then((m) => m.setCommands(${JSON.stringify(COMMANDS)}))`);

const live = (fields = {}) => ({ status: 'ready', full: true, mode: 'default', modes: ['default', 'acceptEdits', 'plan', 'bypassPermissions'], model: 'sonata-large', effort: 'high', context: { used: 124000, window: 200000 }, todos: [], tasks: [], agents: [], mission: null, trust: true, ...fields });
const BUSY = live({
  tasks: [
    { id: 'bg_1', command: 'npm run dev', status: 'running', tail: ['  VITE ready in 412 ms', '', '  Local:   http://localhost:5173/', `${E}2m10:41:07${E}0m ${E}36m[vite]${E}0m hmr update /src/dates.ts`] },
    { id: 'bg_2', command: 'npm run build -- --report', status: 'exited 1', tail: [`${E}31merror${E}0m during build: src/map.ts (41,7)`] },
  ],
  agents: [
    { id: 's-1', parentId: null, type: 'Explore', description: 'Find every place that reads a date', model: 'sonata-mini', doing: 'Reading src/api/session.ts', tokens: 18400, summary: '', durationMs: null, running: true, startedAt: now - 74e3 },
    { id: 's-2', parentId: null, type: 'general-purpose', description: 'Check the imports from February', model: 'sonata-large', doing: '', tokens: 42100, summary: '311 of 1,204 rows are a day early. All of them came from the plain date format.', durationMs: 126e3, running: false, startedAt: now - 200e3 },
  ],
  mission: { goal: 'Every booking shows on the right day, in every time zone', phase: 'verify', criteria: [{ text: 'Plain dates are read as local time', state: 'met' }, { text: 'Tests pass in three time zones', state: 'in progress' }, { text: 'Old rows are corrected and listed', state: 'open' }], next: 'Run the tests with TZ set to Asia/Tokyo', blockers: ['Needs your yes to change 581 old rows'] },
  todos: [{ content: 'Read the parser', status: 'completed' }, { content: 'Test three time zones', activeForm: 'Testing three time zones', status: 'in_progress' }, { content: 'List the old rows', status: 'pending' }],
});

const DRAWN = '<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="1000"><rect width="1600" height="1000" fill="#dfe5ea"/><rect x="160" y="110" width="1280" height="780" rx="14" fill="#fff"/><rect x="160" y="110" width="1280" height="56" rx="14" fill="#eef1f4"/><g fill="#c9d2da"><rect x="200" y="210" width="260" height="22" rx="6"/><rect x="200" y="262" width="1200" height="2"/><rect x="200" y="300" width="420" height="18" rx="6"/><rect x="200" y="346" width="380" height="18" rx="6"/><rect x="200" y="392" width="440" height="18" rx="6"/><rect x="200" y="438" width="350" height="18" rx="6"/></g><rect x="1210" y="800" width="180" height="52" rx="10" fill="#3d6f8f"/><text x="1300" y="834" font-family="sans-serif" font-size="24" fill="#fff" text-anchor="middle">Save</text></svg>';
const SCREEN = `data:image/svg+xml;utf8,${encodeURIComponent(DRAWN)}`;
const view = (fields = {}) => ({ source: 'computer', path: 'C:\\Users\\Robin\\AppData\\view-1.png', width: 1600, height: 1000, pointer: [1300, 826], what: 'Click “Save”', at: now, ...fields });
const seen = { thumbnail: { ok: true, dataUrl: SCREEN }, pictures: { [view().path]: DRAWN } };

const LOG = Array.from({ length: 46 }, (_, i) => `${E}90m${String(i + 1).padStart(3)}${E}0m  ${i % 9 === 4 ? `${E}33mwarning${E}0m  the date is missing` : `${E}32mok${E}0m       row ${1200 + i} imported`}`).join('\n');
const command = (line, markdown, fields = {}) => ({ role: 'command', id: `k${line}`, line, markdown, data: null, done: true, ok: true, at: now, endedAt: now, ...fields });
const CONTEXT = `### What fills the context

124,000 of 200,000 tokens, 62 % full.

| | Tokens | Share |
| --- | ---: | ---: |
| The chat | 81,000 | 41 % |
| Files it read | 32,000 | 16 % |
| Tools and rules | 11,000 | 5 % |

\`/compact\` sums up what was said and makes room.`;
const MEMORY = `### What Meccha remembers here

**You asked for**
- Dates in this project are always local time.
- Release notes are written for customers.

**What worked before**
- Tests in three time zones: set \`TZ\` before \`npm test\`.

\`/memory forget 2\` takes one away, \`/learn <lesson>\` adds one.`;
const REWIND = ask({ id: 'a7', kind: 'question', tool: '', toolUseId: '', title: 'Go back to an earlier point', text: 'The files Meccha changed since then go back too.', questions: [{ header: '', question: 'Which point?', multi: false, other: false, options: [{ label: '14:32 · Write the tests too', description: '2 files changed since' }, { label: '14:05 · Bookings land on the wrong day', description: '3 files changed since' }] }] });
const KEY = ask({ id: 'a8', kind: 'question', tool: '', toolUseId: '', title: 'Connect a model', questions: [{ header: '', question: 'Where does the model run?', multi: false, other: false, options: [{ label: 'On this computer', description: 'Nothing leaves it', current: true }, { label: 'At a provider', description: 'Needs a key', input: { placeholder: 'Paste the key', secret: true } }] }] });
const LINE = ask({ id: 'a9', kind: 'input', tool: 'Bash', title: '', prompt: 'Overwrite dist/report.html? (yes/no)', secret: false, input: { command: 'npm run report' } });
const SECRET = ask({ id: 'a10', at: now + 1, kind: 'input', tool: 'Bash', title: 'git push waits for you', prompt: 'Passphrase for the key “work”:', secret: true });

const each = (name, state, run, extra = {}) => SIZES.map((size) => ({ name: `${name}-${size.split('x')[0]}`, state, sessions, size, ...extra, async run(s) { await s.wait(500); await run(s, size); } }));

module.exports = [
  ...each('live-ask', withChat(fixedDates), async (s) => {
    await give(s, { asks: [PUSH, EDIT], live: live() });
    await s.wait(300);
    await must(s, 'document.activeElement.matches(".ask")', 'A question with a warning should have the keyboard, and no answer chosen');
    await s.wait(500);
    await s.key('Enter');
    await s.wait(100);
    await must(s, '!document.querySelector(".ask").matches(".answering, .hidden")', 'A stray Enter answered a question that cannot be undone');
    await must(s, '[...document.querySelectorAll(".ask-choice")].map((b) => b.dataset.choice).join() === "allow,deny,always"', 'Not asking again should stand last');
    await s.shot();
    await s.key('y');
    await s.wait(700);
    await must(s, '!document.querySelector(".ask").matches(".answering, .hidden") && document.activeElement.matches("[data-choice=allow]")', 'A letter should only choose the row');
  }),
  ...each('live-ask-edit', withChat(fixedDates), async (s) => { await give(s, { asks: [EDIT] }); await s.wait(300); await s.shot(); }),
  ...each('live-ask-sends', withChat(fixedDates), async (s) => { await give(s, { asks: [SENDS], live: live() }); await s.wait(300); await s.shot(); }),
  ...each('live-ask-reasons', withChat(fixedDates), async (s) => {
    for (const [name, one] of Object.entries(ASKS)) {
      await give(s, { asks: [], live: live() });
      await give(s, { asks: [{ ...one, id: name }], live: live() });
      await s.wait(300);
      await s.shot(name);
      if (await s.js('document.querySelector(".ask").matches(".more")')) {
        await must(s, 'getComputedStyle(document.querySelector(".ask-more")).visibility === "visible"', 'What goes on below should say so');
        await s.js('for (const el of document.querySelectorAll(".ask, .ask-body")) el.scrollTop = 1e5');
        await s.wait(200);
        await must(s, 'getComputedStyle(document.querySelector(".ask-more")).visibility === "hidden"', 'At the end nothing goes on');
      }
    }
  }),
  ...each('live-ask-plan', withChat(fixedDates), async (s) => { await give(s, { asks: [PLAN] }); await s.wait(300); await s.shot(); }),
  ...each('live-question', withChat(fixedDates), async (s) => { await give(s, { asks: [ONE] }); await s.wait(300); await s.shot(); }),
  {
    name: 'live-ask-keys',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(500);
      // Half a message in the box: the question does not take the keyboard, and typing does not answer.
      await s.js('document.getElementById("input").focus()');
      await s.type('yes and');
      await give(s, { asks: [LONG] });
      await s.wait(900);
      await must(s, 'document.activeElement.id === "input"', 'A question took the keyboard from half a message');
      await s.type(' y');
      await s.wait(600);
      await must(s, 'document.getElementById("input").value === "yes and y" && !document.querySelector(".ask").classList.contains("answering")', 'Typing a message answered');
      await s.shot('1-typing');
      await s.key('a', ['control', 'shift']);
      await must(s, 'document.activeElement.matches("[data-choice=allow]")', 'Ctrl+Shift+A should go to the question');
      await s.key('Down');
      await s.key('Down');
      await must(s, 'document.activeElement.matches("[data-choice=deny]")', 'The arrows should reach No');
      await s.key('Enter');
      await must(s, 'document.activeElement.matches(".ask-note")', 'No should ask what else to do');
      await s.type('Only check the newest backup');
      await s.shot('2-no');
      await s.key('Escape');
      await must(s, 'document.activeElement.matches("[data-choice=deny]")', 'Esc in the note should go back');
    },
  },
  {
    name: 'live-question-many',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(500);
      await give(s, { asks: [MANY] });
      await s.wait(900);
      await s.key('1');
      await s.key('3');
      await must(s, 'document.querySelectorAll(".ask-option[aria-checked=true]").length === 2', 'Two of three should be chosen');
      await s.shot('1');
      await s.js('document.querySelector(".ask-foot .primary").click()');
      await s.wait(100);
      await s.type('fix/import-dates');
      await s.shot('2');
    },
  },
  ...each('live-slash', withChat(fixedDates), async (s) => { await commands(s); await s.js('window.__meccha.runAction("composer.focus")'); await s.js('document.getElementById("input").focus()'); await s.type('/'); await s.wait(400); await s.shot(); }),
  {
    // A skill Meccha makes while the list is open stands in it, and under the reply it can be taken from.
    name: 'live-new-skill',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      const rows = '[...document.querySelectorAll(".mention.commands .menu-item")].map((r) => r.textContent)';
      await s.wait(400);
      await commands(s);
      await s.js('document.getElementById("input").focus()');
      await s.type('/');
      await s.wait(300);
      await must(s, `${rows}.some((t) => t.startsWith('/diagrams') && t.endsWith('Skill'))`, 'their own skills are not in the list a bare "/" opens');
      await s.js(`import('./js/composer/commands.js').then((m) => m.setCommands(${JSON.stringify([...COMMANDS.commands, { name: '/vuln-report', group: 'Skills', kind: 'skill', plugin: null, changed: now, description: 'Use whenever writing up any finding: the format, the evidence, the steps to reproduce it' }])}))`);
      await s.wait(300);
      await must(s, `${rows}.some((t) => t.startsWith('/vuln-report'))`, 'the new skill is not in the open list');
      await s.shot('1-list');
      await s.js('(() => { const i = document.getElementById("input"); i.value = ""; i.dispatchEvent(new Event("input", { bubbles: true })); })()');
      await s.js(`(() => { const m = window.__meccha; const c = m.currentChat(); const msg = c.messages.findLast((x) => x.role === 'assistant'); msg.skills = ['vuln-report']; m.emit('message', { chatId: c.id, msg }); })()`);
      await s.wait(300);
      await must(s, `document.querySelector('.reply-skills').textContent.startsWith('New skill/vuln-report')`, 'the reply does not say that there is a new skill');
      await s.js('document.querySelector(".reply-skills").scrollIntoView({ block: "center" })');
      await s.wait(200);
      await s.shot('2-reply');
      await s.js('document.querySelector(".reply-skills .cmd-chip").click()');
      await must(s, `document.getElementById('input').value === '/vuln-report '`, 'the skill is not in the message box');
    },
  },
  {
    name: 'live-lines',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(400);
      await commands(s);
      await s.js('document.getElementById("input").focus()');
      const write = async (words, name) => {
        await s.js('(() => { const i = document.getElementById("input"); i.value = ""; i.dispatchEvent(new Event("input", { bubbles: true })); })()');
        await s.type(words);
        await s.wait(250);
        await s.shot(name);
      };
      await write('/mis', '1-find');
      await write('/mission ', '2-after');
      await write('/compact keep the table of rows', '3-command');
      await write('!git status --short', '4-shell');
      await write('#Dates in this project are always local time', '5-lesson');
      await write('/nothing-like-this at all', '6-unknown');
    },
  },
  ...each('live-output', withChat([...fixedDates, command('/context', CONTEXT), command('!node scripts/import.js --check', LOG, { at: now - 4200 }), command('!npm test -- map', `${E}31mFAIL${E}0m tests/map.test.ts\n  × draws on a small screen`, { ok: false }), command('#Dates in this project are always local time', ''), command('/memory', MEMORY)]), async (s) => {
    await s.shot('end');
    await must(s, '[...document.querySelectorAll(".cmd-chip")].some((b) => b.textContent === "/learn <lesson>")', 'A command named in the text should be a button');
    await s.js(`document.querySelector('.msg.command').scrollIntoView()`);
    await s.wait(400);
    await s.shot('start');
    await s.js('[...document.querySelectorAll(".cmd-chip")].find((b) => b.textContent.startsWith("/learn")).click()');
    await must(s, 'document.getElementById("input").value === "/learn "', 'The button should put the command in the message box');
  }),
  ...each('live-input', withChat(fixedDates), async (s) => {
    await give(s, { asks: [LINE, SECRET] });
    await s.wait(300);
    await must(s, 'document.activeElement.matches(".ask-line[type=text]")', 'The field should have the keyboard');
    await s.type('yes');
    await s.shot('1-line');
    await give(s, { asks: [SECRET] });
    await s.wait(300);
    await must(s, 'document.activeElement.matches(".ask-line[type=password]") && !document.activeElement.value', 'A password is typed in a field of its own');
    await s.type('not a real one');
    // Another question comes in: what was typed stays, and stands nowhere but in the field.
    await give(s, { asks: [SECRET, { ...PUSH, at: now + 5 }] });
    await s.wait(200);
    await must(s, 'document.querySelector(".ask-line").value === "not a real one" && !JSON.stringify(window.__meccha.state).includes("not a real one")', 'What is typed should stay in the field alone');
    await s.shot('2-secret');
    await s.js(`document.querySelector('.ask-foot .icon-btn').click()`);
    await must(s, 'document.querySelector(".ask-line").type === "text" && document.querySelector(".ask-line").value === "not a real one"', 'What is typed can be seen');
  }),
  {
    name: 'live-choose',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(500);
      await give(s, { asks: [REWIND] });
      await s.wait(300);
      await must(s, 'document.querySelector(".ask-own").classList.contains("hidden") && document.querySelector(".ask-head .btn").textContent === "Close"', 'A list to choose from has no field, and closes');
      await s.shot('1-rewind');
      await give(s, { asks: [KEY] });
      await s.wait(900);
      await s.key('2');
      await must(s, 'document.activeElement.matches(".ask-own[type=password]") && document.querySelector(".ask-foot .primary").disabled', 'An option that takes a text should ask for it');
      await s.type('invented');
      await must(s, '!document.querySelector(".ask-foot .primary").disabled && !!document.querySelector(".ask-option[aria-checked=true]")', 'With its text the option is an answer');
      await s.shot('2-key');
    },
  },
  ...each('live-help', withChat(fixedDates), async (s) => {
    await commands(s);
    await s.js('document.getElementById("input").focus()');
    await s.type('/help');
    await s.key('Enter');
    await s.waitFor('!!document.querySelector("dialog.help .help-row")', 3000);
    await s.wait(300);
    await s.shot();
    await s.type('mis');
    await must(s, 'document.querySelector(".help-row .help-name").textContent.startsWith("/mission")', 'The command with that name should be the first');
    await s.key('Enter');
    await s.wait(300);
    await must(s, 'document.getElementById("input").value === "/mission " && document.activeElement.id === "input"', 'Enter should put the command in the message box');
  }),
  {
    // The server reads for a while before the first word, and again after a step.
    name: 'live-reading',
    state: withChat(fixedDates),
    sessions,
    script: [
      { lines: [{ type: 'reading', read: null, of: null }] }, { wait: 700 },
      { lines: [{ type: 'reading', read: 3000, of: 15600 }] }, { wait: 300 },
      { lines: [{ type: 'reading', read: 12000, of: 15600 }] }, { wait: 1500 },
      { tools: [{ name: 'Read', input: { file_path: 'src/dates.ts' }, result: '1\tx', ms: 100 }] },
      { lines: [{ type: 'reading', read: 800, of: 2000 }] }, { wait: 60000 },
    ],
    async run(s) {
      const words = '[...document.querySelectorAll(".reply-foot.working .work-words")].at(-1)?.textContent';
      await s.wait(400);
      await s.js('window.__meccha.engine.send("Which release should we take?")');
      await s.waitFor(`${words} === 'Reading your question'`, 5000);
      await s.js('window.fox = document.querySelector(".reply-foot.working .work-mark").firstElementChild; 1');
      await s.waitFor(`${words} === 'The model is reading, 76 % done'`, 5000);
      await must(s, 'window.fox && window.fox === document.querySelector(".reply-foot.working .work-mark").firstElementChild', 'The fox should go on as it was');
      await s.shot('1-question');
      await s.waitFor(`${words} === 'The model is reading, 40 % done'`, 5000);
      await s.shot('2-after-a-step');
    },
  },
  {
    // A look before the work: what it is about, and how far it is.
    name: 'live-lookup',
    state: withChat(fixedDates),
    sessions,
    script: [{ tools: [{ id: 'look', name: 'LookUp', input: { personal: false, own: [], hard: false, look: [{ for: 'the newest release of the runtime' }, { for: 'its known faults' }] }, ms: 60000, tail: ['Searched for runtime latest release', 'Read example.com/blog/release', 'Opening example.com/changelog'] }] }],
    async run(s) {
      await s.wait(400);
      await s.js('window.__meccha.engine.send("Which release should we take?")');
      await s.waitFor('document.querySelector(".work-tail.in-words:not([hidden])")?.textContent.includes("Opening example.com")', 5000);
      await must(s, 'document.querySelector(".work.live").textContent.includes("Looking up")', 'It should say that it looks something up');
      await s.wait(300);
      await s.shot('1-closed');
      await s.js('document.querySelector(".work.live button[aria-expanded]").click()');
      await s.js('document.querySelector(".work.live .work-step-main").click()');
      await s.wait(400);
      await must(s, 'document.querySelector(".work.live .work-step-detail")?.textContent.includes("Opening example.com")', 'Opened, it should say the same');
      await s.shot('2-open');
    },
  },
  {
    // The whole way: asked, answered with one key, something put in meanwhile, and a message for later.
    name: 'live-steer',
    state: withChat(fixedDates),
    sessions,
    script: [
      { text: 'I will run the whole import once to see which rows move.' },
      { ask: { kind: 'permission', tool: 'Bash', tool_use_id: 'imp', input: { command: 'node scripts/import.js --all' }, title: 'Run a command', always: "Yes, and don't ask again for this exact command" } },
      { tools: [{ id: 'imp', name: 'Bash', input: { command: 'node scripts/import.js --all', description: 'Run the whole import' }, result: 'done', ms: 2500, tail: ['  row 1200 imported'] }] },
      { tools: [{ id: 'imp2', name: 'Bash', input: { command: 'node scripts/import.js --since 2020', description: 'Run it again' }, ms: 60000, tail: ['  row 1200 imported', '  row 1201 imported', `  ${E}33mwarning${E}0m the date is missing in row 1202`, '  row 1203 imported'] }] },
    ],
    async run(s) {
      const box = async (words) => { await s.js('document.getElementById("input").focus()'); await s.type(words); };
      await s.wait(400);
      await box('Run the whole import once.');
      await s.key('Enter');
      await s.waitFor('!document.querySelector(".ask").classList.contains("hidden")');
      await s.wait(100);
      await must(s, 'document.activeElement.matches("[data-choice=allow]")', 'With an empty message box the question should have the keyboard');
      await s.key('y');
      await s.wait(550);
      await must(s, '!document.querySelector(".ask").matches(".hidden, .answering") && document.getElementById("input").value === "y"', 'A letter counted before the question could be seen');
      await s.key('Backspace');
      await s.wait(300);
      await s.key('a', ['control', 'shift']);
      await s.key('y');
      await s.waitFor('document.querySelector(".ask").classList.contains("hidden")', 3000);
      await must(s, 'document.activeElement.id === "input"', 'After the answer the message box should have the keyboard');
      await box('Leave out the rows from before 2020.');
      await s.key('Enter');
      await s.wait(100);
      await must(s, 'document.querySelector(".queue-goes").textContent === "Goes in at the next step"', 'The message on its way is not shown');
      await s.waitFor('!!document.querySelector(".said")', 5000);
      await box('Then draft the release notes');
      await s.key('Enter', ['alt']);
      await s.wait(100);
      await must(s, 'document.querySelector(".queue-goes").textContent === "After this reply"', 'Alt+Enter should wait for the end');
      await box('Use the copy, not the real database');
      await s.wait(700);
      await s.shot();
    },
  },
  ...each('live-panel', withChat(fixedDates), async (s) => {
    await give(s, { live: BUSY });
    await s.js('window.__meccha.runAction("panel.toggle")');
    await s.wait(500);
    await s.shot();
  }),
  {
    name: 'live-panel-open',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(400);
      await give(s, { live: BUSY });
      await s.js('window.__meccha.runAction("panel.show", "tasks")');
      await s.wait(400);
      await must(s, 'document.activeElement.textContent.includes("In the background")', '/tasks should go to its part of the panel');
      await s.js('document.querySelector("[data-id=bg_1] .act-main").click()');
      await s.js('document.querySelector("[data-id=\\"s-1\\"] .act-main").click()');
      await s.wait(400);
      await s.shot();
    },
  },
  ...each('live-listen', withChat(fixedDates), async (s) => {
    await give(s, { live: { ...BUSY, listening: ['Firefox'] } });
    await s.wait(300);
    const says = '[...document.querySelectorAll(".control-line")].filter((e) => e.offsetParent).map((e) => e.querySelector("strong").textContent).join()';
    await must(s, `${says} === 'Listening to Firefox'`, 'The line should name whose sound is heard');
    await s.shot();
    await give(s, { live: { ...BUSY, listening: [] } });
    await must(s, `${says} === ''`, 'The line should go when nothing is heard');
  }),
  ...each('live-screen', withChat([]), async (s) => {
    await s.js('window.__meccha.engine.send("Enter the corrected bookings in the calendar app.")');
    await s.waitFor('!document.querySelector(".control-line[aria-label^=What]").classList.contains("hidden")', 5000);
    // What the session says of the window it works in.
    const says = (fields) => s.js(`(() => { const m = window.__meccha; const c = m.currentChat(); const t = c.messages.at(-1).blocks.findLast((b) => b.views); t.views = [...t.views, { ...t.views.at(-1), ...${JSON.stringify(fields)} }]; m.emit('view', { chatId: c.id, msg: c.messages.at(-1), toolId: t.id, view: t.views.at(-1) }); })()`);
    const line = (words, else_) => must(s, `document.querySelector('.control-line[aria-label^=What] strong').textContent === ${JSON.stringify(words)}`, else_);
    await says({ app: 'Calendar', window: 'w7', click: true });
    await s.wait(300);
    await line('Working in Calendar', 'The line should name the app');
    await s.shot('line');
    await says({ wait: 'window' });
    await line('Waiting: you are in this window', 'It should say that it waits for the person');
    await s.shot('waiting');
    await says({ wait: 'pause' });
    await line('Waiting until you pause', 'It should say that it waits for a pause');
    await says({ wait: '' });
    await give(s, { asks: [ask({ id: 'm1', about: 'mouse', tool: 'Computer', title: 'Use your mouse', app: 'Calendar', reason: 'To drag the booking to Monday' })] });
    await line('May Meccha use your mouse for a moment?', 'It should ask for the mouse in the line');
    await must(s, 'document.querySelector(".ask").classList.contains("hidden") && !document.querySelector(".control-allow").classList.contains("hidden")', 'The line asks, and nothing else');
    await s.shot('mouse');
    await give(s, { asks: [] });
    await s.js('[...document.querySelectorAll(".control-line .btn")].find((b) => b.textContent === "Watch").click()');
    await s.wait(900);
    await s.shot();
    await s.js('document.querySelector("#panel .view-small").click()');
    await s.wait(500);
    await s.shot('large');
    await s.key('Escape');
    await s.wait(120);
    await must(s, 'document.querySelector(".control-line[aria-label^=What]") && !window.__meccha.currentChat().messages.at(-1).done', 'Esc closes the picture first');
    await s.js('document.activeElement.blur()');
    await s.key('Escape');
    await s.waitFor('document.querySelector(".control-line[aria-label^=What]").classList.contains("hidden") || document.querySelector(".control-line[aria-label^=What] strong").textContent === "Stopping"', 3000);
  }, { answers: seen, script: [
    { text: 'I will put them in one by one.' },
    { lines: [{ type: 'assistant', message: { content: [{ type: 'tool_use', id: 'see', name: 'Computer', input: { action: 'click', target: 'Save' } }] } }, { type: 'view', tool_use_id: 'see', ...view() }] },
    { wait: 60000 },
  ] }),
  {
    // A command of the person runs like a step, and opens when it is done.
    name: 'live-command',
    state: withChat(fixedDates),
    sessions,
    speed: 1,
    commands: { '!node': { pieces: Array.from({ length: 40 }, (_, i) => `${E}32mok${E}0m  row ${1200 + i} imported\n`), markdown: 'done\n', ms: 60 } },
    async run(s) {
      await s.wait(400);
      await s.js('document.getElementById("input").focus()');
      await s.type('!node scripts/import.js');
      await s.key('Enter');
      await s.wait(2000);
      await must(s, 'document.querySelector(".msg.command .work.live .work-tail").textContent.includes("imported")', 'A running command should show its last lines');
      await s.shot('1-running');
      await s.waitFor('window.__meccha.idle()', 6000);
      await s.wait(300);
      await must(s, 'document.querySelector(".msg.command .shell").textContent.includes("done")', 'What came of it should be open');
      await must(s, '(() => { const e = document.querySelector(".transcript-scroll"); return e.scrollHeight - e.scrollTop - e.clientHeight < 6; })()', 'The end of the conversation should stay in sight');
      await s.shot('2-done');
      await s.js('document.querySelector(".msg.command .work-line").click()');
      await must(s, 'document.querySelector(".msg.command .work-body").hidden', 'It should close again');
    },
  },
  {
    // What the prompt of the program does, here: a long paste, what was written before, the mode by key.
    name: 'live-box',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(400);
      await s.js(`(() => { document.getElementById('input').focus(); const d = new DataTransfer(); d.setData('text/plain', ${JSON.stringify(Array.from({ length: 64 }, (_, i) => `2026-03-${String((i % 28) + 1).padStart(2, '0')};room ${100 + i};booked`).join('\n'))}); document.getElementById('input').dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })); })()`);
      await s.type('Which of these are a day early?');
      await s.wait(150);
      await must(s, 'document.querySelector(".file-tile").textContent === "Pasted text, 64 lines" && document.getElementById("input").value === "Which of these are a day early?"', 'A long paste should be a chip');
      const before = await s.js('window.__meccha.state.permissionMode');
      await s.key('Tab', ['shift']);
      await must(s, `window.__meccha.state.permissionMode !== ${JSON.stringify(before)} && document.activeElement.id === "input"`, 'Shift+Tab should take the next mode');
      await s.shot('1-paste');
      await s.js('document.querySelector(".file-open").click()');
      await s.wait(300);
      await must(s, 'document.querySelector(".paste-text").value.split("\\n").length === 64', 'The chip should open');
      await s.shot('2-open');
      await s.key('Escape');
      await s.key('Enter');
      await s.wait(300);
      await must(s, 'window.__meccha.currentChat().messages.some((m) => m.role === "user" && m.text.startsWith("Which of these") && m.text.includes("room 163"))', 'The pasted text should go along whole');
      await s.js('window.__meccha.runAction("composer.earlier")');
      await s.wait(100);
      await s.type('room 163');
      await must(s, 'document.querySelectorAll(".menu .menu-item").length === 1', 'What was written should be found by any of its words');
      await s.js('(() => { const f = document.querySelector(".menu .field"); f.value = ""; f.dispatchEvent(new Event("input")); })()');
      await s.shot('3-earlier');
    },
  },
  {
    // A long draft goes to the person's editor, and comes back with every save there.
    name: 'live-editor',
    state: withChat(fixedDates),
    sessions,
    saved: 'Look at the importer again.\n\nThe harbour in Lisbon sends plain dates, the one in Oslo sends times. Read both, and tell me which rows were a day early.',
    async run(s) {
      await s.wait(300);
      await must(s, 'document.querySelector(\'[data-tip="Write in your editor"]\').classList.contains("hidden")', 'A short draft needs no editor');
      await s.js(`(() => { const i = document.getElementById('input'); i.focus(); document.execCommand('insertText', false, ${JSON.stringify(Array.from({ length: 11 }, (_, i) => `Point ${i + 1}: look at the rows of March ${i + 1}`).join('\n'))}); })()`);
      await s.wait(100);
      await s.shot('1-long');
      await s.js('document.querySelector(\'[data-tip="Write in your editor"]\').click()');
      await s.waitFor('document.getElementById("input").value.startsWith("Look at the importer again.")', 3000);
      await must(s, '!document.querySelector(".composer-line.editing").classList.contains("hidden")', 'It should say where the draft is open');
      await s.shot('2-saved');
      await s.js('[...document.querySelectorAll(".composer-line.editing .btn")].pop().click()');
      await s.wait(100);
      await must(s, 'document.querySelector(".composer-line.editing").classList.contains("hidden") && document.activeElement.id === "input"', 'Done should bring it back');
    },
  },
  {
    // A program that fills a terminal is opened in one, and says so before.
    name: 'live-own-terminal',
    state: withChat([{ role: 'command', id: 'c1', line: '!git rebase -i HEAD~3', markdown: '```text\nerror: Terminal is dumb, but EDITOR unset\n```', done: true, ok: false, at: 1772442000000, endedAt: 1772442000400 }]),
    sessions,
    async run(s) {
      await s.wait(300);
      await must(s, 'document.querySelector(".msg.command .notice").textContent.includes("needs a terminal of its own")', 'The output should lead to a terminal');
      await s.type('!vim notes.md');
      await s.wait(100);
      await must(s, 'document.querySelector(".composer-line .line-text").textContent.startsWith("Needs a terminal of its own")', 'It should say so before Enter');
      await s.shot();
      const before = await s.js('window.__meccha.currentChat().messages.length');
      await s.key('Enter');
      await s.wait(200);
      await must(s, `document.getElementById('input').value === '' && window.__meccha.currentChat().messages.length === ${before}`, 'Enter should open the terminal and leave the chat alone');
    },
  },
  {
    // "Ask me" for the clearer prompt: send it, change it, or send what was typed.
    name: 'live-polish',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(300);
      await give(s, { asks: [ask({ id: 'p1', kind: 'question', title: 'Polished prompt', text: 'Find every booking that the importer stored a day early in March, list them with the harbour they came from, and correct them. Keep the original date in the notes.', questions: [{ header: '', question: 'Send the polished prompt?', other: false, options: [{ label: 'Send polished' }, { label: 'Edit polished', description: 'open it in the message box' }, { label: 'Send as typed' }] }] })] });
      await s.wait(300);
      await must(s, 'document.querySelectorAll(".ask-option").length === 3 && document.querySelector(".ask-body").textContent.includes("Keep the original date")', 'The whole prompt and three answers');
      await s.shot();
    },
  },
  {
    name: 'live-waiting',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      await s.wait(400);
      await s.js(`(() => { const m = window.__meccha; const c = m.state.chats.c4; c.asks = [${JSON.stringify(PUSH)}]; c.unread = true; m.emit('ask', 'c4'); })()`);
      await s.wait(300);
      await must(s, `!!document.querySelector('[data-mark="asks"]')`, 'A chat that asks should say so in the list');
      await s.shot();
    },
  },
];
