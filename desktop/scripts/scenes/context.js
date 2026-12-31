'use strict';

// How full the model's window is: the ring at the message box and its card.

const { sessions, withChat, user, reply, text } = require('./fixtures.js');

const state = (fields) => withChat([user('What does this repository do?'), reply([text('It imports travel bookings and shows them in a calendar.')])], { title: 'What does this repository do?', ...fields });
const W = 200000;
const part = (name, tokens, count) => ({ name, tokens, ...(count ? { count } : {}) });
const LITTLE = { used: 4100, window: W, compacts_at: 160000, answer: 16000, compacted: { times: 0, last: null }, parts: [part('messages', 300, 2), part('tools', 1900, 14), part('skills', 500, 9), part('own', 1400)] };
const MIDDLE = { used: 120400, window: W, compacts_at: 160000, answer: 16000, compacted: { times: 1, last: '2026-03-04T09:12:00Z' }, parts: [part('messages', 31200, 46), part('tool_results', 58400, 71), part('pictures', 9100, 6), part('memory', 2600, 12), part('tools', 6900, 14), part('servers', 7400, 31), part('skills', 1900, 9), part('own', 2900)] };
const NEARLY = { used: 190000, window: W, compacts_at: 186000, answer: 6000, compacted: { times: 4, last: '2026-03-04T09:41:00Z' }, parts: [part('messages', 62000, 120), part('tool_results', 94000, 203), part('pictures', 12000, 9), part('memory', 2600, 12), part('tools', 6900, 14), part('servers', 7400, 31), part('skills', 1900, 9), part('own', 3200)] };
const GROWN = { ...MIDDLE, used: 30000, compacted: { times: 0, last: null }, parts: [part('messages', 4100, 8), part('tool_results', 9300, 11), part('memory', 2600, 12), part('tools', 6900, 14), part('skills', 1900, 9), part('own', 2900)] };
const OLD = { used: 124000, window: W };

const must = (what, js) => `(() => { if (!(${js})) throw new Error('not so: ' + ${JSON.stringify(what)}); return 1; })()`;
const isOpen = `document.querySelector('.context-card').matches(':popover-open')`;
const says = (context) => [{ type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', context }];

const card = (name, context, extra = {}) => ({
  name: `context-${name}`, state: state(), sessions, context, live: { x1: says(context) }, ...extra,
  async run({ js, wait, shot, hover }) {
    await wait(200);
    await hover('.context-ring');
    await wait(500);
    await js(must('the card is open', isOpen));
    await shot();
  },
});

module.exports = [
  card('2', LITTLE),
  card('60', MIDDLE),
  card('95', NEARLY),
  card('60-900', MIDDLE, { size: '900x700' }),
  card('60-720', MIDDLE, { size: '720x520' }),
  card('older-program', OLD),
  {
    name: 'context-ways', state: state({ context: OLD }), sessions, script: [{ wait: 400 }, { state: { context: GROWN } }, { wait: 60000 }],
    async run({ js, wait, shot, click, hover, key, type }) {
      await js(must('what it was is still there', `document.querySelector('.context-ring').textContent === '62%'`));
      // By the keyboard: the focus opens it, Tab goes to its buttons, Esc closes only it.
      await js(`document.getElementById('input').focus(); 1`);
      await type('Go on');
      await key('Return');
      await wait(900);
      await js(must('it moves while a reply runs', `document.querySelector('.context-ring').textContent === '15%'`));
      for (let i = 0; i < 12 && !(await js(`document.activeElement.classList.contains('context-ring')`)); i += 1) await key('Tab');
      await wait(300);
      await js(must('the focus opens it', isOpen));
      await shot('1-focus');
      await key('Tab');
      await wait(80);
      await js(must('Tab goes into it', `document.activeElement.textContent === 'Sum up now' && ${isOpen}`));
      await key('Escape');
      await wait(150);
      await js(must('Esc closes it, and the reply runs on', `!(${isOpen}) && !!document.querySelector('.work-mark, .send.stop')`));
      // A click holds it; the mouse may go.
      await click('.context-ring');
      await wait(200);
      await hover('#topbar, .topbar, body');
      await wait(500);
      await js(must('a click holds it', isOpen));
      await click('.context-foot .btn');
      await wait(400);
      await js(must('it closes and the line is sent', `!(${isOpen}) && document.body.textContent.includes('/compact')`));
      await shot('2-summing');
    },
  },
  {
    name: 'context-unknown', state: state(), sessions,
    async run({ js, wait, shot, hover }) {
      await hover('.context-ring');
      await wait(450);
      await js(must('it says that it does not know', `document.querySelector('.context-card').textContent.includes('Not known yet')`));
      await shot();
    },
  },
];
