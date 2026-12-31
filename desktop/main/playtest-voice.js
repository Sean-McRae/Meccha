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
  await call('runAction', 'talk.start');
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

  // Speaking over its own voice: a number and no check, until the sound of
  // the loudspeaker is taken out.
  const stop = process.env.MECCHA_TALK_STOP;
  if (stop && fs.existsSync(stop)) {
    await wait(1500);
    play(question(4));
    if (await holds('talk.speaks', 30000)) {
      await wait(1500);
      const from = Date.now();
      play(stop);
      numbers.voiceStopHeard = await holds('!talk.speaks && talk.state !== "speaking"', 6000);
      numbers.voiceStopMs = Date.now() - from;
    }
  }
  await call('runAction', 'talk.end');
  check('it ends, and the microphone with it', await holds('!talk.on'), await talk('talk'));
  check('its own voice never became a message', (await get(`chat.messages.filter((x) => x.role === 'user').length`)) <= 5, await get(`chat.messages.filter((x) => x.role === 'user').map((x) => x.text)`));
}

module.exports = { voice };
