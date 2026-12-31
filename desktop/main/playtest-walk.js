'use strict';

// The second part of the playtest: what a person does with a chat over time.
// Back to an earlier message, a shorter conversation, a new one, a mission,
// helpers that ask, waiting messages after a stop, other settings on the way,
// and closing in the middle.

const fs = require('node:fs');
const path = require('node:path');

const chat = require('./chat.js');

async function walk({ js, call, get, until, shot, check, wait, project, model }) {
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
