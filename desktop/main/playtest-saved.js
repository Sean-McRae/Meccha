'use strict';

// The sixth part of the playtest: a chat never disappears. One begun with the
// program alone is found, read from its first message and gone on with here,
// and again after the window started anew; long, summed up and unfinished
// ones too.

const fs = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');

const cli = require('./cli.js');
const { configDir } = require('./paths.js');

const T = Date.parse('2026-03-02T10:00:00Z');
const said = (text) => ({ role: 'user', content: [{ type: 'text', text }], said: text });
const answer = (text) => ({ role: 'assistant', content: [{ type: 'text', text }] });

/** A session as the program writes it, made up: `records` are messages, or lines of the file. */
function write(cwd, records) {
  const id = randomUUID();
  const at = (i) => new Date(T + i * 60e3).toISOString();
  const folder = path.join(configDir(), 'projects', cwd.replace(/[^A-Za-z0-9]/g, '-'));
  fs.mkdirSync(folder, { recursive: true });
  const meta = { id, cwd, created_at: at(0), updated_at: at(0), model: 'play-large', title: null, parent_id: null, summary: null };
  const lines = [{ type: 'meta', meta }, ...records.map((r, i) => (r.role ? { type: 'message', message: r, timestamp: at(i) } : r))];
  fs.writeFileSync(path.join(folder, `${id}.jsonl`), lines.map((l) => `${JSON.stringify(l)}\n`).join(''));
  return id;
}

async function saved({ win, js, call, get, until, shot, check, wait, project, model, numbers }) {
  await call('openWorkspace', project());
  const boats = path.join(path.dirname(project()), 'boat-yard');
  fs.mkdirSync(boats);
  const row = (text) => `[...document.querySelectorAll('#sidebar .side-row')].find((r) => r.textContent.includes(${JSON.stringify(text)}))`;
  const press = (what) => js(`(() => { const el = ${what}; if (el) el.click(); return !!el; })()`);
  const page = `document.querySelector('.transcript-column').innerText`;
  const scroll = `document.querySelector('.transcript-scroll')`;
  const again = async () => {
    const loaded = new Promise((resolve) => win.webContents.once('did-finish-load', resolve));
    win.webContents.reload();
    await loaded;
    await until('document.documentElement.dataset.ready !== undefined');
  };

  // What happened once: begun with the program alone, ended, and not to be found here.
  const begun = await cli.runCli(['-p', 'PLAY: hello from the terminal', '--cwd', boats], 40000);
  check('the program alone answers', begun.ok && /HELLO-OK/.test(begun.stdout), begun);
  const ended = Date.now();
  check('its folder stands under the others, and nobody asked for it', await until(`!!${row('boat-yard')} && ${row('boat-yard')}.closest('.side-section').textContent.startsWith('Other folders')`, 15000), await js(`document.querySelector('.side-list').innerText`));
  numbers.savedFoundMs = Date.now() - ended;
  await js(`window.__meccha.runAction('palette.open'); 1`);
  await until(`!!document.querySelector('.palette-field')`);
  await js(`(() => { const f = document.querySelector('.palette-field'); f.value = 'from the terminal'; f.dispatchEvent(new Event('input')); return 1; })()`);
  check('searching finds it', await until(`!!document.querySelector('.palette-row .palette-glyph') && document.querySelector('.palette-row').textContent.includes('boat-yard')`), await js(`document.querySelector('.palette-list').innerText`));
  await js(`document.querySelector('dialog.palette').close(); 1`);
  await press(row('boat-yard'));
  await until(`!!${row('from the terminal')}`);
  const opening = Date.now();
  await press(row('from the terminal'));
  check('it opens with its first message', await until(`!!chat && ${page}.includes('hello from the terminal') && ${page}.includes('HELLO-OK')`), await get('chat'));
  numbers.savedOpenMs = Date.now() - opening;
  check('and its folder is one of the own now', await get(`m.state.workspaces.some((w) => w.name === 'boat-yard')`));
  await shot('saved-1-open');
  const id = await get('chat.sessionId');
  await call('engine.send', 'PLAY: hello once more');
  check('it goes on here', await until(`last.done && !last.error && chat.messages.length === 4 && chat.sessionId === ${JSON.stringify(id)}`), await get('chat'));
  const heard = () => model.requests.filter((r) => r.ask.includes('PLAY: hello')).pop().all;
  check('the model knows what was said in the terminal', heard().includes('hello from the terminal'), heard().slice(0, 600));
  await again();
  check('after a new start it is on the screen again', await until(`!!chat && chat.sessionId === ${JSON.stringify(id)} && ${page}.includes('hello from the terminal') && ${page}.includes('once more')`), await get('chat'));
  await call('engine.send', 'PLAY: hello a third time');
  check('and goes on again', (await until(`last.done && !last.error && chat.messages.length === 6`)) && heard().includes('hello from the terminal') && heard().includes('once more'), await get('last'));

  // A long one, summed up in the middle.
  const talk = Array.from({ length: 400 }, (_, i) => (i % 2 ? answer(`Answer ${i}: the harbor is open.`) : said(`Question ${i}: is the harbor open?`)));
  const summary = { role: 'user', content: [{ type: 'text', text: '<conversation_summary>\nThis summary replaces earlier messages.\n\n## Summary\nThe harbor was open.\n</conversation_summary>' }], said: '' };
  const long = write(project(), [...talk.slice(0, 300), { type: 'snapshot', messages: [summary, talk[299]] }, ...talk.slice(300)]);
  const { whole } = await js(`window.meccha.sessionsShow(${JSON.stringify(long)}, ${JSON.stringify(project())})`);
  await call('sessions.openSession', long, project());
  if (whole) {
    check('a summed up one is there from its first message', await get(`chat.messages.length === 400 && chat.messages[0].text.startsWith('Question 0:')`), await get('chat.messages.length'));
    check('with a line where it was summed up', await get(`chat.messages[299].blocks.map((b) => b.type).join() === 'text,summary'`), await get('chat.messages[299]'));
  } else check('a program from before gives what the model goes on with', await get(`chat.messages.length >= 100`), await get('chat.messages.length'));
  check('only what is near is drawn', (await js(`document.querySelectorAll('.transcript-column .bubble').length`)) < 60);

  // Stopped somewhere in it, with a draft: that is where the next start is.
  await js(`(() => { const s = ${scroll}; s.scrollTop = s.scrollHeight / 2; return 1; })()`);
  await wait(900);
  const top = `(() => { const s = ${scroll}.getBoundingClientRect().top; const el = [...document.querySelectorAll('.transcript-column .msg')].find((e) => e.getBoundingClientRect().bottom > s); return [el.innerText.slice(0, 40), Math.round(el.getBoundingClientRect().top - s)]; })()`;
  const before = await js(top);
  await js(`(() => { document.getElementById('input').focus(); return document.execCommand('insertText', false, 'And tomorrow?'); })()`);
  await wait(300);
  await again();
  await until(`!!chat && chat.sessionId === ${JSON.stringify(long)}`);
  await wait(500);
  const after = await js(top);
  check('the next start is at the same place', before[0] === after[0] && Math.abs(before[1] - after[1]) <= 2, { before, after });
  check('with the draft', (await js(`document.getElementById('input').value`)) === 'And tomorrow?');
  await js(`(() => { const i = document.getElementById('input'); i.focus(); i.select(); document.execCommand('delete'); return 1; })()`);

  // Ended in the middle of a step: one button goes on.
  const cut = write(project(), [said('PLAY: hello after a crash'), { role: 'assistant', content: [{ type: 'text', text: 'I look.' }, { type: 'tool_use', id: 'c1', name: 'Read', input: { file_path: 'notes.txt' } }] }]);
  await call('sessions.openSession', cut, project());
  const buttons = `[...document.querySelectorAll('.reply-stopped button, .reply-failure button')].map((b) => b.textContent)`;
  check('an unfinished one offers to go on, once', await until(`${buttons}.join() === 'Continue'`), await js(buttons));
  await shot('saved-2-unfinished');
  await press(`document.querySelector('.reply-stopped button')`);
  check('and goes on', (await until(`last.done && !last.error && !last.stopped && chat.messages.length === 4`)) && !(await js(`${buttons}.length`)), await get('chat'));

  // Gone on with in a terminal while it is on the screen.
  if (whole) {
    const there = await cli.runCli(['-p', 'PLAY: hello from outside', '--resume', cut, '--cwd', project()], 40000);
    check('what a terminal adds comes to the screen by itself', there.ok && (await until(`${page}.includes('hello from outside') && chat.messages.length === 6`, 20000)), await get('chat.messages.length'));
  }

  // Taken off the list: the chats stay findable.
  await js(`(() => { const m = window.__meccha; const ws = m.state.workspaces.find((w) => w.name === 'boat-yard'); m.state.removedFolders.push(ws.path); m.removeWorkspace(ws.path); return 1; })()`);
  await wait(200);
  check('a folder taken off the list is not under the others', !(await js(`!!${row('boat-yard')}`)));
}

module.exports = { saved };
