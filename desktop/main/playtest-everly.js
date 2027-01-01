'use strict';

// Meccha's own voice in the app, with the real program: the one question, a
// "not now", the download by a click in the settings, and a reply that is
// read with it. No loudspeaker is needed: what counts is the sound that comes
// from the program and what the page shows. It fetches 73 MB, so only on
// GitHub's machines.

const fs = require('node:fs');

async function everly({ js, call, get, until, shot, check, wait, project, numbers, asked: before = false }) {
  if (process.env.GITHUB_ACTIONS !== 'true') return;
  const own = (expr) => js(`import('./js/aloud/own.js').then(({ own }) => ${expr})`).catch(() => null);
  const status = (expr) => js(`window.meccha.voiceStatus().then(({ speaks }) => ${expr})`).catch(() => null);
  const holds = async (is, ms = 20000) => {
    for (const end = Date.now() + ms; Date.now() < end; await wait(100)) if (await is()) return true;
    return false;
  };
  const button = (label) => `[...document.querySelectorAll('dialog[open] button')].find((b) => b.textContent.trim().startsWith('${label}'))`;
  // What is to be pressed may be drawn a moment after the text that is waited for.
  const press = async (what) => (await until(`!!(${what}) && !(${what}).disabled`)) && js(`(() => { (${what}).click(); return true; })()`);
  const words = () => js(`(document.querySelector('dialog[open]') || document.body).innerText`);
  const read = `[...document.querySelectorAll('.aloud-btn')].at(-1)`;
  const reading = `!document.querySelector('.aloud-bar').hidden`;

  // The machine may still have it from an earlier run.
  const folder = await status('speaks.offer.folder');
  if (/phonon/.test(folder || '')) fs.rmSync(folder, { recursive: true, force: true });

  await call('openWorkspace', project());
  await call('createChat');
  await call('engine.send', 'PLAY: hello');
  await until(`m.idle() && m.replyText().includes('HELLO-OK')`);
  await js(`window.heard = {}; window.meccha.onVoiceSound((e) => { const one = window.heard[e.id] = window.heard[e.id] || { pieces: 0, loud: 0 }; if (e.type === 'sound') { one.pieces += 1; one.rate = e.rate; const b = atob(e.samples); for (let i = 1; i < b.length; i += 2) { const s = b.charCodeAt(i); one.loud = Math.max(one.loud, s > 127 ? 256 - s : s); } } else one.end = e.who || e.message; }); 1`);
  const heard = () => js('Object.values(window.heard)');

  if (!before) {
    await press(read);
    check('reading aloud asks once whether the voice is to be downloaded', await until(`!!${button('Download')} && !!${button('Not now')}`), await words());
    const asked = await words();
    check('with its size, its source, its memory and its language', /7\d MB/.test(asked) && /huggingface\.co/.test(asked) && /300 MB of memory/.test(asked) && /English/.test(asked), asked);
    await shot('everly-1-asks');
    await press(button('Not now'));
    check('the program knows that it was asked', await holds(() => status('speaks.asked === true')), await status('speaks'));
    await js(`import('./js/aloud.js').then((m) => m.stopReading())`);
    await press(read);
    await wait(1500);
    check('it is not asked a second time', !(await js(`!!document.querySelector('dialog[open]')`)), await words());
    check('and nothing was downloaded', (await status('speaks.downloaded')) === false);
    await js(`import('./js/aloud.js').then((m) => m.stopReading())`);
  }

  await js(`window.__meccha.runAction('settings.open', 'voice', 'speaker'); 1`);
  const line = `[...document.querySelectorAll('dialog[open] .state-line')].find((l) => l.textContent.includes('Everly'))`;
  check('the settings offer it', await until(`!!${line}`), await words());
  const offered = await words();
  check('and say the same', /7\d MB/.test(offered) && /huggingface\.co/.test(offered) && /300 MB of memory/.test(offered) && /English/.test(offered), offered);
  await shot('everly-2-offer');
  const from = Date.now();
  await press(`${line}.querySelector('.btn.primary')`);
  check('one click fetches it', await holds(() => own('own.downloaded && !own.loading'), 180000), await own('({ ...own, voices: own.voices.length })'));
  numbers.voiceDownloadMs = Date.now() - from;
  const listen = `[...document.querySelectorAll('[data-setting="speaker"] button')].find((b) => b.textContent.trim() === 'Listen')`;
  check('then it can be heard', await until(`!!${listen} && !${listen}.disabled`), await words());
  await press(listen);
  check('Listen gives its sound', await holds(async () => (await heard()).some((o) => o.end === 'Everly' && o.pieces > 1 && o.loud > 4), 30000), await heard());
  await shot('everly-3-there');
  const error = await js(`import('./js/aloud/own.js').then((m) => m.setOwn({ voice: 'Maeve' }))`);
  check('another voice is chosen and kept', !error && (await holds(() => status(`speaks.voice === 'Maeve'`))), [error, await status('speaks.voice')]);
  await js(`import('./js/aloud/own.js').then((m) => m.setOwn({ voice: 'Everly' }))`);
  await press(`document.querySelector('.settings-close')`);

  await js('window.heard = {}; 1');
  const pressed = Date.now();
  await press(read);
  check('a reply is read with it', await holds(async () => (await heard()).some((o) => o.pieces > 0), 30000), await heard());
  numbers.voiceReadsMs = Date.now() - pressed;
  await shot('everly-4-reads');
  check('to its end', await until(`!(${reading})`, 60000), await words());
  const all = await heard();
  check('every sentence by Everly', all.length > 0 && all.every((o) => o.end === 'Everly' && o.loud > 4), all);
}

module.exports = { everly };
