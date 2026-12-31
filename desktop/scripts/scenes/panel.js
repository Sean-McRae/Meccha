'use strict';

// The activity panel in every state it can be in.

const { ATLAS, now, base, sessions, withChat, tool, text, user, reply } = require('./fixtures.js');

const hour = 3600e3;
const at = (n) => `${ATLAS}\\${n}`;
const todos = (...rows) => ({ todos: rows.map(([content, status, activeForm]) => ({ content, status, activeForm: activeForm || content })) });
const report = '**The importer reads three date formats.**\n\n- `2026-03-01`, from the booking system\n- `01/03/2026`, from the hotel lists\n- full timestamps, from the app\n\nOnly the first is read as UTC.\n\n[agent_id: s1-sub-1-a1b2c3]';

const work = [
  user('Bookings land on the wrong day in the US. Find out why, fix it, and correct the rows that are already there.'),
  reply([
    text('I will look at how dates get in, then fix the reading and the rows.'),
    tool('TodoWrite', todos(['Find where dates are read', 'completed'], ['Read plain dates as local time', 'completed'], ['Cover it with a test', 'completed'], ['Correct the rows imported in February and March', 'in_progress', 'Correcting the rows imported in February and March'], ['Write down what changed', 'pending'])),
    tool('Agent', { description: 'Which date formats come in', subagent_type: 'Explore', prompt: 'Find every place in src/ that reads a date from a file, and list the formats that occur in data/samples.' }, report, { startedAt: now - 65000, endedAt: now - 20000 }),
    tool('WebSearch', { query: 'javascript date only string parsed as UTC' }, 'Search results for: x\n\n1. Date.parse() and date-only strings\n   https://docs.example.com/web/date-parse\n   Text\n\n2. Why is my date one day early\n   https://answers.example.org/q/4310\n   Text\n\n3. Dates without times\n   https://blog.example.net/dates-without-times\n   Text\n'),
    tool('WebFetch', { url: 'https://docs.example.com/web/date-parse', prompt: 'date only' }, 'URL: https://docs.example.com/web/date-parse\nContent-Type: text/html\nTitle: Date.parse() and date-only strings\n\nText'),
    tool('Bash', { command: 'npm test -- dates', description: 'Run the date tests' }, 'FAIL tests/dates.test.ts\n  × reads a plain date as local time\n    Expected: 2026-03-01\n    Received: 2026-02-28\n\nTests: 1 failed, 11 passed\n\nExit code: 1', { status: 'error' }),
    tool('Edit', { file_path: at('src\\dates.ts'), old_string: 'x', new_string: 'y' }, 'Updated src/dates.ts.\n--- before\n+++ after\n@@ -8,7 +8,11 @@\n import { zone } from \'./zone\';\n \n // Dates from the importer\n+const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n+\n export function parseDate(text: string) {\n+  const plain = PLAIN.exec(text);\n+  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n   return new Date(text);\n }\n '),
    tool('Write', { file_path: at('tests\\dates-zones.test.ts'), content: "import { parseDate } from '../src/dates';\n\ntest('a plain date is the same day everywhere', () => {\n  expect(parseDate('2026-03-01').getDate()).toBe(1);\n});\n" }, 'Created tests/dates-zones.test.ts (180 bytes).'),
    tool('Bash', { command: 'npm test -- dates' }, 'PASS tests/dates.test.ts\nPASS tests/dates-zones.test.ts\n\nTests: 13 passed\n\nExit code: 0', { startedAt: now - 9000, endedAt: now - 4800 }),
    tool('MultiEdit', { file_path: at('src\\import\\bookings\\from-hotel-lists\\read-hotel-list-rows.ts'), edits: [{ old_string: 'const when = new Date(row.date);', new_string: 'const when = parseDate(row.date);' }, { old_string: "import { zone } from '../zone';", new_string: "import { parseDate } from '../../dates';\nimport { zone } from '../zone';" }] }, 'Updated'),
    tool('Bash', { command: 'psql atlas -c "update bookings set day = day + 1 where imported_at < \'2026-03-14\'"', description: 'Correct the rows' }, 'This command needs a yes', { status: 'denied' }),
    text('The reading is fixed. Correcting the rows changes the database, so I need your yes for that.'),
  ]),
];

const openPanel = (s, focus) => s.js(`window.__meccha.emit('panel', { open: true${focus ? `, focus: ${JSON.stringify(focus)}` : ''} })`);
/** Under a plan the rest is one line each: all of it is opened here. */
const unfold = (s) => s.js(`document.querySelectorAll('.act-section:not(.hidden) .act-head[aria-expanded="false"]').forEach((b) => b.click())`);
const quiet = async (s) => { await s.wait(350); };
const row = (i, section = 'Files') => `.act-section[aria-label="${section}"] .act-item:nth-child(${i}) .act-main`;

/** What a screen reader hears: [role, name, expanded] of every button in the panel. */
async function heard(s) {
  const { nodes } = await s.win.webContents.debugger.sendCommand('Accessibility.getFullAXTree');
  const prop = (n, name) => ((n.properties || []).find((p) => p.name === name) || { value: {} }).value.value;
  return nodes.filter((n) => !n.ignored && n.role.value === 'button').map((n) => [n.name.value.replace(/\s+/g, ' ').trim(), prop(n, 'expanded')]);
}
const isTrue = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 160)')}`);
};

/** Many calls, made in the page: too much for a scene's own data. */
const flood = (s, n) => s.js(`(() => {
  const m = window.__meccha, chat = m.currentChat();
  const blocks = chat.messages[1].blocks;
  for (let i = 0; i < ${n}; i += 1) {
    blocks.push({ type: 'tool', id: 'e' + i, name: 'Edit', status: 'ok', startedAt: 1, endedAt: 400, result: '', input: { file_path: 'src/pages/' + ['north', 'south', 'east'][i % 3] + '/page-' + i + '.ts', old_string: 'const a = ' + i, new_string: 'const a = ' + i + ';\\nconst b = 2;' } });
    blocks.push({ type: 'tool', id: 'b' + i, name: 'Bash', status: i % 9 ? 'ok' : 'error', startedAt: 1, endedAt: 1 + i * 90, result: 'row\\n'.repeat(i * 5) + '\\n\\nExit code: ' + (i % 9 ? 0 : 2), input: { command: 'node scripts/check.js --page ' + i } });
  }
  m.emit('message', { chatId: chat.id, msg: chat.messages[1] });
})()`);

module.exports = [
  {
    name: 'panel-heard',
    state: withChat(work),
    sessions,
    async run(s) {
      await openPanel(s);
      await unfold(s);
      await quiet(s);
      const all = await heard(s);
      const is = (start, whole, expanded) => {
        const hit = all.find(([name]) => name.includes(start));
        if (!hit || (whole && hit[0] !== whole) || hit[1] !== expanded) throw new Error(`Heard ${JSON.stringify(hit)} for ${start}`);
      };
      is('Run the date tests', 'Run the date tests Failed', false);
      is('Correct the rows', 'Correct the rows Not allowed', false);
      is('dates.ts', 'Changed dates.ts src 4 added, 0 removed', false);
      is('Done Which date formats come in 45 s The importer reads', '', undefined); // leads to its session
      is('docs.example.com', '', undefined); // opens the browser, nothing here
      await s.click(row(3));
      const [name, expanded] = (await heard(s)).find(([n]) => n.includes('dates.ts src'));
      if (expanded !== true) throw new Error(`${name} does not say that it is open`);
    },
  },
  {
    // A file changes again and again while the keyboard is on its buttons.
    name: 'panel-focus-kept',
    state: withChat(work),
    sessions,
    async run(s) {
      const change = (name, input) => s.js(`(() => { const m = window.__meccha, chat = m.currentChat(); chat.messages[1].blocks.push({ type: 'tool', id: 'n' + Math.random(), name: ${JSON.stringify(name)}, status: 'ok', startedAt: 1, endedAt: 2, result: '', input: ${JSON.stringify(input)} }); m.emit('finished', { chatId: chat.id, msg: chat.messages[1] }); })()`);
      const mine = `[...document.querySelectorAll('.act-item')].find((e) => e.querySelector('.act-title').textContent === 'dates.ts')`;
      await openPanel(s);
      await unfold(s);
      for (const button of ['.act-tools > :first-child', '.act-tools > :last-child']) {
        await s.js(`${mine}.querySelector('.act-main').focus()`);
        await s.js(`(window.kept = ${mine}.querySelector('${button}')).focus()`);
        await change('Edit', { file_path: at('src\\dates.ts'), old_string: 'a', new_string: 'b\nc' });
        await isTrue(s, 'document.activeElement === window.kept', 'A change to the file took the focus from its button');
      }
      await s.shot();
      await s.js(`${mine}.querySelector('.act-tools > :first-child').focus()`);
      await change('ApplyPatch', { patch: `*** Begin Patch\n*** Delete File: ${at('src\\dates.ts')}\n*** End Patch` });
      await isTrue(s, `document.activeElement === ${mine}.querySelector('.act-main')`, 'A deleted file has nothing to open, so its row should have the focus');
    },
  },
  {
    // Over the chat, the panel closes what it covers; beside it, it does not.
    name: 'panel-over-focus',
    state: withChat(work),
    sessions,
    size: '720x520',
    async run(s) {
      const hidden = `document.getElementById('panel').classList.contains('hidden')`;
      const inert = `document.getElementById('chat-view').inert`;
      const inChat = `document.getElementById('chat-view').contains(document.activeElement)`;
      await s.js(`window.__meccha.runAction('composer.focus')`);
      await isTrue(s, inChat, 'The message box did not take the focus');
      await s.key('j', ['control']);
      await isTrue(s, `${inert} && document.getElementById('panel').contains(document.activeElement)`, 'The open panel did not take the focus');
      for (let i = 0; i < 40; i += 1) {
        await s.key('Tab');
        if (await s.js(inChat)) throw new Error('Tab reached the covered chat');
      }
      await s.js(`document.activeElement.blur()`);
      await s.key('Escape');
      await isTrue(s, `${hidden} && !${inert} && ${inChat}`, 'Esc did not close the panel and go back to the message box');
      await s.key('j', ['control']);
      await isTrue(s, `${inert} && document.getElementById('panel').contains(document.activeElement)`, 'Opened again, the panel did not take the focus');
      // Taking the focus while the panel slides in must not pull the window along.
      const { x, y } = await s.js(`document.getElementById('content').getBoundingClientRect().toJSON()`);
      if (x !== 0) throw new Error(`The page moved sideways by ${x}`);
      await s.wait(120); // a click that comes with the opening is not meant for the chat
      for (const type of ['mouseDown', 'mouseUp']) s.win.webContents.sendInputEvent({ type, x: 8, y: Math.round(y) + 90, button: 'left', clickCount: 1 });
      await s.wait(150);
      await isTrue(s, `${hidden} && !${inert}`, 'A click on the chat did not close the panel');
      s.win.setContentSize(Math.round(1320 * s.zoom), 700); // wide enough for both, however large it is drawn
      await s.wait(200);
      await s.js(`window.__meccha.runAction('composer.focus')`);
      await s.key('j', ['control']);
      await isTrue(s, `!${hidden} && !${inert} && ${inChat}`, 'Beside the chat the panel took the focus or closed the chat');
      s.win.setContentSize(720, 520);
      await s.wait(200);
      await isTrue(s, `${inert} && document.getElementById('panel').contains(document.activeElement)`, 'The window became narrow and the focus stayed under the panel');
      await s.shot();
    },
  },
  {
    name: 'panel-keys',
    state: withChat(work),
    sessions,
    async run(s) {
      const hidden = () => s.js(`document.getElementById('panel').classList.contains('hidden')`);
      await s.key('j', ['control']);
      if (await hidden()) throw new Error('Ctrl+J did not open the panel');
      await s.js(`document.querySelector('.act-item .act-main').focus()`);
      await s.key('Return');
      await s.wait(300);
      await s.shot();
      await s.key('j', ['control']);
      if (!(await hidden())) throw new Error('Ctrl+J did not close the panel');
      if (await s.js(`document.getElementById('panel').contains(document.activeElement)`)) throw new Error('The focus stayed in the closed panel');
    },
  },
  {
    name: 'panel',
    state: withChat(work),
    sessions,
    async run(s) {
      await openPanel(s);
      await quiet(s);
      await s.shot('1-all');
      await s.hover(row(2));
      await s.shot('2-hover');
      await s.click(row(3));
      await quiet(s);
      await s.shot('3-diff');
    },
  },
  {
    name: 'panel-details',
    state: withChat(work),
    sessions,
    async run(s) {
      await openPanel(s);
      await s.click(row(3, 'Commands'));
      await s.click(row(1, 'Helpers'));
      await quiet(s);
      await s.shot('1-command');
      await s.js(`document.querySelector('.panel-scroll').scrollTop = 9999`);
      await s.click(row(2, 'Sources'));
      await quiet(s);
      await s.js(`document.querySelector('.panel-scroll').scrollTop = 9999`);
      await s.shot('2-helper-search');
      await s.click(row(1), { button: 'right' });
      await s.shot('3-menu');
    },
  },
  { name: 'panel-empty', state: base(), sessions, async run(s) { await openPanel(s); await quiet(s); await s.shot(); } },
  {
    name: 'panel-focus',
    state: withChat(work),
    sessions,
    async run(s) {
      await openPanel(s, { path: 'src/dates.ts' });
      await s.wait(500);
      await s.shot();
      const open = await s.js(`document.activeElement.textContent`);
      if (!open.includes('dates.ts')) throw new Error(`The focus is on ${open}`);
    },
  },
  {
    name: 'panel-live',
    state: base(),
    sessions,
    speed: 2,
    script: [
      { tools: [{ name: 'TodoWrite', input: todos(['Read the importer', 'in_progress', 'Reading the importer'], ['Make it faster', 'pending'], ['Measure again', 'pending']), result: 'ok', ms: 100 }] },
      { tools: [{ name: 'Write', input: { file_path: at('bench\\import.ts'), content: 'const rows = 1000;\n'.repeat(12) }, result: 'Created bench/import.ts', ms: 300 }] },
      { tools: [{ name: 'Bash', input: { command: 'node bench/import.ts', description: 'Measure the importer' }, result: '1000 rows in 4.1 s\n\nExit code: 0', ms: 5000 }] },
      { tools: [{ name: 'TodoWrite', input: todos(['Read the importer', 'completed'], ['Make it faster', 'in_progress', 'Making it faster'], ['Measure again', 'pending']), result: 'ok', ms: 100 }] },
      { tools: [{ name: 'Edit', input: { file_path: at('src\\import.ts'), old_string: 'for (const row of rows) await save(row);', new_string: 'await saveAll(rows);' }, result: 'Updated src/import.ts', ms: 1800 }] },
      { tools: [{ name: 'Edit', input: { file_path: at('bench\\import.ts'), old_string: 'const rows = 1000;\n', new_string: 'const rows = 5000;\n' }, result: 'Updated bench/import.ts', ms: 100 }] },
      { text: 'Saving in one go makes it nine times faster.' },
    ],
    async run(s) {
      await openPanel(s);
      s.js(`window.__meccha.engine.send('Why is the nightly import so slow?')`);
      await s.waitFor(`document.querySelectorAll('.act-section[aria-label="Commands"] .act-item').length === 1`);
      await s.wait(1200);
      await unfold(s);
      await s.click(row(1));
      await s.js(`window.keptBody = document.querySelector('.act-body')`);
      await s.shot('1-command-runs');
      await s.waitFor(`document.querySelectorAll('.act-section[aria-label="Files"] .act-item').length === 2`);
      await s.wait(200);
      await s.shot('2-edit-runs');
      if (!(await s.js('window.keptBody.isConnected'))) throw new Error('The open diff was drawn again though its file did not change');
      await s.waitFor('window.__meccha.idle()');
      await s.wait(200);
      await s.shot('3-done');
    },
  },
  {
    name: 'panel-many',
    state: withChat(work),
    sessions,
    async run(s) {
      await openPanel(s);
      await flood(s, 300);
      await quiet(s);
      await s.shot('1-top');
      // In a low window the long parts are folded.
      await s.js(`(() => { const head = document.querySelector('.act-section[aria-label="Files"] [aria-expanded]'); if (head.getAttribute('aria-expanded') === 'false') head.click(); })()`);
      await s.js(`document.querySelector('.act-section[aria-label="Files"] .act-more').click()`);
      await s.js(`document.querySelector('.panel-scroll').scrollTop = 4000`);
      await s.wait(100);
      const where = `(() => { const r = [...document.querySelectorAll('.act-item')].find((e) => e.getBoundingClientRect().top > 200); return r.dataset.id + ' ' + Math.round(r.getBoundingClientRect().top); })()`;
      const before = await s.js(where);
      const took = await s.js(`(async () => { const m = window.__meccha, chat = m.currentChat(); const b = performance.now(); chat.messages[1].blocks.push({ type: 'tool', id: 'last', name: 'Edit', status: 'ok', startedAt: 1, endedAt: 2, result: '', input: { file_path: 'src/new-one.ts', old_string: 'a', new_string: 'b' } }); m.emit('finished', { chatId: chat.id, msg: chat.messages[1] }); return performance.now() - b; })()`);
      const after = await s.js(where);
      if (before !== after) throw new Error(`A new file moved the list: ${before} became ${after}`);
      if (took > 60) throw new Error(`One new file took ${Math.round(took)} ms to draw`);
      await s.shot('2-all');
    },
  },
  {
    name: 'panel-keeps-reading-place',
    size: '1320x600',
    state: withChat([...work, ...work.slice(0, 1), reply([text(work[1].blocks.at(-1).text + '\n\n' + 'A plain date has no time and no place, so it must not pass through one. '.repeat(60).replace(/(.{400}\S*) /g, '$1\n\n'))])]),
    sessions,
    async run(s) {
      await s.js(`document.querySelector('.transcript-scroll').scrollTop = 700`);
      await s.wait(100);
      const first = `(() => { const t = document.querySelector('.transcript-scroll'); const top = t.getBoundingClientRect().top; const e = [...t.querySelectorAll('p, li, pre')].find((x) => x.getBoundingClientRect().bottom > top + 1); return Math.round(e.getBoundingClientRect().top - top) + ' ' + e.textContent.slice(0, 40); })()`;
      const before = await s.js(first);
      await openPanel(s);
      await unfold(s);
      await quiet(s);
      const after = await s.js(first);
      if (before !== after) throw new Error(`The reading place moved: ${before} became ${after}`);
      await s.js(`document.querySelector('.panel-scroll').scrollTop = 100`);
      await s.js(`window.__meccha.openChat('c2')`);
      await s.wait(100);
      await s.js(`window.__meccha.openChat('x1')`);
      await s.wait(100);
      const kept = await s.js(`document.querySelector('.panel-scroll').scrollTop`);
      if (Math.abs(kept - 100) > 1) throw new Error(`The panel came back at ${kept}, not at 100`);
    },
  },
  {
    name: 'panel-narrow',
    state: withChat(work),
    sessions,
    size: '900x700',
    async run(s) {
      await openPanel(s, { path: 'src/dates.ts' });
      await quiet(s);
      await s.shot();
      await s.key('Escape');
      if (!(await s.js(`document.getElementById('panel').classList.contains('hidden')`))) throw new Error('Esc did not close the panel');
    },
  },
  { name: 'panel-small', state: withChat(work), sessions, size: '720x520', async run(s) { await openPanel(s); await quiet(s); await s.shot(); } },
  {
    name: 'panel-width',
    state: withChat(work, {}),
    prefs: { panelWidth: 600 },
    sessions,
    async run(s) {
      await openPanel(s);
      await s.click(row(3));
      await quiet(s);
      await s.shot('1-wide');
      await s.js(`document.querySelector('.panel-handle').focus()`);
      for (let i = 0; i < 25; i += 1) await s.key('Right');
      await quiet(s);
      await s.shot('2-smallest');
      const width = await s.js(`document.getElementById('panel').offsetWidth`);
      if (width !== 300) throw new Error(`The panel is ${width} wide`);
    },
  },
];
