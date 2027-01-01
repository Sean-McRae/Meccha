'use strict';

// The seventh part of the playtest: a waiting message that is to go now, with
// everything that can be in its way, and what goes on after the answer.

const fs = require('node:fs');
const path = require('node:path');

async function jump({ win, js, call, get, until, shot, check, wait, project, model, numbers, standIn, breakDown }) {
  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');
  const buttons = `[...document.querySelectorAll('.queue-jump')]`;
  const press = (text) => js(`(() => { const row = [...document.querySelectorAll('.queue-row')].find((r) => r.textContent.includes(${JSON.stringify(text)})); const el = row && row.querySelector('.queue-jump'); if (el) el.click(); return !!el; })()`);
  const send = (text, when) => call('engine.send', text, { when });
  const people = () => get(`chat.messages.flatMap((x) => (x.role === 'user' ? [x.text] : (x.blocks || []).filter((b) => b.type === 'user').map((b) => b.text)))`);
  const foot = `(document.querySelector('.reply-foot.working') || { textContent: '' }).textContent`;
  const act = (label) => `[...document.querySelectorAll('.reply-foot.working button')].find((b) => b.textContent === ${JSON.stringify(label)})`;
  const times = async (text) => (await people()).filter((t) => t === text).length;

  // A command runs for a minute, three messages wait for the end: the last one goes now.
  // (One for this very reply would not wait: the program reads it at once and lets go of the command.)
  const beats = path.join(project(), 'beats.txt');
  const beat = () => (fs.existsSync(beats) ? fs.statSync(beats).size : 0);
  await call('createChat');
  await send('PLAY: endless');
  await until(`last.blocks.some((b) => b.type === 'tool' && b.status === 'running')`, 20000);
  await send('PLAY: steered first', 'next');
  await send('PLAY: next one second', 'next');
  await send('PLAY: hello third', 'next');
  check('each waiting message can go now, in words', await until(`${buttons}.length === 3 && ${buttons}.every((b) => b.textContent === 'Interrupt and send' && b.getClientRects().length)`), await js(`document.querySelector('.queue').innerText`));
  await shot('jump-1-waiting');
  const asked = Date.now();
  await press('third');
  await press('third');
  check('the last one is the next turn', await until(`chat.messages.length >= 4 && chat.messages[2].text === 'PLAY: hello third'`, 15000), await get('[chat.queue, chat.messages]'));
  numbers.interruptAndSendMs = Date.now() - asked;
  check('what was written stays', await get(`chat.messages[1].stopped && chat.messages[1].blocks[0].text.startsWith('STOP-ME')`), await get('chat.messages[1]'));
  const over = await until('m.idle() && !chat.queue.length', 30000);
  const said = await people();
  check('the others follow in their order, each once', over && said.join() === ['PLAY: endless', 'PLAY: hello third', 'PLAY: steered first', 'PLAY: next one second'].join(), said);
  check('and each is answered', await get(`['HELLO-OK', 'STEERED-OK', 'NEXT-OK'].every((w) => chat.messages.some((x) => x.role === 'assistant' && x.done && !x.stopped && x.blocks.at(-1).text.startsWith(w)))`), await get('chat.messages'));
  const then = beat();
  await wait(700);
  check('the command is over', beat() === then, [then, beat()]);

  // A helper is at work.
  await call('createChat');
  await send('PLAY: helper');
  await until(`chat.live.agents.some((a) => a.running)`, 20000);
  await send('PLAY: hello', 'next');
  await until(`${buttons}.length === 1`);
  await press('hello');
  check('a helper ends too', await until(`m.idle() && chat.messages.length === 4 && m.replyText().includes('HELLO-OK') && !chat.live.agents.some((a) => a.running)`, 20000), await get('[chat.live.agents, chat.messages]'));

  // A question is open, and the key does it.
  await call('setPermissionMode', 'default');
  await call('createChat');
  await send('PLAY: needs a yes');
  await until('chat.asks.length === 1', 20000);
  await send('PLAY: hello', 'next');
  await until(`${buttons}.length === 1`);
  await shot('jump-2-question');
  win.focus();
  await js(`document.getElementById('input').focus(); document.getElementById('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', ctrlKey: ${process.platform !== 'darwin'}, metaKey: ${process.platform === 'darwin'}, shiftKey: true, bubbles: true, cancelable: true })); 1`);
  check('an open question goes with the reply it belongs to', await until(`m.idle() && !chat.asks.length && chat.messages.length === 4 && m.replyText().includes('HELLO-OK')`, 20000), await get('[chat.asks, chat.messages]'));
  await call('setPermissionMode', 'bypassPermissions');

  // Pressed at every moment around the end of a step and of a reply.
  let wrong = null;
  for (let i = 0; i < 12 && !wrong; i += 1) {
    await call('createChat');
    await send('PLAY: work');
    const text = `PLAY: next one ${i}`;
    await wait(i * 25);
    await js(`(async () => { const m = window.__meccha; await Promise.all([m.engine.send(${JSON.stringify(text)}, { when: ${i % 2 ? `'now'` : `'next'`} }), new Promise((r) => setTimeout(r, ${i % 3} * 4)).then(() => { const c = m.currentChat(); const q = c.queue[0]; return q && Promise.all([m.engine.interruptWith(c.id, q.id), m.engine.interruptWith(c.id, q.id)]); })]); return 1; })()`);
    const over = await until(`m.idle() && !chat.queue.length && m.replyText().includes('NEXT-OK')`, 20000);
    const reached = model.requests.some((r) => r.whole.includes(text));
    if (!over || !reached || (await times(text)) !== 1) wrong = { i, over, reached, chat: await get('chat') };
  }
  check('whatever the moment, it is there once, reaches the model and is answered', !wrong, wrong);

  // The program ends by itself while messages wait.
  await call('createChat');
  await send('PLAY: slow GONE');
  await until(`m.replyText().includes('GONE-START')`);
  await send('PLAY: hello', 'next');
  await until(`chat.queue.length === 1`);
  breakDown(await get('chat.id'));
  await js(`(() => { const c = window.__meccha.currentChat(); window.__meccha.engine.interruptWith(c.id, c.queue[0].id); return 1; })()`);
  check('a program that ended is started again for it', (await until(`m.idle() && !chat.queue.length && m.replyText().includes('HELLO-OK')`, 25000)) && (await times('PLAY: hello')) === 1, await get('chat'));

  // Stopped before the model had it: a hook of the person's takes its time before each message.
  const mind = path.join(project(), '..', 'mind');
  fs.mkdirSync(mind, { recursive: true });
  const [hold, begun] = ['hold', 'begun'].map((name) => path.join(mind, name));
  fs.writeFileSync(hold, '');
  fs.writeFileSync(path.join(mind, 'hook.js'), "const fs = require('fs');\nfs.writeFileSync('begun', '');\nconst look = () => fs.existsSync('hold') && setTimeout(look, 50);\nlook();\n");
  const files = ['sea.txt', 'two boats.txt'].map((name) => path.join(mind, name));
  for (const file of files) fs.writeFileSync(file, 'The boats leave at six.\n');
  const hooks = path.join(process.env.MECCHA_CONFIG_DIR, 'settings.json');
  fs.writeFileSync(hooks, JSON.stringify({ hooks: { UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'node hook.js' }] }] } }));
  // Nobody set it in Meccha, so it counts only once the person has said yes to it.
  await call('engine.send', '/security settings');
  await until(`document.querySelector('.ask-option')`, 10000);
  await shot('jump-6-new-in-the-settings');
  await js(`(() => { const b = [...document.querySelectorAll('.ask-option')].find((x) => x.textContent.includes('Take them')); if (b) b.click(); return 1; })()`);
  check('a hook from elsewhere is asked about, and taken with a yes', await until(`m.idle() && !chat.asks.length && last.role === 'command' && last.done && /Taken/.test(last.markdown)`, 10000), await get('[last, chat.asks]'));
  await call('openWorkspace', mind); // the program reads its hooks as it starts
  await call('createChat');
  const before = model.requests.length;
  const inBox = `({ text: document.querySelector('#composer textarea').value, files: [...document.querySelectorAll('.composer-files [role=listitem]')].map((x) => x.textContent) })`;
  await call('engine.send', 'PLAY: hello, and look at both', { attachments: files.map((file) => ({ path: file, name: path.basename(file), kind: 'file' })) });
  for (let i = 0; i < 200 && !fs.existsSync(begun); i += 1) await wait(50);
  await js(`[...document.querySelectorAll('#composer button')].find((b) => b.dataset.tip === 'Stop the reply').click(); 1`);
  const back = await until(`m.idle() && !chat.messages.length && document.querySelector('#composer textarea').value === 'PLAY: hello, and look at both'`, 10000);
  const box = await js(inBox);
  check('stopped before the model had it, a message is in the box again with its files, and not in the chat', back && box.files.length === 2 && files.every((file, i) => box.files[i].includes(path.basename(file))) && model.requests.length === before, [box, await get('chat')]);
  await shot('jump-7-back-in-the-box');
  fs.rmSync(hold);
  await js(`[...document.querySelectorAll('#composer button')].find((b) => /^Send/.test(b.dataset.tip || b.getAttribute('aria-label') || '')).click(); 1`);
  const went = await until(`m.idle() && m.replyText().includes('HELLO-OK')`, 20000);
  const heard = model.requests.slice(before).filter((r) => r.ask.includes('PLAY: hello, and look at both'));
  check('and goes out from there once, with both', went && heard.length > 0 && files.every((file) => heard.at(-1).ask.includes(path.basename(file))) && heard.at(-1).ask.split('and look at both').length === 2 && (await get(`chat.messages.length === 2 && chat.messages[0].attachments.length === 2`)), [heard.map((r) => r.ask), await get('chat')]);
  fs.rmSync(hooks);
  await call('openWorkspace', project());
  if (!standIn) return;

  // A step that does not listen.
  await call('createChat');
  await send('PLAY: hangs');
  await until(`m.replyText().includes('HANGS-START')`);
  await wait(300);
  await send('PLAY: hello', 'next');
  await until(`${buttons}.length === 1`);
  const stop = Date.now();
  await press('hello');
  check('a step that does not stop is spoken of', await until(`!!${act('End it by force')}`, 8000), await js(foot));
  numbers.saysItHangsMs = Date.now() - stop;
  await shot('jump-3-hangs');
  const forced = Date.now();
  await js(`${act('End it by force')}.click(); 1`);
  check('by force it ends, and the message goes', (await until(`m.idle() && !chat.queue.length && m.replyText().includes('HELLO-OK')`, 6000)) && (await times('PLAY: hello')) === 1, await get('chat'));
  numbers.byForceMs = Date.now() - forced;

  // The answer is there, and a helper still looks at it.
  await call('createChat');
  await send('PLAY: checked');
  check('after the answer it says what goes on', await until(`${foot}.startsWith('Checking the result: a helper looks at it') && !!${act('Skip the check')}`, 8000), await js(foot));
  await wait(3500);
  check('and never that it thinks', !/Thinking/.test(await js(foot)) && /CHECKED-ANSWER/.test(await get('m.replyText()')), await js(foot));
  await shot('jump-4-checking');
  const skipped = Date.now();
  await js(`${act('Skip the check')}.click(); 1`);
  check('one click skips it and keeps the answer', (await until(`last.done && !last.stopped && !last.error && !chat.live.agents.some((a) => a.running)`, 5000)) && /CHECKED-ANSWER/.test(await get('m.replyText()')), await get('chat'));
  numbers.skipMs = Date.now() - skipped;
  await shot('jump-5-skipped');
  await send('PLAY: checked again');
  await until(`${foot}.startsWith('Checking the result')`, 8000);
  const written = Date.now();
  await send('PLAY: hello', 'now');
  // As the next turn, or in the same one: the program may take it in as its next step.
  check('a new message goes at once', (await until(`m.idle() && !chat.queue.length && m.replyText().includes('HELLO-OK')`, 5000)) && (await times('PLAY: hello')) === 1 && (await get(`!chat.messages[3].stopped && chat.messages[3].done`)), await get('chat'));
  numbers.afterAnswerMs = Date.now() - written;
}

module.exports = { jump };
