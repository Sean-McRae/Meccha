'use strict';

// The forms: a mission, what needs the person, helpers and team, changes, the
// conversation's memory, going back, starting a mission. The commands answer
// as the program does: Markdown, and the facts behind it with their buttons.

const fs = require('node:fs');
const path = require('node:path');
const { base, fixedDates, now, sessions, withChat } = require('./fixtures.js');

const SIZES = ['1320x860', '900x700', '720x520'];
const must = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 160)')}`);
};
const each = (name, run, extra = {}) => SIZES.map((size) => ({ name: `${name}-${size.split('x')[0]}`, state: withChat(fixedDates), sessions, size, ...extra, async run(s) { await s.wait(500); await run(s, size); } }));
const open = async (s, id, tab = '') => {
  await s.js(`window.__meccha.runAction(${JSON.stringify(id)}${tab ? `, ${JSON.stringify(tab)}` : ''})`);
  await s.wait(700);
};
const at = (minutes) => new Date(now - minutes * 60e3).toISOString();
const act = (label, line) => ({ label, line });

const MISSION = { goal: 'Every booking shows on the right day, in every time zone', phase: 'verify', criteria: [{ text: 'Plain dates are read as local time', state: 'met' }, { text: 'Tests pass in three time zones', state: 'in progress' }, { text: 'Old rows are corrected and listed', state: 'open' }], next: 'Run the tests with TZ set to Asia/Tokyo', blockers: ['Needs your yes to change 581 old rows'], sends: [{ place: 'Mail', recipient: 'Anna' }, { place: 'blog.example', recipient: '' }] };
const LIVE = { x1: [
  { type: 'state', mode: 'acceptEdits', context: { used: 124000, window: 200000 }, mission: MISSION, tasks: [], todos: [], agents: [
    { id: 's-1', parent_id: null, type: 'Explore', description: 'Find every place that reads a date', model: 'sonata-mini', doing: 'Reading src/api/session.ts', tokens: 18400, running: true, started_at: at(2) },
    { id: 's-2', parent_id: null, type: 'general-purpose', description: 'Check the imports from February', model: 'sonata-large', doing: '', tokens: 42100, summary: '311 of 1,204 rows are a day early.', running: false, ok: true, duration_ms: 184000 },
  ] },
] };

const COMMANDS = {
  '/mission held': { data: { kind: 'held', held: [
    { id: 'H1', tool: 'Bash', target: 'node scripts/correct.js --write', reason: 'Changes 581 rows of the database', at: at(24), sources: [], actions: [act('Approve and run it now', '/mission approve H1'), act('Approve calls like it for this mission', '/mission always H1'), act('Deny', '/mission deny H1')] },
    { id: 'H2', tool: 'Bash', target: 'git push origin fix/import-dates', reason: 'Publishes the branch', at: at(6), sources: [], actions: [act('Approve and run it now', '/mission approve H2'), act('Deny', '/mission deny H2')] },
  ] } },
  '/mission approve H1': { markdown: '✓ Allowed · ran node scripts/correct.js --write' },
  '/mission sending off': { markdown: '✓ Everything this mission sends waits for you again' },
  '/mission decisions': { data: { kind: 'decisions', decisions: [
    { id: 'D1', question: 'Which day counts for a row without a time zone?', decision: 'The day in the place of the hotel', why: 'It is what the guest booked', actions: [act('Overrule: The day in UTC', '/mission overrule D1 The day in UTC'), act('Overrule: Leave such rows out', '/mission overrule D1 Leave such rows out')] },
  ] } },
  '/mission config': { markdown: '- **Commands in this project:** wait for you while you are away\n- **Questions:** wait 20 minutes for you, then two advisers decide\n- **Time:** none set\n- **Hidden checks:** 1' },
  '/mission status': { markdown: '## Mission', data: { kind: 'mission', goal: MISSION.goal, status: 'active', phase: 'working', criteria: [{ text: 'Plain dates are read as local time', status: 'met', evidence: '13 of 13 date tests pass in New York and London' }, { text: 'Tests pass in three time zones', status: 'open', evidence: '' }], questions: [], decisions: [], held: [], actions: [act('Pause', '/mission pause')] } },
  '/inbox history': { markdown: '- **t12** · dates-scout asked which day counts\n- **t9** · You: leave the logo as it is' },
  '/inbox who': { markdown: '## On Talk', data: { kind: 'talk', people: [{ name: 'dates-scout', state: 'working', description: 'Finds where dates are read', scope: 'src', ask: '/inbox post @dates-scout ' }, { name: 'reviewer', state: 'waiting', description: 'Looks for mistakes in what was changed', scope: '', ask: '/inbox post @reviewer ' }] } },
  '/inbox post @reviewer Look at the export too': { markdown: '✓ Sent to @reviewer' },
  '/inbox': { markdown: '## Inbox', data: { kind: 'inbox', items: [
    { id: 'q:m1:Q3', kind: 'question', action: 'Answer: which date format does the March file use?', detail: 'Which of the two date formats does the March file use?', about: 'dates-scout works on something else until then', since: at(11), actions: [act('Day first', '/inbox settle q:m1:Q3 Day first'), act('Month first', '/inbox settle q:m1:Q3 Month first')], answer: '/inbox settle q:m1:Q3 ' },
  ], missions: [] } },
  '/catchup': { markdown: '- **Done:** plain dates are read as local time, with 13 tests\n- **Decided:** a row without a time zone counts in the place of the hotel\n- **Found:** 581 old rows are a day early', data: { kind: 'catchup', changed: [{ label: 'Done', text: 'Plain dates are read as local time, with 13 tests' }, { label: 'Decided', text: 'A row without a time zone counts in the place of the hotel' }, { label: 'Found', text: '581 old rows are a day early' }], timeline: [] } },
  '/digest': { markdown: 'No other mission has run since you last looked.' },
  '/subagents': { data: { kind: 'subagents', subagents: [] } },
  '/org status': { markdown: 'This mission has no team. A big one can have a lead, specialists and a board.' },
  '/diff mission': { data: { kind: 'diff', files: [{ path: 'src/dates.ts', state: 'modified', added: 5, removed: 1, actions: [act('Show', '/diff src/dates.ts')] }] } },
  '/diff': { data: { kind: 'diff', added: 47, removed: 6, files: [
    { path: 'src/dates.ts', state: 'modified', added: 5, removed: 1, actions: [act('Show', '/diff src/dates.ts')] },
    { path: 'src/import.ts', state: 'modified', added: 9, removed: 5, actions: [act('Show', '/diff src/import.ts')] },
    { path: 'tests/dates-zones.test.ts', state: 'added', added: 33, removed: 0, actions: [act('Show', '/diff tests/dates-zones.test.ts')] },
  ] } },
  '/context': { markdown: '| | Tokens | Share |\n|---|---:|---:|\n| The chat | 81,000 | 41 % |\n| Files it read | 32,000 | 16 % |\n| Tools and rules | 11,000 | 5 % |' },
  '/rewind p1a2b code': { markdown: '✓ Rewound to before “The import puts bookings…” · 2 files' },
  '/rewind': { ms: 200, markdown: '## Rewind', data: { kind: 'rewind', points: [{ id: 'p1a2b', prompt: fixedDates[0].text, time: at(70), changes: 2, files: [{ path: 'src/dates.ts', name: 'src/dates.ts' }, { path: 'tests/dates-zones.test.ts', name: 'tests/dates-zones.test.ts' }], actions: [act('Conversation and files', '/rewind p1a2b all'), act('Files only', '/rewind p1a2b code'), act('Show what changed', '/rewind p1a2b diff'), act('Conversation only', '/rewind p1a2b conversation')] }] } },
};
const rows = (s) => s.waitFor('!!document.querySelector("dialog.place .entry, dialog.place .place-read .md")', 4000);

// What the program itself says where little or nothing has happened yet, as it was recorded.
const REAL = {};
for (const name of ['commands', 'mission']) {
  const lines = fs.readFileSync(path.join(__dirname, '..', 'fixtures', 'live', `${name}.jsonl`), 'utf8').trim().split('\n').map((l) => JSON.parse(l));
  const ids = new Map(lines.filter((l) => l.in && l.in.type === 'command').map((l) => [l.in.id, l.in.line]));
  for (const { out } of lines) {
    if (!out || out.type !== 'output' || !ids.has(out.id)) continue;
    const said = (REAL[ids.get(out.id)] ||= { markdown: '' });
    said.markdown += out.markdown || '';
    if (out.data) said.data = out.data;
  }
}
REAL['/mission status'] = REAL['/mission'];
REAL['/org status'] = REAL['/org journal'] = REAL['/org'];
REAL['/digest all'] = REAL['/digest'];
const said = (...lines) => Object.fromEntries(lines.map((l) => [l, REAL[l]]));
const LITTLE = { x1: [{ type: 'state', mode: 'default', context: { used: 2341, window: 32768 }, mission: { goal: 'Send the weekly report', phase: 'active', criteria: [{ id: 'C1', text: 'Anna has it', status: 'in_progress' }], next: [], blockers: [], sends: [] }, tasks: [], todos: [], agents: [] }] };
const tabs = (page) => async (s) => {
  await open(s, page);
  for (const id of await s.js('[...document.querySelectorAll(".place-tab")].map((b) => b.dataset.tab)')) {
    await s.js(`(() => { const b = document.querySelector('[data-tab="${id}"]'); b.focus(); b.click(); })()`);
    await s.wait(450);
    await s.shot(id);
  }
};

module.exports = [
  ...each('form-first-mission', tabs('mission.show'), { live: LITTLE, commands: { ...said('/mission decisions', '/mission held', '/mission config'), '/mission status': { markdown: '## Send the weekly report', data: { kind: 'mission', goal: 'Send the weekly report', status: 'active', phase: 'working', criteria: [{ text: 'Anna has it', status: 'in_progress', evidence: '' }], questions: [], decisions: [], held: [], actions: [] } } } }),
  ...each('form-first-needs', tabs('needs.show'), { commands: said('/inbox', '/inbox history', '/catchup', '/digest all') }),
  ...each('form-first-team', tabs('team.show'), { commands: said('/subagents', '/inbox who', '/org status', '/org journal') }),
  ...each('form-first-changes', tabs('changes.show'), { commands: { ...said('/diff', '/checkpoints'), '/diff mission': { markdown: 'No mission' } } }),
  ...each('form-first-context', tabs('context.show'), { live: LITTLE, commands: said('/context', '/cost', '/status') }),
  ...each('form-mission', async (s) => {
    await open(s, 'mission.show');
    await rows(s);
    await must(s, 'document.activeElement.matches(".place-tab[aria-selected=true]")', 'The tab should have the keyboard');
    await s.shot('now');
    await s.js('document.querySelector("dialog.place [data-focus-key=sends]").click()');
    await s.waitFor('!document.querySelector("dialog.place [data-focus-key=sends]")', 4000);
    await must(s, 'document.activeElement.matches(".place-tab[aria-selected=true]")', 'What was taken back should leave the keyboard in the form');
    await s.key('Right');
    await rows(s);
    await s.wait(200);
    await s.shot('decided');
    await s.key('Right');
    await rows(s);
    await s.wait(200);
    await s.shot('held');
    await s.js('document.querySelector("dialog.place .entry .btn").click()');
    await s.wait(300);
    await must(s, '!!document.querySelector("dialog.place")', 'Approving should not close the form');
  }, { live: LIVE, commands: COMMANDS }),
  ...each('form-needs', async (s) => {
    await open(s, 'needs.show');
    await rows(s);
    await s.shot('waiting');
    await s.js('document.querySelector("[data-tab=away]").click()');
    await rows(s);
    await s.wait(300);
    await s.shot('away');
  }, { live: LIVE, commands: COMMANDS }),
  ...each('form-team', async (s) => {
    await open(s, 'team.show');
    await s.shot();
    await s.js('[...document.querySelectorAll(".place-foot .btn")].find((b) => b.textContent === "Write to one").click()');
    await rows(s);
    await s.js('document.querySelectorAll(".entry-do .btn")[1].click()');
    await must(s, 'document.activeElement.matches(".entry-type .field")', 'What is written should go to the one it stands beside');
    await s.type('Look at the export too');
    await s.shot('write');
    await s.js('document.querySelector(".entry-type .btn").click()');
    await s.waitFor('document.querySelectorAll(".entry-note")[1].textContent.includes("Sent to @reviewer") && !document.querySelector(".entry-type")', 4000);
  }, { live: LIVE, commands: COMMANDS }),
  ...each('form-changes', async (s) => { await open(s, 'changes.show'); await rows(s); await s.shot(); }, { live: LIVE, commands: COMMANDS }),
  ...each('form-context', async (s) => { await open(s, 'context.show'); await rows(s); await s.shot(); }, { live: LIVE, commands: COMMANDS }),
  ...each('form-start', async (s) => {
    await open(s, 'mission.show');
    await must(s, 'document.activeElement.id === "mission-goal"', 'The goal should have the keyboard');
    await s.type('Every booking shows on the right day');
    await s.shot();
  }),
  ...each('form-rewind', async (s) => {
    await open(s, 'rewind.show');
    await s.js('document.querySelector(".point-row > .btn").click()');
    await s.js('document.querySelector(".point").click()');
    await s.wait(200);
    await must(s, '!document.querySelector(".point-scope").hidden && document.querySelectorAll(".point-scope button").length === 3', 'It should be chosen here what goes back');
    await s.shot('look');
    await s.js('document.querySelectorAll(".point-scope button")[2].click()');
    await s.js('[...document.querySelectorAll("dialog.rewind .dialog-foot .btn")].pop().click()');
    await s.wait(1500);
    await must(s, '(document.querySelector(".toast") || {}).textContent?.includes("2 files")', `It should say what went back: ${await s.js('document.querySelector("#toasts, .toasts")?.textContent + document.querySelector("dialog[open]")?.textContent')}`);
  }, { commands: COMMANDS }),
  {
    name: 'form-reply',
    state: withChat([...fixedDates, { role: 'command', id: 'k1', line: '/mission held', markdown: '## Held for you', data: COMMANDS['/mission held'].data, done: true, ok: true, at: now, endedAt: now }]),
    sessions,
    async run(s) { await s.wait(600); await must(s, 'document.querySelectorAll(".msg.command .entry").length === 2', 'Rows with buttons should stand as rows'); await s.shot(); },
  },
  ...['full', 'reduced'].map((motion) => ({
    // The top and the tabs stay; the height goes with what a tab holds, once and quickly, and at once with reduced motion.
    name: `form-height-${motion}`,
    state: withChat(fixedDates),
    prefs: { motion },
    sessions,
    live: LIVE,
    commands: COMMANDS,
    async run(s) {
      await s.wait(500);
      await open(s, 'mission.show');
      await s.wait(500);
      const went = await s.js(`(async () => {
        const el = document.querySelector('dialog.place');
        const out = [];
        for (const id of ['held', 'now', 'decisions', 'settings']) {
          document.querySelector('[data-tab="' + id + '"]').click();
          const seen = [];
          const end = performance.now() + 700;
          while (performance.now() < end) { await new Promise(requestAnimationFrame); const r = el.getBoundingClientRect(); seen.push([Math.round(r.height), Math.round(r.top), Math.round(el.querySelector('.place-tabs').getBoundingClientRect().top)].join()); }
          out.push({ id, steps: [...new Set(seen)], room: el.querySelector('.place-scroll').clientHeight - [...el.querySelectorAll('.place-scroll > *')].reduce((h, e) => h + e.offsetHeight, 0) });
        }
        return out;
      })()`);
      for (const { id, steps, room } of went) {
        const at = steps.map((x) => x.split(',').map(Number));
        if (new Set(at.map(([, top, tabs]) => `${top} ${tabs}`)).size !== 1) throw new Error(`${id}: the top or the tabs moved: ${steps}`);
        const turns = at.slice(2).filter(([h], i) => Math.sign(h - at[i + 1][0]) !== Math.sign(at[1][0] - at[0][0])).length;
        if (turns) throw new Error(`${id}: the height went to and fro: ${steps}`);
        if (motion === 'reduced' && steps.length > 2) throw new Error(`${id}: it moved: ${steps}`);
        if (room > 90) throw new Error(`${id}: ${room} px of room kept under it`);
      }
      if (motion === 'full' && !went.some(({ steps }) => steps.length > 3)) throw new Error(`Nothing moved: ${JSON.stringify(went)}`);
      await s.shot();
    },
  })),
];
