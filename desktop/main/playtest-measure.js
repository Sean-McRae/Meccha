'use strict';

// The third part of the playtest: how fast it is, with a model that answers at
// once, so that every millisecond is Meccha's own. The numbers go into
// report.json; the bounds are generous, for a computer that is busy.

const { app } = require('electron');

const MANY = Number(process.env.MECCHA_PLAYTEST_LONG) || 150; // messages of the person in the long chat

const LIMIT = { typical: 80, worst: 300 }; // ms from Enter to the first sign of work, and from the model's first word to the screen

const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const worst = (list) => Math.max(...list);
const both = (list) => ({ typical: middle(list), worst: worst(list) });

/** Megabytes held: by the page, by the other processes of the app. */
async function memory(win, js) {
  win.webContents.debugger.attach('1.3');
  await win.webContents.debugger.sendCommand('HeapProfiler.collectGarbage');
  win.webContents.debugger.detach();
  const page = win.webContents.getOSProcessId();
  const all = app.getAppMetrics();
  const of = (list) => Math.round(list.reduce((sum, p) => sum + p.memory.workingSetSize, 0) / 1024);
  return { heap: await js('Math.round(performance.memory.usedJSHeapSize / 1048576)'), page: of(all.filter((p) => p.pid === page)), app: of(all), main: Math.round(process.memoryUsage().heapUsed / 1048576) };
}

async function measure({ win, js, call, get, until, check, wait, project, model, numbers }) {
  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');

  /** Presses Enter on `text` and says when each thing was on screen (ms since 1970). */
  const enter = async (text, words) => {
    const before = model.requests.length;
    const seen = await js(`new Promise((resolve) => {
      const input = document.getElementById('input');
      const had = document.querySelectorAll('#transcript .msg').length;
      input.value = ${JSON.stringify(text)};
      input.dispatchEvent(new Event('input'));
      const at = { enter: Date.now() };
      const given = setTimeout(() => resolve(at), 20000);
      const look = () => {
        const box = document.getElementById('transcript');
        if (!at.said && box && document.querySelectorAll('#transcript .msg').length > had) at.said = Date.now();
        if (!at.working && box && box.querySelector('.reply-foot.working')) at.working = Date.now();
        if (!at.word && box && [...box.querySelectorAll('.msg')].slice(had).some((m) => m.textContent.includes(${JSON.stringify(words)}))) at.word = Date.now();
        if (at.said && at.word) { clearTimeout(given); return resolve(at); }
        requestAnimationFrame(look);
      };
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
      look();
    })`);
    await until('m.idle() && last.done');
    const asked = model.requests.slice(before);
    const main = asked.find((r) => r.wrote && r.tools) || {};
    return { said: seen.said - seen.enter, working: seen.working - seen.enter, toModel: main.at - seen.enter, first: (asked[0] || {}).at - seen.enter, toScreen: seen.word - main.wrote, side: asked.length - 1, total: Date.now() - seen.enter, asked: asked.map((r) => ({ at: r.at - seen.enter, answered: r.wrote ? r.wrote - seen.enter : null, tools: r.tools, kb: Math.round(r.whole.length / 1024), begins: r.system || '' })) };
  };

  /** A few letters, and the time a person takes to write the rest. */
  const writes = async () => {
    await js(`(() => { const input = document.getElementById('input'); input.value = 'PLA'; input.dispatchEvent(new Event('input')); return 1; })()`);
    await wait(1200);
  };
  // The first message of a chat, written by hand, then others.
  const cold = [];
  for (let i = 0; i < 3; i += 1) {
    await call('startNewChat');
    await writes();
    cold.push(await enter('PLAY: hello', 'HELLO-OK'));
  }
  const warm = [];
  for (let i = 0; i < 10; i += 1) warm.push(await enter('PLAY: hello', 'HELLO-OK'));
  const of = (list, name) => both(list.map((r) => r[name]));
  numbers.enter = Object.fromEntries(['said', 'working', 'first', 'toModel', 'toScreen', 'total'].map((name) => [name, { cold: of(cold, name), warm: of(warm, name) }]));
  numbers.asked = { cold: cold[1].asked, warm: warm[5].asked }; // every request of one message, for whoever looks for the time between them
  console.log('Enter (ms):', JSON.stringify(numbers.enter));
  console.log('Requests of one message (ms after Enter):', JSON.stringify(numbers.asked));
  // What a person feels as at once is a tenth of a second. These are the limits, not the aim: usual are 10 and 30.
  const within = ({ typical, worst }) => typical < LIMIT.typical && worst < LIMIT.worst;
  check('Enter shows the first sign of work at once', within(numbers.enter.working.cold) && within(numbers.enter.working.warm), numbers.enter.working);
  check('the first word of the model is on screen at once', within(numbers.enter.toScreen.cold) && within(numbers.enter.toScreen.warm), numbers.enter.toScreen);

  // An hour's worth of messages in one chat.
  numbers.memory = { before: await memory(win, js) };
  await call('createChat');
  const long = await get('chat.id');
  const turns = [];
  for (let i = 0; i < MANY; i += 1) {
    const from = Date.now();
    await call('engine.send', i % 3 ? 'PLAY: hello' : 'PLAY: work');
    if (!(await until('m.idle() && last.done', 30000))) break;
    turns.push(Date.now() - from);
    // The model server of this run is not to be weighed with the app.
    for (const r of model.requests) r.whole = r.all = '';
  }
  numbers.turns = { count: turns.length, first: both(turns.slice(0, 20)), last: both(turns.slice(-20)) };
  numbers.memory.after = await memory(win, js);
  console.log('A long chat:', JSON.stringify(numbers.turns), JSON.stringify(numbers.memory));
  check('a long chat is whole', (await get('chat.messages.length')) === MANY * 2, [await get('chat.messages.length'), turns.length]);

  const last = [];
  for (let i = 0; i < 5; i += 1) last.push(await enter('PLAY: hello', 'HELLO-OK'));
  numbers.enterInLong = Object.fromEntries(['said', 'working', 'toModel', 'toScreen'].map((name) => [name, of(last, name)]));
  console.log('Enter in the long chat (ms):', JSON.stringify(numbers.enterInLong));
  check('and as quick as a short one', within(numbers.enterInLong.working) && within(numbers.enterInLong.toScreen), numbers.enterInLong);

  const opened = [];
  for (let i = 0; i < 5; i += 1) {
    await call('createChat');
    opened.push(await js(`(async () => { const from = performance.now(); window.__meccha.openChat(${JSON.stringify(long)}); await new Promise((r) => requestAnimationFrame(() => setTimeout(r))); return Math.round(performance.now() - from); })()`));
  }
  numbers.open = both(opened);
  console.log('Opening the long chat (ms):', JSON.stringify(numbers.open));
  check('a long chat opens at once', numbers.open.typical < 300, opened);
}

module.exports = { measure };
