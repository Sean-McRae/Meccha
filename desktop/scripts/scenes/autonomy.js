'use strict';

// Full autonomy: the choice in the settings and in the mode menu, the sign at
// the message box, and what a reply lists at its end. Each scene also checks
// what it shows, and fails when that is not so.

const { base, sessions, withChat, user, reply, text } = require('./fixtures.js');

const chat = (fields) => withChat([user('Book the room for Monday and tell the team'), reply([text('The room is booked, and the team knows.')])], { title: 'Book the room for Monday', ...fields });
const EVERY = { autonomyGet: { ok: true, autonomy: 'full' } };
const ACCOUNT = {
  did: [
    { kind: 'sent', what: 'The room is booked for Monday, 10 to 12', to: 'the team', where: 'Mail' },
    { kind: 'bought', what: 'Meeting room B, two hours, 24.00', where: 'rooms.example.com' },
    { kind: 'deleted', what: 'The old booking for Tuesday', where: 'Calendar' },
    { kind: 'shared', what: 'agenda.md', to: 'Robin' },
  ],
  decided: [{ question: 'Room A or B? B, because A has no screen' }],
  left: [{ what: 'Sign in to the travel site', why: 'it needs your password' }],
};
const SMALL = { '900': '900x700', '720': '720x520' };

const must = (what, js) => `(() => { if (!(${js})) throw new Error('not so: ' + ${JSON.stringify(what)}); return 1; })()`;
const press = (words, within = 'dialog[open] button, .menu button') => `(() => { const b = [...document.querySelectorAll(${JSON.stringify(within)})].findLast((b) => b.textContent.includes(${JSON.stringify(words)})); if (!b) throw new Error('no button ' + ${JSON.stringify(words)}); b.click(); return 1; })()`;
const shows = (sel) => `(() => { const e = document.querySelector(${JSON.stringify(sel)}); return !!e && e.offsetParent !== null; })()`;
const mode = (value) => must(`it works in ${value}`, `window.__meccha.state.permissionMode === '${value}'`);
const TOP = '.topbar-autonomy .autonomy-chip';
const BOX = '.composer-tools .autonomy-chip';
const pick = (value) => `document.querySelector('.settings-page .choice input[value="${value}"]').click(); 1`;
const open = `window.__meccha.runAction('settings.open', 'computer'); 1`;

// What is open when it is switched on, with what becomes of it.
const ask = (id, autonomy, fields) => ({ type: 'ask', id, kind: 'permission', tool: 'Bash', title: 'Run a command', warnings: [], always: null, ...(autonomy ? { autonomy } : {}), ...fields });
const MAIL = ask('m1', 'runs', { tool: 'Computer', title: 'Click [3] “Send” · Mail', warnings: ['Sends “The room is booked for Monday” to Anna'], input: { action: 'click', target: 3, program: 'Mail', '@desk': { names: { 3: 'Send' }, acts: ['sends or publishes something'], alone: true, sends: [{ to: 'Anna', what: 'The room is booked for Monday, 10 to 12.', place: 'Mail' }] } } });
const PUSH = ask('p1', 'left', { input: { command: 'git push origin main' }, reason: 'ask rule `Bash(git push:*)`' });
const COLOR = ask('q1', 'decided', { kind: 'question', tool: '', title: '', questions: [{ header: 'Color', question: 'Which color should the sign have?', options: [{ label: 'Blue', description: '' }, { label: 'Green', description: '' }], multi: false }] });
const MORE = [ask('b1', 'runs', { input: { command: 'npm install' } }), ask('b2', 'runs', { input: { command: 'npm run build' } })];
const STAYS = ask('w1', 'waits', { input: { command: 'npm run wait' } });
const OLD = ask('o1', '', { input: { command: 'npm run old' } });
const lines = `[...document.querySelectorAll('#autonomy-open li')].map((li) => li.textContent)`;
const asksOpen = `window.__meccha.state.chats.x1.asks.map((a) => a.id).join(' ')`;
const switchOn = async ({ js, wait }) => {
  // In a low window an open ask has the place of the button; then it is found by its name.
  await js(`window.__meccha.runAction('mode.pick'); 1`);
  await wait(200);
  await js(must('the menu is at the message box', `document.querySelector('.menu').getBoundingClientRect().left >= document.querySelector('#composer').getBoundingClientRect().left`));
  await js(press('Full autonomy in this chat'));
  await wait(250);
};

const page = (name, extra = {}) => ({
  name: `autonomy-page${name}`, state: chat(), sessions, ...extra,
  async run({ js, wait, shot, key }) {
    await js(open);
    await wait(500);
    await js(must('asking is chosen', `document.querySelector('.settings-page .choice input:checked').value === 'ask'`));
    await js(must('the mouse question is there', shows('[data-setting="shared-mouse"]')));
    await shot('1-ask');
    await js(pick('full'));
    await wait(250);
    await js(must('Cancel has the focus', `document.activeElement.textContent === 'Cancel'`));
    await shot('2-sure');
    await key('Escape');
    await wait(150);
    await js(must('Esc leaves it as it was', `document.querySelector('.settings-page .choice input:checked').value === 'ask'`));
    await js(pick('full'));
    await wait(200);
    await js(press('Turn on full autonomy'));
    await wait(400);
    await js(must('the mouse question is gone', `!document.querySelector('[data-setting="shared-mouse"]')`));
    await shot('3-full');
    await js(pick('ask'));
    await wait(300);
    await js(must('the mouse question is back', shows('[data-setting="shared-mouse"]')));
    await js(pick('full'));
    await wait(300);
    await js(must('it is explained only once', `document.querySelectorAll('dialog[open]').length === 1`));
    await key('Escape');
    await wait(300);
    await js(must('the sign is at the message box', shows(TOP)));
  },
});

module.exports = [
  page(''),
  ...Object.entries(SMALL).map(([name, size]) => page(`-${name}`, { size })),
  ...[['', {}], ...Object.entries(SMALL).map(([name, size]) => [`-${name}`, { size }])].map(([name, extra]) => ({
    name: `autonomy-menu${name}`, state: chat(), sessions, ...extra,
    async run({ js, wait, shot, click, key }) {
      await click('.mode-chip');
      await wait(200);
      await js(`document.querySelector('.menu').scrollTop = 1e4; 1`);
      await shot('1-menu');
      await js(press('Full autonomy in this chat'));
      await wait(200);
      await shot('2-sure');
      await js(press('Turn on full autonomy'));
      await wait(300);
      await js(must('the sign says so, here and at the top', `${shows(BOX)} && ${shows(TOP)}`));
      await js(mode('bypassPermissions'));
      await js(must('it is this chat only', `document.querySelector('.autonomy-chip').ariaLabel.includes('this chat')`));
      await shot('3-on');
      await js(`document.querySelector('.autonomy-chip').focus(); 1`);
      await click(BOX);
      await wait(200);
      await js(must('one click turned it off', `!(${shows(BOX)}) && !(${shows(TOP)})`));
      await js(mode('acceptEdits'));
      await js(must('the message box has the focus', `document.activeElement.id === 'input'`));
      await shot('4-off');
      await key('Escape');
    },
  })),
  {
    // Choosing a mode that asks is choosing to be asked; one that only plans holds it back.
    name: 'autonomy-mode', state: chat(), sessions, prefs: { autonomyExplained: true },
    async run({ js, wait, click, shot }) {
      const choose = async (words) => {
        await click('.mode-chip');
        await wait(150);
        await js(press(words));
        await wait(250);
      };
      await choose('Full autonomy in this chat');
      await choose('Plan only');
      await js(mode('plan'));
      await js(must('it stays on for later', shows(TOP)));
      await shot('1-rests');
      await choose('Ask first');
      await js(mode('default'));
      await js(must('it is off', `!(${shows(TOP)})`));
      await shot('2-asks');
    },
  },
  {
    name: 'autonomy-every', state: chat(), sessions, answers: EVERY, prefs: { autonomyExplained: true },
    async run({ js, wait, shot, click, hover }) {
      await js(must('it is on from the start', shows(TOP)));
      await hover(TOP);
      await wait(700);
      await shot('1-tip');
      await click('.mode-chip');
      await wait(200);
      await js(`document.querySelector('.menu').scrollTop = 1e4; 1`);
      await shot('2-menu');
      await js(press('Ask before important steps'));
      await wait(600);
      await js(must('it is off everywhere', `!(${shows(TOP)})`));
      await shot('3-off');
    },
  },
  ...[['', {}], ...Object.entries(SMALL).map(([name, size]) => [`-${name}`, { size }])].map(([name, extra]) => ({
    // It was explained before; what is open is said all the same.
    name: `autonomy-open${name}`, state: chat(), sessions, prefs: { autonomyExplained: true }, live: { x1: [MAIL, PUSH, COLOR, STAYS, OLD] }, ...extra,
    async run(t) {
      const { js, wait, shot } = t;
      await wait(300);
      await js(`window.__meccha.runAction('mode.pick'); 1`);
      await wait(200);
      await shot('0-menu');
      await js(`window.__meccha.closeMenu(); 1`);
      await switchOn(t);
      await js(must('each line, with what goes ahead first', `${lines}.join('|') === 'The open question goes ahead too: Send this to Anna in Mail.|The open question is not done, one of your rules or a safety check holds it: Run a command: git push origin main.|Meccha answers its open question itself: Which color should the sign have?'`));
      await js(must('it is not explained again', `!document.querySelector('dialog[open]').textContent.includes('your own mouse')`));
      await shot('1-three');
      await js(press('Turn on full autonomy'));
      await wait(300);
      await js(must('only those stay that were not named', `${asksOpen} === 'w1 o1'`));
      await js(must('it is on', shows(TOP)));
      await shot('2-on');
    },
  })),
  {
    name: 'autonomy-open-many', state: chat(), sessions, live: { x1: [PUSH, COLOR, MAIL, ...MORE] },
    async run(t) {
      const { js, wait, shot, key } = t;
      await wait(300);
      await switchOn(t);
      await js(must('three, and how many more', `${lines}.length === 4 && ${lines}[0].includes('Anna') && ${lines}[3] === 'And 2 more.'`));
      await shot('1-first-time');
      await key('Escape');
      await wait(200);
      await js(must('nothing is settled', `${asksOpen} === 'p1 q1 m1 b1 b2' && !(${shows(TOP)})`));
    },
  },
  {
    // An ask opens and closes while the question is up.
    name: 'autonomy-open-changes', state: chat(), sessions, prefs: { autonomyExplained: true }, live: { x1: [COLOR] }, script: [{ ask: { ...MAIL, id: undefined } }, { text: 'Sent.' }],
    async run(t) {
      const { js, wait, shot, key } = t;
      await wait(300);
      await switchOn(t);
      await js(must('one line', `${lines}.length === 1`));
      await js(`window.__meccha.engine.send('Tell Anna', { chatId: 'x1' }); 1`);
      await t.waitFor(`${lines}.length === 2`);
      await js(must('the new one comes first', `${lines}[0].includes('Anna')`));
      await js(press('Turn on full autonomy'));
      await wait(100);
      await js(must('a yes before it could be read is none', `!!document.querySelector('dialog[open]') && !(${shows(TOP)})`));
      await shot();
      await wait(800);
      await js(press('Turn on full autonomy'));
      await wait(900);
      await js(must('it goes on without the person', `${asksOpen} === '' && ${shows(TOP)} && document.querySelector('.transcript, #transcript').textContent.includes('Sent.')`));
      await key('Escape');
    },
  },
  {
    // Another mode changes what becomes of it: the ask comes again, and the card keeps what is typed into it.
    name: 'autonomy-open-again', state: chat(), sessions, prefs: { autonomyExplained: true }, live: { x1: [{ ...PUSH, autonomy: 'waits' }] }, script: [{ lines: [{ ...PUSH, autonomy: 'runs' }] }, { wait: 60000 }],
    async run(t) {
      const { js, wait, shot, click, type } = t;
      await wait(300);
      await js(`document.querySelector('.ask [data-choice="deny"]').click(); 1`);
      await wait(150);
      await click('.ask-note');
      await type('Ask Robin first');
      await js(`window.__meccha.engine.send('Go on', { chatId: 'x1' }); 1`);
      await t.waitFor(`window.__meccha.state.chats.x1.asks[0].autonomy === 'runs'`);
      await wait(200);
      await js(must('what was typed is there, and has the keyboard', `document.activeElement.matches('.ask-note') && document.activeElement.value === 'Ask Robin first'`));
      await shot();
      await switchOn(t);
      await js(must('it goes ahead now', `${lines}.join() === 'The open question goes ahead too: Run a command: git push origin main.'`));
    },
  },
  {
    // An older program says nothing of its asks: nothing is settled there, and nothing is claimed.
    name: 'autonomy-open-older', state: chat(), sessions, prefs: { autonomyExplained: true }, live: { x1: [OLD] },
    async run(t) {
      const { js, wait, shot } = t;
      await wait(300);
      await switchOn(t);
      await js(must('it is on, and the ask is still open', `!document.querySelector('dialog[open]') && ${shows(TOP)} && ${asksOpen} === 'o1'`));
      await shot();
    },
  },
  {
    // A mode chosen in the session itself ends it, and it does not come back.
    name: 'autonomy-ended', state: chat(), sessions, prefs: { autonomyExplained: true }, live: { x1: [] }, script: [{ state: { mode: 'default', autonomy: 'ask' } }, { text: 'Asking again.' }],
    async run(t) {
      const { js, wait } = t;
      await wait(200);
      await switchOn(t);
      await js(must('it is on', shows(TOP)));
      await wait(1700);
      await js(`window.__meccha.engine.send('Ask me again', { chatId: 'x1' }); 1`);
      await wait(900);
      await js(must('it is off, and is not kept for the next start', `!(${shows(TOP)}) && window.__meccha.state.chats.x1.settings.autonomy === null`));
      await js(mode('default'));
      await t.shot();
    },
  },
  {
    // A new chat takes it along; the one after that does not.
    name: 'autonomy-new-chat', state: base(), sessions, prefs: { autonomyExplained: true }, script: [{ text: 'Done.' }],
    async run({ js, wait, shot, click, type }) {
      await click('.mode-chip');
      await wait(150);
      await js(press('Full autonomy in this chat'));
      await wait(150);
      await js(must('on for the new chat', shows(TOP)));
      await shot('1-home');
      await js(`document.getElementById('input').focus(); 1`);
      await type('Tidy the calendar');
      await click('.send');
      await wait(900);
      await js(must('on in the chat', shows(TOP)));
      await js(`window.__meccha.runAction('chat.new'); 1`);
      await wait(300);
      await js(must('not in the next one', `!(${shows(TOP)})`));
    },
  },
  {
    // The session says no: the sign goes by what it says.
    name: 'autonomy-refused', state: chat(), sessions, prefs: { autonomyExplained: true }, refuses: true, live: { x1: [{ type: 'state', autonomy: 'ask' }] },
    async run({ js, wait, shot, click }) {
      await wait(200);
      await click('.mode-chip');
      await wait(150);
      await js(press('Full autonomy in this chat'));
      await wait(1900);
      await js(must('it is not on', `!(${shows(TOP)})`));
      await shot();
    },
  },
  ...[['', {}], ['-720', { size: '720x520' }]].map(([name, extra]) => ({
    name: `autonomy-account${name}`, state: chat(), sessions, answers: EVERY, script: [{ text: 'The room is booked, and the team knows.' }, { account: ACCOUNT }], ...extra,
    async run({ js, wait, shot, click, type }) {
      await js(`document.getElementById('input').focus(); 1`);
      await type('Book the room for Monday');
      await click('.send');
      await wait(1500);
      await js(must('nothing asks', `!(${shows('.ask')}) && !(${shows('.control-line.asks')})`));
      await js(must('all six are listed', `document.querySelectorAll('.account li').length === 6`));
      await shot();
    },
  })),
  {
    name: 'autonomy-rests', state: chat(), sessions, answers: EVERY, fields: {}, prefs: { autonomyExplained: true },
    async run({ js, wait, shot, click }) {
      await click('.mode-chip');
      await wait(150);
      await js(press('Plan only'));
      await wait(200);
      await js(open);
      await wait(500);
      await js(must('it says that it rests', `document.querySelector('.settings-page').textContent.includes('It rests while')`));
      await shot();
    },
  },
  {
    name: 'autonomy-find', state: chat(), sessions,
    async run({ js, wait, shot, type }) {
      await js(`window.__meccha.runAction('settings.open'); 1`);
      await wait(400);
      await js(`document.querySelector('.settings input[type="search"], dialog[open] input[type="search"]').focus(); 1`);
      await type('without asking');
      await wait(250);
      await js(must('the search finds it', `[...document.querySelectorAll('dialog[open] *')].some((e) => !e.children.length && e.textContent === 'Full autonomy')`));
      await shot();
    },
  },
];
