'use strict';

const { test } = require('node:test');
const assert = require('node:assert');

const refused = 'the provider refused the request (check the API key and auth settings)';

test('each failure says what it is and what to do', async () => {
  const { explainFailure } = await import('../renderer/js/chat/failures.js');
  const cases = [
    [`Provider error: ${refused}: HTTP 401: {"error":{"message":"bad key"}}`, 'The key was refused', 'settings.open'],
    [`Provider error: ${refused}: HTTP 401: {"error":{"message":"x-api-key header is required"}}`, 'This server needs a key', 'settings.open'],
    [`${refused}: HTTP 403: {"error":{"message":"not your model"}}`, 'The server refused access', 'settings.open'],
    ['HTTP 402 Payment Required: insufficient credits', 'The account has no credit left', undefined],
    ['the provider does not know this (check the model name and base URL): HTTP 404: {"error":{"message":"model \\"x\\" not found"}}', 'The model was not found', 'model.pick'],
    ['HTTP 404: <html>', 'The address does not fit', 'settings.open'],
    ["the prompt does not fit the model's context window (210000 tokens)", 'This is too much for the model at once', 'chat.new'],
    ['gave up after 3s of retries: network error: error sending request for url (http://127.0.0.1:1234/v1/messages): Connection refused (os error 10061)', 'The model server is not answering', 'settings.open'],
    ['gave up after 3s of retries: network error: error sending request for url (https://models.example.com/v1): No such host is known', 'The model server cannot be found', 'settings.open'],
    ['gave up after 600s of retries: HTTP 429: {"error":{"message":"slow down"}}', 'The model server is busy', undefined],
    ['gave up after 600s of retries: HTTP 500: {}', 'The model server has a problem', undefined],
    ["✗ Session 'abc' was not found", 'Meccha no longer remembers this chat', undefined],
    ['Meccha is at work in this conversation in another window or terminal. Send this again when it is done there, or stop it there first. To go on beside it, begin a copy: --fork-session.', 'This chat is at work elsewhere', { id: 'chat.copy', label: 'Go on in a copy' }],
    ['the folder does not exist: C:\\code\\gone', 'This folder is no longer there', 'folder.open'],
    ['Working directory does not exist: C:\\code\\gone', 'This folder is no longer there', 'folder.open'],
    ['✗ Parsing config C:\\x\\config.json (expected JSON)', "Meccha's configuration file is damaged", 'settings.open'],
  ];
  for (const [raw, title, action] of cases) {
    const got = explainFailure(raw);
    assert.strictEqual(got.title, title, raw);
    assert.deepStrictEqual(got.action, action, raw);
    assert.ok(got.detail.length > 20 && !/undefined/.test(got.detail), got.detail);
  }
  assert.match(explainFailure(cases[7][0]).detail, /Nothing is running at http:\/\/127\.0\.0\.1:1234\. Start your model server/);
});

test('only the reason counts, not what the reply had said before', async () => {
  const { explainFailure, reasonOf } = await import('../renderer/js/chat/failures.js');
  const text = 'I looked into the connection refused error.\n\n[Provider error: HTTP 500: {}]';
  assert.strictEqual(reasonOf(text), 'Provider error: HTTP 500: {}');
  assert.strictEqual(explainFailure(text).title, 'The model server has a problem');
  assert.deepStrictEqual(explainFailure(''), { title: 'The reply ended early', detail: 'Meccha stopped without saying why. Try again.', raw: '' });
});
