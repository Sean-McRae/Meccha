'use strict';

// The id of a chat, typed or pasted, and the command for a terminal.

const { test } = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/chat-id.js');
const ID = '0507ce4a-1111-4222-8333-444455556666';

test('an id is found in what a terminal shows', async () => {
  const { chatIdIn } = await load();
  for (const line of ['meccha -r 0507ce4a', '  meccha --resume 0507ce4a ', 'meccha --resume=0507ce4a', '$ meccha -r 0507ce4a', 'PS C:\\code> meccha -r 0507ce4a', 'C:\\Tools\\meccha.exe -r 0507ce4a', 'meccha --cwd "C:\\my code" -r 0507ce4a', 'meccha -r 0507ce4a --cwd "C:\\my code"', '/resume 0507ce4a']) assert.deepEqual(chatIdIn(line), { id: '0507ce4a', sure: true }, line);
  assert.deepEqual(chatIdIn('0507ce4a'), { id: '0507ce4a', sure: false });
  assert.deepEqual(chatIdIn(ID), { id: ID, sure: false });
  assert.deepEqual(chatIdIn('meccha -r my-own-name'), { id: 'my-own-name', sure: true });
});

test('anything else is a message', async () => {
  const { chatIdIn } = await load();
  for (const line of ['', 'what does meccha -r 0507ce4a do?', '/resume all', '/resume the parser', '/resume', 'deadbeefs', '0507ce4', '20261231 and more', 'meccha -r 0507ce4a\nand then?', 'use meccha -r', '#0507ce4a']) assert.equal(chatIdIn(line), null, line);
});

test('a beginning names a chat when no other begins so', async () => {
  const { idMeant } = await load();
  const ids = [ID, '0507ce4b-1', 'name'];
  assert.equal(idMeant('0507CE4A', ids), ID);
  assert.equal(idMeant('0507ce4', ids), null);
  assert.equal(idMeant('nam', ids), null);
  assert.equal(idMeant('name', ids), 'name');
});

test('the command for a terminal opens the same chat, from any folder', async () => {
  const { terminalCommand, chatIdIn } = await load();
  assert.equal(terminalCommand(ID, 'C:\\my code', { platform: 'win32' }), 'meccha -r 0507ce4a --cwd "C:\\my code"');
  assert.equal(terminalCommand(ID, "/home/robin/it's", { platform: 'linux', ids: [ID] }), "meccha -r 0507ce4a --cwd '/home/robin/it'\\''s'");
  assert.equal(terminalCommand(ID, '', { ids: ['0507ce4a-2'] }), `meccha -r ${ID}`);
  assert.deepEqual(chatIdIn(terminalCommand(ID, 'C:\\my code', { platform: 'win32' })), { id: '0507ce4a', sure: true });
});
