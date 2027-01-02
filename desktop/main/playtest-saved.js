'use strict';

// The sixth part of the playtest: a chat never disappears. One begun with the
// program alone is found, read from its first message and gone on with here,
// and again after the window started anew; long, summed up and unfinished
// ones too.

const fs = require('node:fs');
const path = require('node:path');
const { spawn, execFileSync } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const { app } = require('electron');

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
  // What is known is not drawn yet: on a slow machine the button comes a picture later.
  const press = async (what) => (await until(`!!(${what})`, 5000)) && js(`(() => { const el = ${what}; if (el) el.click(); return !!el; })()`);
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

  // The id, as the terminal gives it: in the message box, in the search, in the program's own command.
  const type = (text) => js(`(() => { const i = document.getElementById('input'); i.focus(); i.select(); document.execCommand('insertText', false, ${JSON.stringify(text)}); return i.value; })()`);
  const enter = () => js(`document.getElementById('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true })); 1`);
  const opened = `!!chat && chat.sessionId === ${JSON.stringify(id)}`;
  const before8 = model.requests.length;
  for (const words of [`meccha -r ${id.slice(0, 8)}`, `/resume ${id.slice(0, 8)}`, id, id.slice(0, 8)]) {
    await call('startNewChat', project());
    await until('!chat');
    await type(words);
    await until(`/^Opens/.test(document.querySelector('.composer-line').textContent.trim())`, 3000);
    if (words.startsWith('meccha')) await shot('saved-3-id');
    await enter();
    check(`“${words.replace(id, 'the whole id').replace(id.slice(0, 8), 'ID')}” in the message box opens it`, (await until(opened, 5000)) && (await js(`document.getElementById('input').value`)) === '', await js(`[document.getElementById('input').value, document.querySelector('.composer-line').textContent]`));
  }
  check('and nothing of that was sent', model.requests.length === before8);
  await call('startNewChat', project());
  await js(`window.__meccha.runAction('palette.open'); 1`);
  await until(`!!document.querySelector('.palette-field')`);
  const look = (words) => js(`(() => { const f = document.querySelector('.palette-field'); f.value = ${JSON.stringify(words)}; f.dispatchEvent(new Event('input')); return document.querySelector('.palette-list').innerText; })()`);
  check('an id nobody has is said to be none', /No chat with this id/.test(await look('meccha -r 00000000')));
  check('in the search too', /Chat with this id/.test(await look(`meccha -r ${id.slice(0, 8)}`)), await js(`document.querySelector('.palette-list').innerText`));
  await press(`document.querySelector('.palette-row')`);
  check('and opens it', await until(opened));

  // Taken off the list by mistake, and the time for Undo is over.
  await call('runAction', 'chat.delete');
  await until(`!chat && !${row('from the terminal')}`);
  check('its folder does not say that there are none', await until(`document.querySelector('.side-list').innerText.includes('Show removed chats')`, 3000), await js(`document.querySelector('.side-list').innerText`));
  await again();
  await until(`m.sessions.reading.done`);
  check('off the list it stays, also after a new start', !(await js(`!!${row('from the terminal')}`)));
  await js(`window.__meccha.runAction('chat.removed'); 1`);
  check('it stands under the removed chats', await until(`document.querySelector('.palette-list') && document.querySelector('.palette-list').innerText.includes('from the terminal')`), await js(`(document.querySelector('.palette-list') || {}).innerText`));
  await shot('saved-4-removed');
  await press(`document.querySelector('.palette-row')`);
  check('and is whole again with one click', (await until(`${opened} && !!${row('from the terminal')} && ${page}.includes('a third time')`)), await get('chat'));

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
  await call('startNewChat', project());
  // A program from before does not say which ones did not end.
  if (whole) check('home offers to go on with it', await until(`/^Go on with “.*after a crash/.test(document.querySelector('.home-go-on').textContent.replace(/[\u2068\u2069]/g, ''))`), await js(`document.getElementById('main').innerText`));
  else check('home has it among the recent ones', await until(`document.querySelector('.home-recent').textContent.includes('after a crash')`), await js(`document.getElementById('main').innerText`));
  await call('sessions.openSession', cut, project());
  const buttons = `[...document.querySelectorAll('.reply-stopped button, .reply-failure button')].map((b) => b.textContent)`;
  check('an unfinished one offers to go on, once', await until(`${buttons}.join() === 'Continue'`), await js(buttons));
  await shot('saved-2-unfinished');
  await press(`document.querySelector('.reply-stopped button')`);
  check('and goes on', (await until(`last.done && !last.error && !last.stopped && chat.messages.length === 4`)) && !(await js(`${buttons}.length`)), await get('chat'));

  // A copy: knows all of it, and leaves the first one as it is.
  const first = await get('chat.id');
  await js(`window.__meccha.runAction('chat.copy'); 1`);
  await until(`chat && chat.id !== ${JSON.stringify(first)}`);
  await call('engine.send', 'PLAY: hello in the copy');
  check('a copy goes on in a session of its own', (await until(`last.done && !last.error && chat.messages.length === 6 && !!chat.sessionId && chat.sessionId !== ${JSON.stringify(cut)}`)) && heard().includes('hello after a crash'), await get('chat'));
  check('and the first one stays as it was', await get(`m.state.chats[${JSON.stringify(first)}].messages.length === 4`));
  await call('openChat', first);

  // Gone on with in a terminal while it is on the screen.
  if (whole) {
    const there = await cli.runCli(['-p', 'PLAY: hello from outside', '--resume', cut, '--cwd', project()], 40000);
    check('what a terminal adds comes to the screen by itself', there.ok && (await until(`${page}.includes('hello from outside') && chat.messages.length === 6`, 20000)), await get('chat.messages.length'));
    // While it works there the window says so, and does not write into it as well.
    const long = cli.runCli(['-p', 'PLAY: hangs', '--resume', cut, '--cwd', project()], 40000);
    const line = `[...document.querySelectorAll('.control-line:not(.hidden)')].some((el) => el.textContent.startsWith('At work elsewhere'))`;
    check('a chat at work in a terminal says so', await until(line, 8000));
    await shot('saved-5-elsewhere');
    await call('engine.send', 'PLAY: hello meanwhile');
    check('and is not written into twice', await until(`last.done && last.failure && last.failure.title === 'This chat is at work elsewhere'`, 8000), await get('last'));
    await press(`[...document.querySelectorAll('.failure-actions button')].find((b) => b.textContent === 'Go on in a copy')`);
    check('nobody has to wait for it: a copy takes the message', await until(`chat.id !== ${JSON.stringify(first)} && last.done && !last.error && m.replyText().includes('HELLO-OK')`, 8000), await get('last'));
    await call('openChat', first);
    await long;
    check('when it is done there, the line goes', await until(`!${line}`, 8000));
    await call('engine.send', 'PLAY: hello afterwards');
    check('and it goes on here with all of it', (await until(`last.done && !last.error && m.replyText().includes('HELLO-OK')`, 15000)) && heard().includes('HANGS-END'), heard().slice(-600));

    // Killed hard in the middle of a reply there: nobody is held up, and nothing of it is lost.
    const had = await get('chat.messages.length');
    const there2 = spawn(cli.binaryToStart(), ['-p', 'PLAY: hangs', '--resume', cut, '--cwd', project()], { env: cli.childEnv(), stdio: 'ignore', windowsHide: true });
    await until(line, 8000);
    await wait(1500);
    there2.kill('SIGKILL');
    const cutOff = await until(`!${line} && ${buttons}.join() === 'Continue' && chat.messages.length === ${had + 2} && m.replyText().includes('HANGS-START')`, 8000);
    check('killed there, the line goes and the reply offers to go on', cutOff, [await js(line), await get('chat.messages.length'), await js(`document.querySelector('.transcript-column').innerText.slice(-600)`)]);
    await shot('saved-6-killed');
    await press(`document.querySelector('.reply-stopped button')`);
    // Continue is a message of its own; of the two endings of `hangs` only this one never came.
    const wentOn = await until(`chat.messages.length === ${had + 4} && last.done && !last.error && !last.stopped`, 15000);
    const sent = model.requests[model.requests.length - 1].all;
    check('and it goes on here with what was said until then', cutOff && wentOn && sent.split('HANGS-START').length === 3 && sent.split('HANGS-END').length === 2, [await get('chat.messages.length'), await get('last'), sent.slice(-900)]);
    // A short one, over before the window looked again.
    const short = await cli.runCli(['-p', 'PLAY: hello right after', '--resume', cut, '--cwd', project()], 40000);
    check('a short turn elsewhere right after a reply here comes too', short.ok && (await until(`chat.messages.length === ${had + 6} && ${page}.includes('hello right after')`, 8000)), await get('chat.messages.length'));
  }

  // Deleted for good, by the mouse, while it is open here, with the pictures that were kept.
  const report = write(project(), [said('PLAY: hello, write the report'), answer('![The fault](pictures/00000000000000aa.png)')]);
  const projects = path.join(configDir(), 'projects');
  const home = path.join(projects, fs.readdirSync(projects).find((dir) => fs.existsSync(path.join(projects, dir, `${report}.jsonl`))));
  const pictures = path.join(home, `${report}.files`, 'pictures');
  fs.mkdirSync(pictures, { recursive: true });
  const shown = ['00000000000000aa.png', '00000000000000bb.png'];
  for (const name of shown) fs.writeFileSync(path.join(pictures, name), Buffer.alloc(1000));
  fs.writeFileSync(path.join(pictures, 'index.jsonl'), shown.map((file, i) => `${JSON.stringify({ name: String(i + 1), file, at: 't', seen: [60, 40] })}\n`).join(''));
  const kept = await js(`window.meccha.keptPictures({ id: ${JSON.stringify(report)}, cwd: ${JSON.stringify(project())} })`);
  // The program inside the app is of the same version; one named by hand may be older.
  if (kept.old && !app.isPackaged) console.log('  (this program cannot delete a chat: not looked at)');
  else {
    check('what the pictures of a chat take is known', kept.ok && kept.pictures === 2 && kept.bytes === 2000 && kept.in_use === 1, kept);
    const all = await js(`window.meccha.keptClear()`);
    check('deleting them leaves what a report shows', all.ok && all.pictures === 1 && fs.existsSync(path.join(pictures, shown[0])) && !fs.existsSync(path.join(pictures, shown[1])), all);
    await call('sessions.openSession', report, project());
    await call('engine.send', 'PLAY: hello before it goes');
    await until(`last.done && !last.error && chat.sessionId === ${JSON.stringify(report)} && chat.messages.length === 4`, 15000);

    const files = () => fs.readdirSync(home).filter((name) => name.startsWith(report));
    const has = `Object.values(m.state.chats).some((c) => c.sessionId === ${JSON.stringify(report)})`;
    const toasts = `document.getElementById('toasts').innerText`;
    /** A real click in the middle of what is found, if nothing lies over it. */
    const click = async (what) => {
      await js(`(() => { const el = ${what}; if (el) el.scrollIntoView({ block: 'nearest' }); return 1; })()`);
      await wait(250);
      const at = await js(`(() => { const el = ${what}; if (!el) return null; const r = el.getBoundingClientRect(); const [x, y] = [r.x + r.width / 2, r.y + r.height / 2]; const z = ${win.webContents.getZoomFactor()}; return el.contains(document.elementFromPoint(x, y)) ? { x: Math.round(x * z), y: Math.round(y * z) } : null; })()`);
      if (at) for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, ...at, button: 'left', clickCount: 1 });
      return !!at;
    };
    const inDialog = (label) => `[...document.querySelectorAll('dialog[open] button')].find((b) => b.textContent === ${JSON.stringify(label)})`;
    const asked = `!!document.querySelector('dialog[open]') && document.querySelector('dialog[open]').innerText.includes('cannot be undone')`;
    /** From the title of the chat to the question, as a person gets there. */
    const ask = async () => {
      const title = await click(`document.querySelector('.topbar-title')`);
      const entry = `[...document.querySelectorAll('.menu [role=menuitem]')].find((i) => i.textContent.includes('Delete chat and its pictures'))`;
      const menu = await until(`!!${entry}`, 4000);
      return title && menu && (await click(entry)) && until(asked, 8000);
    };

    const first = await ask();
    check('the menu of a chat asks before it is deleted for good', first && files().length >= 2, [files(), await js(`document.querySelector('.side-list').innerText`)]);
    await shot('saved-7-for-good');
    await click(inDialog('Cancel'));
    await until(`!document.querySelector('dialog[open]')`, 4000);
    check('Cancel leaves all of it', first && files().includes(`${report}.jsonl`) && files().includes(`${report}.files`) && (await get(has)), files());

    // Open beside this window as well, where nothing is asked.
    const beside = spawn(cli.binaryToStart(), ['live', '--resume', report], { cwd: project(), env: cli.childEnv(), stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true });
    await new Promise((resolve) => { beside.stdout.once('data', resolve); beside.once('exit', resolve); });
    await wait(1000);
    const second = await ask();
    await click(inDialog('Delete for good'));
    const refused = await until(`${toasts}.includes('open in another window')`, 15000);
    check('open elsewhere, it is not deleted, and the window says why', second && refused && beside.exitCode === null && files().includes(`${report}.jsonl`) && (await get(has)), [files(), await js(toasts), beside.exitCode]);
    await shot('saved-7-open-elsewhere');
    // Ended hard there, it leaves nothing that stands in the way.
    const over = new Promise((resolve) => { beside.once('exit', resolve); });
    beside.kill('SIGKILL');
    await over;
    const third = await ask();
    await click(inDialog('Delete for good'));
    const gone = await until(`!(${has})`, 15000);
    check('closed there, one click deletes it, and nothing of it is left', third && gone && files().length === 0, [files(), await js(toasts)]);
  }

  // One folder by other names: its real one, a link to it, and the short one Windows may have.
  const real = path.join(path.dirname(project()), 'A harbor with a long name');
  fs.mkdirSync(real);
  write(fs.realpathSync.native(real), [said('Which boats are red?'), answer('Two of them.')]);
  const link = path.join(path.dirname(project()), 'quay');
  fs.symlinkSync(real, link, 'junction');
  let short = '';
  if (process.platform === 'win32') short = execFileSync('cmd.exe', ['/d', '/s', '/c', `"for %I in ("${real}") do @echo %~sI"`], { windowsVerbatimArguments: true, encoding: 'utf8' }).trim();
  const names = [link, short !== real && short].filter(Boolean);
  const known = await js(`window.meccha.sessionsList({ folders: ${JSON.stringify(names)} }).then((r) => r.names)`);
  check('the first reading knows the real names already', names.every((name) => known.some(([from, to]) => from === name && to === fs.realpathSync.native(real))), [names, known]);
  const seenIn = `[...document.querySelectorAll('#sidebar .side-row')].filter((r) => r.textContent.includes('Which boats are red?')).length`;
  const seen = `[...document.querySelectorAll('#sidebar .chat-row')].filter((r) => r.textContent.includes('Which boats are red?')).length`;
  const folderRows = `[...document.querySelectorAll('#sidebar .folder-row')].map((r) => (r.classList.contains('current') ? '> ' : '') + r.textContent)`;
  const isHere = (rows) => rows.filter((t) => /quay|harbor|AHARBO/i.test(t));
  for (const name of names) {
    await call('openWorkspace', name);
    const shown = await until(`m.sessions.allSessionsIn(${JSON.stringify(name)}).length === 1 && ${seen} === 1`, 8000);
    const rows = await js(folderRows);
    check(`opened as ${path.basename(name)}, a folder shows its saved chats, once`, shown && isHere(rows).length === 1 && isHere(rows)[0].startsWith('> '), [await js(seen), rows]);
    await shot(`saved-7-${name === link ? 'link' : 'short'}`);
  }
  await call('openWorkspace', real);
  await wait(300);
  check('with all its names open it stands there once', (await js(seen)) === 1 && isHere(await js(folderRows)).length === 1 && (await get('m.state.workspaces.length')) > (await js(folderRows)).length, [await js(seen), await js(folderRows)]);
  await call('openWorkspace', names[names.length - 1]);
  await press(row('Which boats are red?'));
  check('its chat opens, and is still there once', (await until(`!!chat && ${page}.includes('Two of them.')`, 8000)) && (await js(seen)) === 1 && isHere(await js(folderRows)).length === 1, [await js(seen), await js(folderRows)]);
  await shot('saved-8-names');

  // Taken off the list: the chats stay findable.
  await js(`(() => { const m = window.__meccha; const ws = m.state.workspaces.find((w) => w.name === 'boat-yard'); m.state.removedFolders.push(ws.path); m.removeWorkspace(ws.path); return 1; })()`);
  await wait(200);
  check('a folder taken off the list is not under the others', !(await js(`!!${row('boat-yard')}`)));
}

module.exports = { saved };
