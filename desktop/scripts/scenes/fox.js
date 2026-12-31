'use strict';

// The fox in its places: New chat, a turn from the first message to its end,
// and what it must not do.

const { base, sessions } = require('./fixtures.js');

const must = (what, js) => `(() => { if (!(${js})) throw new Error('not so: ' + ${JSON.stringify(what)}); return 1; })()`;
const FOX = `document.querySelector('.transcript-column .fox-busy')`;
const MOVING = (el) => `${el}.getAnimations({ subtree: true }).filter((a) => a.playState === 'running').length`;
const does = (what) => `(${FOX} || { dataset: {} }).dataset.does === '${what}'`;
const same = must('it is the same fox', `${FOX} === (window.__fox ||= ${FOX}) && document.querySelectorAll('.transcript-column .fox-busy').length === 1`);

const TURN = [
  { wait: 1600 },
  { tools: [{ name: 'Read', input: { file_path: 'src/dates.ts' }, result: '1\tx', ms: 1500 }] },
  { ask: { kind: 'permission', tool: 'Bash', tool_use_id: 't2', input: { command: 'npm test' }, title: 'Run a command' } },
  { tools: [{ id: 't2', name: 'Bash', input: { command: 'npm test', description: 'Run the tests' }, result: '12 passed', ms: 1500 }] },
  { text: 'All 12 tests pass. The dates are read as days without a time now, so no booking moves to the day before.' },
];

module.exports = [
  {
    name: 'fox-home', state: base(), sessions,
    async run({ js, wait, shot, hover, type, win }) {
      await wait(900);
      await js(must('it moves', `${MOVING(`document.querySelector('.fox-hero')`)} > 3`));
      await shot('1-idle');
      win.webContents.sendInputEvent({ type: 'mouseMove', x: 1290, y: 820 });
      await wait(400);
      await shot('2-looks');
      await hover('.fox-hero .fox-body');
      await wait(420);
      await js(must('it is glad', `document.querySelector('.fox-hero').dataset.does === 'glad'`));
      await shot('3-glad');
      win.webContents.sendInputEvent({ type: 'mouseMove', x: 700, y: 600 });
      await wait(1700);
      await js(`document.getElementById('input').focus(); 1`);
      await type('Plan a week');
      await wait(350);
      await js(must('it looks at the message box', `/translate\\(0px, 3/.test(document.querySelector('.fox-look').style.transform)`));
      await shot('4-writes');
    },
  },
  {
    name: 'fox-calm', state: base(), sessions, prefs: { motion: 'reduced' },
    async run({ js, wait, shot }) {
      await wait(700);
      await js(must('nothing moves', `!document.querySelector('.fox-hero').getAnimations({ subtree: true }).length`));
      await shot();
    },
  },
  {
    // In a talk: each state, and how loud it is.
    name: 'fox-talk', state: base(), sessions,
    async run({ js, wait, shot }) {
      await js(`import('./js/fox.js').then(({ talkingFox }) => {
        const all = ['listen', 'hear', 'think', 'work', 'speak', 'muted'].map((what) => { const f = talkingFox(180); const box = document.createElement('div'); box.append(f.el, what); f.does(what); f.loud(0.8); return { what, f, box }; });
        const page = document.createElement('div');
        page.id = 'talks';
        page.style.cssText = 'position:fixed;inset:0;z-index:99;display:grid;grid-template-columns:repeat(3,1fr);place-items:center;background:var(--bg)';
        page.append(...all.map((a) => a.box));
        document.body.append(page);
        window.__talks = all;
      })`);
      await wait(900);
      await js(must('loudness moves only the two that have a voice', `window.__talks.map((a) => !!a.f.el.querySelector('.fox-look').style.transform).join() === 'false,true,false,false,true,false'`));
      await shot();
      await js(`window.__talks.forEach((a) => a.f.leaves()); 1`);
      await js(must('they are gone', `!document.querySelector('.fox-talks')`));
    },
  },
  {
    name: 'fox-turn', state: base(), sessions, script: TURN,
    async run({ js, wait, waitFor, shot, key, type }) {
      await wait(500);
      await js(`document.getElementById('input').focus(); 1`);
      await type('Why do bookings land on the wrong day?');
      await key('Return');
      await waitFor(does('think'));
      await wait(700);
      await js(same);
      await shot('1-thinks');
      await waitFor(does('use'));
      await wait(500);
      await js(same);
      await js(must('it stands in the line of the step', `!!${FOX}.closest('.work-line')`));
      await shot('2-works');
      await waitFor(does('wait'));
      await wait(500);
      await js(same);
      await js(must('and says so', `document.querySelector('.work-line').textContent.includes('Waiting for you')`));
      await shot('3-waits');
      await js(`document.querySelector('[data-choice=allow]').click(); 1`);
      await waitFor(does('use'));
      await waitFor(does('done'), 9000);
      await wait(180);
      await js(same);
      await shot('4-nods');
      await wait(900);
      await js(must('then it is still', `${MOVING(FOX)} === 0`));
      await shot('5-still');
      // A window nobody sees.
      await js(`window.__meccha.engine.send('And the times?'); 1`);
      await waitFor(does('think'));
      await wait(400);
      await js(must('it moves again', `${MOVING(FOX)} > 3`));
      await js(`window.mock.fire('window:state', { away: true }); 1`);
      await wait(60);
      await js(must('hidden, nothing moves', `${MOVING(FOX)} === 0`));
      await js(`window.mock.fire('window:state', { away: false }); 1`);
      await wait(60);
      await js(must('and it goes on', `${MOVING(FOX)} > 3`));
    },
  },
];
