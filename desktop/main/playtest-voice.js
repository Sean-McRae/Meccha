'use strict';

// The voice part of the playtest: the whole of voice mode, with the real
// program and real sound. A recorded question is played into a made-up
// loudspeaker whose made-up microphone is the system's only one, and the
// answer comes back the same way. Only on such a machine
// (.github/workflows/talk.yml), never where a person could be in the room.

const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');

function play(file) {
  const windows = process.platform === 'win32';
  const child = windows
    ? spawn('powershell', ['-NoProfile', '-Command', `(New-Object Media.SoundPlayer '${file}').PlaySync()`], { stdio: 'ignore', windowsHide: true })
    : spawn('paplay', [...(process.env.MECCHA_TALK_MOUTH ? [`--device=${process.env.MECCHA_TALK_MOUTH}`] : []), file], { stdio: 'ignore' });
  return new Promise((resolve) => child.once('exit', resolve).once('error', resolve));
}

/** Reading aloud: paused in a sentence it keeps its place, and says the rest of it, not all of it again. */
async function readsAloud({ js, check, wait, numbers }) {
  const read = (expr) => js(`import('./js/aloud.js').then((m) => { const { aloud } = m; return ${expr}; })`).catch(() => null);
  const holds = async (expr, ms) => {
    for (const end = Date.now() + ms; Date.now() < end; await wait(20)) if (await read(expr)) return Date.now();
    return 0;
  };
  const begin = async () => {
    await js(`import('./js/actions.js').then((m) => m.runAction('aloud.read')); 1`);
    const from = await holds('aloud.at === 0', 15000);
    await js(`import('./js/aloud.js').then(({ aloud }) => { aloud.sentences = aloud.sentences.slice(0, 1); }); 1`);
    return from;
  };
  const marked = `!!CSS.highlights.get('aloud') && [...CSS.highlights.get('aloud')].join('|')`;
  let from = await begin();
  check('it reads the last reply aloud', from > 0, await read('aloud'));
  numbers.aloudSentenceMs = (await holds('!aloud.on || aloud.at === 1', 30000)) - from;
  await read('m.stopReading()');
  await wait(500);
  from = await begin();
  await wait(numbers.aloudSentenceMs * 0.6);
  const before = await js(marked);
  await read('m.pauseReading()');
  await wait(1500);
  check('paused, the sentence stays marked', !!before && (await js(marked)) === before && (await read('aloud.paused && aloud.at === 0')), before);
  const paused = Date.now();
  await read('m.pauseReading()');
  numbers.aloudRestMs = (await holds('!aloud.on || aloud.at === 1', 30000)) - paused;
  check('and it goes on from there', numbers.aloudRestMs > 0 && numbers.aloudRestMs < numbers.aloudSentenceMs * 0.8, numbers);
  await read('m.stopReading()');
}

async function voice({ js, call, get, until, shot, check, wait, project, numbers }) {
  const speech = process.env.MECCHA_TALK_SPEECH;
  if (process.env.GITHUB_ACTIONS !== 'true' || !process.env.MECCHA_VOICE_TEST || !speech) {
    check('a machine with a made-up microphone', false, 'this part opens the microphone and runs only in .github/workflows/talk.yml');
    return;
  }
  const question = (n) => path.join(speech, `${n}.wav`);
  const talk = (expr) => js(`import('./js/talk.js').then(({ talk }) => ${expr})`).catch(() => null);
  const holds = async (expr, ms = 20000) => {
    for (const end = Date.now() + ms; Date.now() < end; await wait(30)) if (await talk(expr)) return true;
    return false;
  };
  const page = () => js('document.body.innerText');

  await call('openWorkspace', project());
  await call('createChat');
  // The machine may still have her from the last run.
  const folder = await js(`import('./js/aloud/own.js').then(({ own, lookUp }) => lookUp().then(() => own.offer.folder))`).catch(() => null);
  if (/phonon/.test(folder || '')) fs.rmSync(folder, { recursive: true, force: true });
  await js(`window.__meccha.runAction('talk.start'); 1`);
  const yes = `[...document.querySelectorAll('dialog[open] button')].find((b) => /^Download \\d+ MB$/.test(b.textContent.trim()))`;
  check('it asks once whether a voice is to be downloaded', await until(`!!(${yes})`), (await page()).slice(-400));
  await shot('voice-0-asks');
  await js(`(${yes} || { click() {} }).click(); 1`);
  check('the button opens it', await holds('talk.on && talk.state === "listening"', 60000), await talk('talk'));
  await shot('voice-1-listens');
  const own = (expr) => js(`import('./js/aloud/own.js').then(({ own }) => ${expr})`).catch(() => null);
  for (const end = Date.now() + 240000; Date.now() < end && (await own('own.loading')); await wait(200));
  check('the voice they said yes to is there', await own('own.downloaded'), await own('own'));
  await wait(4000);

  play(question(1));
  check('the words are seen while they are spoken', await holds('talk.live.length > 3'), await talk('talk'));
  check('it answers aloud', await holds('talk.speaks && talk.own.includes("four")'), { talk: await talk('talk'), page: (await page()).slice(-600) });
  await shot('voice-2-speaks');
  check('the question is a message of the chat', await get(`chat.messages.some((x) => x.role === 'user' && /what time is it/i.test(x.text || ''))`), await get('chat.messages.map((x) => x.text)'));
  check('the answer stands in the chat', await until(`m.idle() && m.replyText().includes('four')`), await get('m.replyText()'));
  check('it is heard to its end and listens again', await holds('!talk.speaks && talk.state === "listening"'), await talk('talk'));

  await wait(1500);
  const asked = Date.now();
  await play(question(2));
  numbers.voiceQuestionPlayedMs = Date.now() - asked;
  check('it works with its tools', await until(`m.replyText().includes('harbor')`, 40000), await get('m.replyText()'));
  check('and says what it found', await holds('talk.own.includes("harbor") || talk.own.includes("nothing")'), await talk('talk'));
  await holds('!talk.speaks && talk.state === "listening"');

  await js(`import('./js/talk.js').then((t) => t.showLarge(false)); 1`);
  await call('engine.send', 'PLAY: hello');
  check('one can type while it is on', await until(`m.idle() && m.replyText().includes('HELLO-OK')`), await get('m.replyText()'));
  check('what was typed is answered aloud as well', await holds('talk.speaks'), await talk('talk'));
  await shot('voice-3-small');
  await holds('!talk.speaks && talk.state === "listening"', 40000);

  // Over its answer the next question: it is silent, and answers that one.
  await wait(1500);
  play(question(4));
  check('it speaks once more', await holds('talk.speaks', 30000), await talk('talk'));
  check('it listens meanwhile', await talk('!talk.deaf'), await talk('talk'));
  const over = play(question(1));
  check('spoken over, it is silent in the middle of the sentence', await holds('!talk.speaks && talk.upTo < 1', 6000), await talk('talk'));
  await shot('voice-4-held');
  await over;
  check('what was said over its voice is a message', await until(`chat.messages.filter((x) => x.role === 'user' && /what time is it/i.test(x.text || '')).length === 2`, 15000), await get('chat.messages.map((x) => x.text)'));
  // A click silences it as well.
  check('and is answered', await holds('talk.speaks && talk.own.includes("four")', 30000), await talk('talk'));
  const from = Date.now();
  await js(`import('./js/talk.js').then((t) => t.tellTalk('hush')); 1`);
  check('a click silences it', await holds('!talk.speaks', 2000), await talk('talk'));
  numbers.voiceHushMs = Date.now() - from;
  check('and then it listens again', await holds('!talk.deaf && talk.state === "listening"', 20000), await talk('talk'));
  await call('runAction', 'talk.end');
  check('it ends, and the microphone with it', await holds('!talk.on'), await talk('talk'));
  const gone = await js(`document.getElementById('talk').classList.contains('hidden') && !document.getElementById('chat-view').classList.contains('talks')`);
  check('and nothing of it stays on the screen', gone, '');
  await readsAloud({ js, check, wait, numbers });
  check('its own voice never became a message', (await get(`chat.messages.filter((x) => x.role === 'user').length`)) === 5, await get(`chat.messages.filter((x) => x.role === 'user').map((x) => x.text)`));
}

module.exports = { voice };
