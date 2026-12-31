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
  const own = (expr) => js(`import('./js/aloud/own.js').then(({ own, lookUp }) => lookUp().then(() => ${expr}))`).catch(() => null);
  const folder = await own('own.offer.folder');
  if (/phonon/.test(folder || '')) fs.rmSync(folder, { recursive: true, force: true });

  await js(`window.__meccha.runAction('talk.start'); 1`);
  const press = (label) => `[...document.querySelectorAll('dialog[open] button')].find((b) => b.textContent.trim() === '${label}')`;
  check('it asks once whether a voice is to be downloaded', await until(`!!(${press('Not now')})`), (await page()).slice(-400));
  await shot('voice-0-asks');
  await js(`(${press('Not now')} || { click() {} }).click(); 1`);
  check('the button opens it', await holds('talk.on && talk.state === "listening"', 60000), await talk('talk'));
  await shot('voice-1-listens');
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

  // While it speaks it listens to nobody, and says so; a click silences it.
  await wait(1500);
  play(question(4));
  check('it speaks once more', await holds('talk.speaks', 30000), await talk('talk'));
  check('it says that it does not listen meanwhile', await holds('talk.deaf === "speaks" && talk.deafSays.includes("Esc")', 1500), await talk('talk'));
  const from = Date.now();
  await js(`import('./js/talk.js').then((t) => t.tellTalk('hush')); 1`);
  check('a click silences it', await holds('!talk.speaks', 2000), await talk('talk'));
  numbers.voiceHushMs = Date.now() - from;
  check('and then it listens again', await holds('!talk.deaf && talk.state === "listening"', 20000), await talk('talk'));
  await call('runAction', 'talk.end');
  check('it ends, and the microphone with it', await holds('!talk.on'), await talk('talk'));
  check('its own voice never became a message', (await get(`chat.messages.filter((x) => x.role === 'user').length`)) === 4, await get(`chat.messages.filter((x) => x.role === 'user').map((x) => x.text)`));

  // Meccha's own voice: fetched by a click, then it reads and talks.
  await js(`window.__meccha.runAction('settings.open', 'voice'); 1`);
  check('the settings offer a voice that sounds like a person', await until(`!!(${press('Download')})`), (await page()).slice(-900));
  await js(`(${press('Download')} || { click() {} }).click(); 1`);
  let there = false;
  for (const end = Date.now() + 180000; !there && Date.now() < end; await wait(500)) there = await own('own.downloaded && !own.loading');
  check('one click fetches it', there, await own('({ ...own, voices: own.voices.length })'));
  check('and it can be heard there', await until(`!document.querySelector('[data-setting="speaker"] .btn').disabled`), await own('own.voice'));
  await shot('voice-4-everly');
  await js(`document.querySelector('.settings-close').click(); window.starts = 0; { const start = AudioBufferSourceNode.prototype.start; AudioBufferSourceNode.prototype.start = function (at) { window.starts += 1; return start.call(this, at); }; } 1`);
  const reads = Date.now();
  await js(`[...document.querySelectorAll('.aloud-btn')].at(-1).click(); 1`);
  check('a reply is read in that voice', await until('window.starts > 1', 30000), { starts: await js('window.starts'), page: (await page()).slice(-400) });
  numbers.voiceReadsMs = Date.now() - reads;
  check('to its end', await until(`document.querySelector('.aloud-bar').hidden`, 60000));

  await js(`window.__meccha.runAction('talk.start'); 1`);
  check('voice mode begins without asking again', await holds('talk.on && talk.state === "listening"', 60000), (await page()).slice(-400));
  await wait(2000);
  play(question(1));
  check('it answers in that voice', await holds('talk.speaks && talk.own.includes("four")', 30000), await talk('talk'));
  check('and is heard to its end', await holds('!talk.speaks && talk.state === "listening"', 40000), await talk('talk'));
  await call('runAction', 'talk.end');
}

module.exports = { voice };
