'use strict';

// Incognito with the real program: it works as any chat does, and once it is
// closed neither the app nor the program has a trace of it.

const fs = require('node:fs');
const path = require('node:path');
const { app } = require('electron');

const incognito = require('./incognito.js');

/** The files under `dir` in which `word` stands. */
function holding(dir, word) {
  const found = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true, recursive: true })) {
    const file = path.join(entry.parentPath || entry.path, entry.name);
    try {
      if (entry.isFile() && fs.readFileSync(file).includes(word)) found.push(file);
    } catch {} // the browser part of the app holds its own files
  }
  return found;
}

async function secret({ js, call, get, until, shot, check, wait, project, standIn }) {
  const word = `quince-${Date.now().toString(36)}`;
  await call('openWorkspace', project());
  await call('createChat', { incognito: true });
  const start = `document.getElementById('incognito-start')`;
  check('an incognito chat says what it is', await until(`${start}.getClientRects().length && /nothing of it is kept/.test(${start}.innerText) && !document.getElementById('transcript').getClientRects().length`));
  check('and is marked in the bar and in the list', await until(`document.querySelector('.incognito-chip').getClientRects().length && document.querySelector('.chat-row.selected .side-mark').dataset.mark === 'incognito' && document.querySelector('.topbar-title').innerText.trim() === 'Incognito chat'`));
  await shot('incognito-1-start');
  if (!standIn) {
    await call('engine.send', `PLAY: hello ${word}`);
    check('it answers as any chat does', await until(`m.idle() && m.replyText().includes('HELLO-OK')`, 30000), await get('chat'));
    check('its first words are gone from view', await js(`!${start}.getClientRects().length`));
    await shot('incognito-2-reply');
    const id = await get('chat.id');
    const { env, temp } = await incognito.folders(id);
    check('what it keeps lies in a place of its own', holding(env.MECCHA_CONFIG_DIR, word).length > 0, env.MECCHA_CONFIG_DIR);
    await call('engine.send', 'PLAY: hello again');
    check('and it goes on with what was said', await until(`m.idle() && chat.messages.length === 4`, 30000), await get('chat'));
    await wait(2500); // the app saves its chats within this time
    const kept = [process.env.MECCHA_CONFIG_DIR, app.getPath('userData')].flatMap((dir) => holding(dir, word));
    check('the app and the settings folder know nothing of it', kept.length === 0, kept);
    await js(`document.querySelector('.incognito-chip').click(); 1`);
    check('the chip closes it', await until(`!m.currentChat() && !Object.keys(m.state.chats).includes(${JSON.stringify(id)})`));
    let gone = false;
    for (let i = 0; i < 150 && !gone; i += 1) {
      gone = !fs.existsSync(env.MECCHA_CONFIG_DIR) && !fs.existsSync(temp);
      if (!gone) await wait(200);
    }
    check('and all it kept is deleted', gone, env.MECCHA_CONFIG_DIR);
  }
  await call('createChat');
  check('the next chat is an ordinary one', await until(`!document.querySelector('.incognito-chip').getClientRects().length && !chat.incognito`));
}

module.exports = { secret };
