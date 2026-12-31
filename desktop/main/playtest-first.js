'use strict';

// The fifth part of the playtest: somebody opens Meccha for the first time. No
// configuration, no chats, a home folder with nothing in it. It goes the way
// from the welcome to the first thing allowed, through what is on the screen.

const fs = require('node:fs');
const path = require('node:path');

async function first({ win, js, get, until, shot, check, wait, project, model, numbers }) {
  const seen = (selector) => `[...document.querySelectorAll('${selector}')].filter((e) => e.offsetParent && !e.disabled)`;
  /** Press what says these words, with the mouse, as soon as it is there. */
  const press = async (words, where = 'dialog[open] button', ms = 15000) => {
    const find = `${seen(where)}.find((b) => b.textContent.trim().startsWith(${JSON.stringify(words)}))`;
    if (!(await until(`!!${find}`, ms))) throw new Error(`nothing says ${words}: ${await js(`(document.querySelector('dialog[open]') || document.body).innerText.slice(0, 600)`)}`);
    await js(`${find}.scrollIntoView({ block: 'nearest' })`);
    await wait(250);
    const at = await js(`(() => { const r = ${find}.getBoundingClientRect(); return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; })()`);
    for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, ...at, button: 'left', clickCount: 1 });
    await wait(150);
  };
  const write = async (label, words) => {
    if (label) await js(`${seen('dialog[open] label')}.find((l) => l.textContent.trim().startsWith(${JSON.stringify(label)})).control.focus()`);
    await win.webContents.insertText(words);
  };
  const config = () => {
    try {
      return JSON.parse(fs.readFileSync(path.join(process.env.MECCHA_CONFIG_DIR, 'config.json'), 'utf8'));
    } catch {
      return null;
    }
  };

  check('the first start says what Meccha is', await until(`document.querySelector('dialog[open].first-run h1')?.textContent === 'Meccha works in your folders'`), await js('document.body.innerText.slice(0, 400)'));
  await shot('first-1-welcome');
  await press('Get started');

  // The model: an own server, with the address wrong at first.
  await press('Another server', 'dialog[open] .preset');
  await write('Address', `${model.url.replace(/:\d+/, ':1')}`);
  await write('Key', 'play-key-first');
  await write('Model', 'play-large');
  await press('Connect');
  check('a server that does not answer is named, with what to do', await until(`!!document.querySelector('.form-problem')`, 30000), await js(`document.querySelector('dialog[open]').innerText`));
  await shot('first-2-no-answer');
  check('and nothing is kept of it', !(config() || {}).provider, Object.keys(config() || {}));
  await js(`(() => { const a = ${seen('dialog[open] label')}.find((l) => l.textContent.trim().startsWith('Address')).control; a.focus(); a.select(); })()`);
  await win.webContents.insertText(model.url);
  let from = Date.now();
  await press('Connect');
  check('the right one connects', await until(`!!document.querySelector('.form-success')`, 40000), await js(`document.querySelector('dialog[open]').innerText`));
  numbers.first = { connect: Date.now() - from };
  await shot('first-3-connected');
  const saved = (config() || {}).provider || {};
  check('the connection is in the configuration file', saved.base_url === model.url && saved.model === 'play-large', { ...saved, api_key: undefined });
  await press('Continue');

  // The folder: the home folder is there until another one is chosen.
  check('it proposes the home folder, and says what that means', await until(`document.querySelector('.first-folder')?.textContent.includes('Your home folder')`), await js(`document.querySelector('dialog[open]').innerText`));
  await press('Choose a folder');
  check('the chosen folder takes its place', await until(`m.state.workspaces.length === 1 && m.state.activeWorkspace === ${JSON.stringify(project())}`), await get('m.state.workspaces'));
  await shot('first-4-folder');
  await press('Continue');

  await press('Ask', 'dialog[open] label');
  check('it asks before it changes anything', await until(`m.state.permissionMode === 'default'`, 3000), await get('m.state.permissionMode'));
  await shot('first-5-permissions');
  await press('Start working');
  check('then the message box has the keyboard', await until(`!document.querySelector('dialog[open]') && document.activeElement.id === 'input'`, 3000), await js('document.activeElement.outerHTML.slice(0, 200)'));
  await shot('first-6-home');

  // The first question.
  await write('', 'PLAY: hello');
  await wait(500); // the program starts while one writes
  from = Date.now();
  win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Return' });
  win.webContents.sendInputEvent({ type: 'char', keyCode: '\r' });
  win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'Return' });
  check('the first question is answered', await until(`last && last.done && m.replyText().includes('HELLO-OK')`, 30000), await get('last'));
  numbers.first.answer = Date.now() - from;
  check('without a word about anything going wrong', !(await js(`!!document.querySelector('#transcript .notice.danger, #transcript .failure, #toasts .danger')`)), await js(`document.getElementById('transcript').innerText.slice(0, 600)`));
  await shot('first-7-answer');

  // The first permission.
  const made = path.join(project(), 'made-by-playtest');
  await write('', 'PLAY: needs a yes');
  win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Return' });
  win.webContents.sendInputEvent({ type: 'char', keyCode: '\r' });
  win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'Return' });
  check('the first question of Meccha waits', (await until('chat.asks.length === 1', 30000)) && !fs.existsSync(made), await get('chat.asks'));
  await shot('first-8-asks');
  await press('Yes', '.ask-choice');
  check('Yes lets it happen, and it goes on to the end', (await until(`last.done && m.replyText().includes('WAS-ALLOWED')`, 30000)) && fs.existsSync(made), await get('last'));
  await shot('first-9-done');
  check('the next start asks nothing of this again', await get('m.state.prefs.onboarded === true'));
  console.log('First start (ms):', JSON.stringify(numbers.first));
}

module.exports = { first };
