'use strict';

// The second part of the playtest: what a person does with a chat over time.
// Back to an earlier message, a shorter conversation, a new one, a mission,
// helpers that ask, waiting messages after a stop, other settings on the way,
// and closing in the middle.

const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');

const chat = require('./chat.js');

/** Every way to begin a message is told to the program once, and none of the words. */
async function begins({ js, call, check, wait, model }) {
  const told = [];
  const { write } = net.Socket.prototype;
  net.Socket.prototype.write = function (chunk, ...rest) {
    if (typeof chunk === 'string' && chunk.includes('"typing"')) told.push(chunk);
    return write.call(this, chunk, ...rest);
  };
  const since = async (act) => {
    const from = told.length;
    await act();
    await wait(1500);
    return told.length - from;
  };
  const letters = (text) => js(`(() => { document.getElementById('input').focus(); return document.execCommand('insertText', false, ${JSON.stringify(text)}); })()`);
  const empty = () => js(`(() => { const i = document.getElementById('input'); i.focus(); i.select(); document.execCommand('delete'); for (const b of [...document.querySelectorAll('.composer-box .file-remove')]) b.click(); return 1; })()`);
  const transfer = (type, add) => js(`(() => { const data = new DataTransfer(); ${add}; const on = document.getElementById('input'); on.focus(); on.dispatchEvent(new ${type === 'paste' ? "ClipboardEvent('paste', { clipboardData" : "DragEvent('drop', { dataTransfer"}: data, bubbles: true, cancelable: true })); return 1; })()`);
  const seen = {};
  const ahead = { before: model.readAhead.length };
  try {
    await call('runAction', 'chat.new');
    await empty();
    await wait(1500);
    ahead.waiting = model.readAhead.length - ahead.before;
    seen.letters = await since(async () => { for (const c of 'abc') await letters(c); });
    seen.again = await since(async () => { await empty(); await letters('d'); });
    await empty();
    const file = `data.items.add(new File(['x'.repeat(40)], 'a.png', { type: 'image/png' }))`;
    seen.paste = await since(() => transfer('paste', file));
    await empty();
    seen.drop = await since(() => transfer('drop', file));
    await empty();
    seen.suggestion = await since(() => js(`document.querySelector('.home-starts .btn').click()`));
    await empty();
    // Drafts that wait in chats nobody has opened yet.
    const ids = [];
    for (let i = 0; i < 10; i += 1) {
      await call('createChat');
      ids.push(await js(`(() => { const c = window.__meccha.currentChat(); c.draft = 'Draft ${i}'; return c.id; })()`));
    }
    await call('runAction', 'chat.new');
    const before = chat.running();
    seen.draft = await since(() => call('openChat', ids[0]));
    seen.tenDrafts = await since(() => js(`for (const id of ${JSON.stringify(ids)}) window.__meccha.openChat(id)`));
    check('ten drafts looked through need one more program at most', chat.running() <= before + 1, [before, chat.running()]);
    for (const id of ids) await call('removeChat', id);
    await call('runAction', 'chat.new');
  } finally {
    net.Socket.prototype.write = write;
  }
  ahead.typed = model.readAhead.length - ahead.before - ahead.waiting;
  // Not every program reads ahead, and none has to say when: numbers, no check.
  console.log(`Read ahead: ${ahead.waiting} before anything is written, ${ahead.typed} in all these beginnings`);
  const { tenDrafts, ...ways } = seen;
  check('however a message begins, it is told once', Object.values(ways).every((n) => n === 1) && tenDrafts >= 1 && tenDrafts <= 10, seen);
  check('and nothing of it', told.every((line) => line === '{"type":"typing"}\n'), told);
}

async function walk(t) {
  const { js, call, get, until, shot, check, wait, project, model, standIn } = t;
  const dir = project();
  const chatId = () => get('chat.id');
  const answer = async (given, n = 0) => call('engine.answer', await chatId(), await get(`chat.asks[${n}].id`), given);
  const say = async (text, ms = 20000) => {
    await call('engine.send', text);
    return until('m.idle() && last.done', ms);
  };
  const users = () => get(`chat.messages.filter((x) => x.role === 'user').map((x) => x.text)`);
  await call('openWorkspace', dir);
  await call('setPermissionMode', 'bypassPermissions');
  await begins(t);

  // Back to before a message.
  await call('createChat');
  await say('PLAY: work');
  await say('PLAY: hello');
  await say('/rewind');
  const points = await get(`(chat.messages.at(-1).data || {}).points`);
  check('the points to go back to are there', !!points && points.length === 2 && points[0].prompt === 'PLAY: hello', points || (await get('last')));
  await shot('20-rewind');
  await say(`/rewind ${points[0].id} conversation`);
  check('back: the message is in the box again', (await get(`document.getElementById('input').value`)) === 'PLAY: hello' && (await users()).join() === 'PLAY: work', await get('chat.messages'));
  await js(`(() => { const i = document.getElementById('input'); i.value = ''; i.dispatchEvent(new Event('input')); return 1; })()`);
  await say('PLAY: after the stop');
  const later = model.requests.filter((r) => r.ask.includes('after the stop')).pop();
  check('and the model no longer knows of it', !!later && later.all.includes('PLAY: work') && !later.all.includes('PLAY: hello'), later && later.all.slice(-900));

  // Shorter, and new.
  await say('/compact');
  check('a chat is made shorter', await get(`last.role === 'command' && last.ok && last.data && last.data.kind === 'compact'`), await get('last'));
  await say('PLAY: hello');
  check('and goes on', await get(`!last.error && m.replyText().includes('HELLO-OK')`), await get('last'));
  const session = await get('chat.sessionId');
  await say('/clear');
  await until(`chat.sessionId !== '${session}'`, 4000);
  check('a new conversation is a session of its own', (await get('chat.sessionId')) !== session, await get('chat'));

  // A mission is worked on until it is checked. What it is to write is not there yet.
  fs.rmSync(path.join(dir, 'answer.txt'), { force: true });
  await call('createChat');
  await call('engine.send', '/mission PLAY: mission');
  check('a mission shows what it wants', await until(`chat.live.mission && chat.live.mission.criteria.length === 1 && !m.idle()`, 30000), await get('chat.live'));
  await shot('21-mission');
  check('and ends with its report', (await until('m.idle()', 60000)) && (await get(`/MISSION-DONE[^]*Mission report · goal met/.test(m.replyText())`)), await get('chat.messages'));
  await shot('22-mission-report');
  check('its page is there', (await say('/mission')) && (await get('last.ok === true')), await get('last'));
  await say('/mission clear');
  check('and it can be put away', await until('!chat.live.mission', 5000), await get('chat.live.mission'));

  // What a mission may send is asked once, stands in its page, and can be taken back while it works.
  await call('setPermissionMode', 'default');
  await call('createChat');
  await call('engine.send', '/mission PLAY: sending');
  await until('chat.asks.length === 1', 30000);
  // First whether commands may run while the person is away: no.
  if (await get(`chat.asks[0].kind === 'question'`)) {
    await answer({ answers: [{ labels: [await get('chat.asks[0].questions[0].options[1].label')] }] });
    await until(`chat.asks.length === 1 && chat.asks[0].kind === 'permission'`, 30000);
  }
  check('a mission asks what it may send', await get(`chat.asks.length === 1 && chat.asks[0].tool === 'GoalUpdate' && /Anna/.test(chat.asks[0].warnings[0])`), await get('chat.asks'));
  check('with a yes for all of it, and a no that lets it go on', (await js(`[...document.querySelectorAll('.ask-choice')].map((b) => b.firstChild.firstChild.textContent).join('|')`)) === 'Yes|No, ask me each time', await js(`document.querySelector('.ask').innerText`));
  check('what will be sent is the one warning, and what the yes covers stands at the yes', await js(`document.querySelectorAll('.ask-warnings li').length === 1 && /every message there/.test(document.querySelector('[data-choice=allow] .ask-option-detail').textContent) && document.querySelector('.ask').textContent.split('every message there').length === 2`), await js(`document.querySelector('.ask').textContent`));
  await shot('25-may-send');
  await answer({ choice: 'allow' });
  await until(`m.replyText().includes('SENDING-START')`);
  check('and then says whom it may send to', await until(`chat.live.mission && (chat.live.mission.sends || []).some((s) => s.place === 'Mail' && s.recipient === 'Anna')`, 5000), await get('chat.live.mission'));
  await call('runAction', 'mission.show');
  await until(`document.querySelector('dialog.place [data-focus-key="sends"]')`, 3000);
  await shot('26-may-send-page');
  await js(`(document.querySelector('dialog.place [data-focus-key="sends"]') || document.body).click()`);
  check('taken back at once, while the reply goes on', (await until(`chat.live.mission && !(chat.live.mission.sends || []).length`, 3000)) && !(await get('m.idle()')), await get('chat.live.mission'));
  await js(`(document.querySelector('dialog.place') || { close() {} }).close()`);
  await call('engine.stop');
  await until('m.idle()', 8000);
  await say('/mission clear');

  // What goes on listening is said over the message box, also when the reply is over, and ends there.
  const listens = `[...document.querySelectorAll('.control-line:not(.hidden)')].find((el) => /Listening to Playtest Radio/.test(el.textContent))`;
  await call('createChat');
  await call('engine.send', 'PLAY: listen');
  check('listening is asked for', await until('chat.asks.length === 1', 20000), await get('last'));
  await answer({ choice: 'allow' });
  await until('m.idle() || chat.asks.length', 20000);
  check('and goes on after the reply', (await until(`chat.live.listening.join() === 'Playtest Radio'`, 5000)) && (await get(`m.idle() && !!${listens}`)), await get('[chat.live.listening, chat.asks, last]'));
  await shot('27-listening');
  const idle = await get('m.idle()');
  const stopped = Date.now();
  await js(`(() => { const el = ${listens}; if (el) el.querySelector('button').click(); })()`);
  check('its Stop ends it, without a reply that runs', idle && (await until(`!chat.live.listening.length && !${listens}`, 5000)), [idle, await get('chat.live.listening')]);
  console.log(`Listening ended ${Date.now() - stopped} ms after Stop`);

  // The same for a film. A program without Record, or a system that gives out no picture of a window, says so in the reply.
  const films = `[...document.querySelectorAll('.control-line:not(.hidden)')].find((el) => /^Recording /.test(el.textContent))`;
  await call('createChat');
  await call('engine.send', 'PLAY: film');
  await until('m.idle() || chat.asks.length', 20000);
  if (await get('chat.asks.length')) await answer({ choice: 'allow' });
  await until('m.idle()', 20000);
  if (await until('chat.live.recording.length === 1', 3000)) {
    check('a film has its sign, also after the reply', await until(`m.idle() && !!${films} && ${films}.textContent.includes('walk.mp4')`, 3000), await get('chat.live.recording'));
    const film = await get('chat.live.recording[0].to');
    await call('createChat');
    check('and in every other chat', await until(`!!${films}`, 3000));
    await shot('28-recording');
    await js(`(() => { const el = ${films}; if (el) el.querySelector('button').click(); })()`);
    check('its Stop there ends it', await until(`!${films} && !Object.values(m.state.chats).some((c) => (c.live.recording || []).length)`, 8000), await js(`[...document.querySelectorAll('.control-line:not(.hidden)')].map((el) => el.textContent)`));
    if (!standIn) {
      const size = () => (fs.existsSync(film) ? fs.statSync(film).size : 0);
      for (let i = 0; i < 80 && size() < 1000; i += 1) await wait(100);
      check('and the film is there', size() >= 1000, [film, size()]);
    }
  } else console.log(`No film was made: ${(await get('m.replyText()')).slice(0, 300)}`);

  // Two helpers, each with a question of its own, answered the other way round.
  await call('setPermissionMode', 'default');
  await call('createChat');
  await call('engine.send', 'PLAY: two helpers');
  await until('chat.asks.length > 0');
  if ((await get('chat.asks[0].tool')) === 'Agent') await answer({ choice: 'always' });
  check('two helpers ask at once', await until(`chat.asks.filter((a) => a.tool === 'Bash').length === 2`, 15000), await get('[chat.live.agents, chat.asks]'));
  check('and each question names its helper', await get(`chat.asks.map((a) => a.agent.description).sort().join() === 'Helper one,Helper two'`), await get('chat.asks'));
  await shot('23-two-ask');
  const second = await get('chat.asks[1].input.command');
  await answer({ choice: 'deny' }, 1);
  await until('chat.asks.length === 1');
  await answer({ choice: 'allow' });
  await until('m.idle()');
  const made = ['of-one', 'of-two'].filter((name) => fs.existsSync(path.join(dir, name)));
  check('and each answer reaches the one that asked', made.length === 1 && !second.endsWith(made[0]) && (await get(`m.replyText().includes('BOTH-BACK')`)), { made, second });
  for (const name of made) fs.rmdirSync(path.join(dir, name));

  // What waited when the reply was stopped goes first.
  await call('createChat');
  await call('engine.send', 'PLAY: slow HOLD');
  await until(`m.replyText().includes('HOLD-START')`);
  await call('engine.send', 'PLAY: next one', { when: 'next' });
  await until('chat.queue.length === 1');
  await call('engine.stop');
  await until('m.idle()', 8000);
  await wait(500);
  check('after a stop, what waited still waits', (await get('chat.queue.length')) === 1 && (await get('m.idle()')), await get('[chat.queue, chat.messages]'));
  await shot('24-waits-after-stop');
  await say('PLAY: hello');
  check('and goes first when the person goes on', await get(`chat.queue.length === 0 && chat.messages.at(-2).text === 'PLAY: next one' && last.blocks[0].text === 'PLAY: hello' && m.replyText().includes('HELLO-OK')`), await get('chat.messages'));

  // Other settings on the way.
  const asked = () => model.requests.filter((r) => r.ask.includes('PLAY: hello')).pop();
  await call('setModel', { model: 'play-small' });
  await say('PLAY: hello');
  check('another model from the next message on', (await until(`chat.live.model === 'play-small'`, 5000)) && asked().model === 'play-small', [asked().model, await get('chat.live')]);
  await call('setModel', { effort: 'high' });
  check('another effort', await until(`chat.live.effort === 'high'`, 5000), await get('chat.live'));
  await call('setModel', { model: null, effort: null });
  await say('PLAY: hello');
  check('and back to the usual', (await until(`chat.live.model === 'play-large'`, 5000)) && asked().model === 'play-large', [asked().model, await get('chat.live')]);
  await call('setPermissionMode', 'plan');
  check('another mode', await until(`chat.live.mode === 'plan'`, 5000), await get('chat.live.mode'));
  await call('setPermissionMode', 'bypassPermissions');
  await until(`chat.live.mode === 'bypassPermissions'`, 5000);

  // Closed in the middle of a reply: what was written is there, and it goes on.
  await call('createChat');
  await say('PLAY: work');
  await call('engine.send', 'PLAY: slow CLOSE');
  await until(`m.replyText().includes('CLOSE-START and on')`);
  const open = await chatId();
  chat.stopAll();
  await chat.settled();
  check('closed in the middle, the reply says so', await until('m.idle() && last.done', 8000), await get('last'));
  await say('PLAY: hello');
  const again = model.requests.filter((r) => r.ask.includes('PLAY: hello')).pop();
  check('and it goes on with all that was said', (await chatId()) === open && (await get(`!last.error && m.replyText().includes('HELLO-OK')`)) && again.all.includes('PLAY: work') && again.all.includes('PLAY: slow CLOSE'), [await get('last'), again.all.slice(-900)]);
  await call('setPermissionMode', 'acceptEdits');
}

module.exports = { walk };
