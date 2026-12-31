'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/settings/connection.js');
const saved = { ok: true, configured: true, protocol: 'openai', baseUrl: 'https://models.example.com/v1', model: 'big', smallModel: 'mini', auth: 'bearer', hasKey: true, keyEnv: null };

test('an address is made whole, or the error says what is wrong', async () => {
  const { readAddress } = await load();
  const good = {
    'localhost:11434/v1/': 'http://localhost:11434/v1',
    ' http://127.0.0.1:8080 ': 'http://127.0.0.1:8080',
    'api.example.com/v1': 'https://api.example.com/v1',
    'HTTPS://API.Example.com/v1': 'https://api.example.com/v1',
    'nas.local/v1': 'http://nas.local/v1',
    'http://[::1]:1234/v1': 'http://[::1]:1234/v1',
  };
  for (const [typed, url] of Object.entries(good)) assert.deepEqual(readAddress(typed), { url }, typed);
  for (const bad of ['', 'two words', 'ftp://x', 'http://', 'http:///v1', 'http://host:', 'http://host:99999', 'http://me:pw@host', 'http://host/v1?key=1']) {
    assert.ok(readAddress(bad).error, bad);
    assert.equal(readAddress(bad).url, undefined, bad);
  }
});

test('messages go where the CLI sends them', async () => {
  const { requestUrl } = await load();
  assert.equal(requestUrl('http://h/v1', 'openai'), 'http://h/v1/chat/completions');
  assert.equal(requestUrl('http://h', 'openai'), 'http://h/v1/chat/completions');
  assert.equal(requestUrl('http://h/v1/chat/completions', 'openai'), 'http://h/v1/chat/completions');
  assert.equal(requestUrl('https://api.anthropic.com', 'anthropic'), 'https://api.anthropic.com/v1/messages');
  assert.equal(requestUrl('http://h/v1', 'anthropic'), 'http://h/v1/messages');
  assert.equal(requestUrl('http://h/v1/messages', 'anthropic'), 'http://h/v1/messages');
});

test('nothing changed means nothing is saved', async () => {
  const { formFrom, formChange } = await load();
  assert.equal(formChange(formFrom(saved), saved), null);
  assert.equal(formChange(formFrom({ ...saved, hasKey: false, auth: 'none' }), { ...saved, hasKey: false, auth: 'none' }), null);
  const env = { ...saved, keyEnv: 'EXAMPLE_KEY', auth: 'x-api-key' };
  assert.equal(formChange(formFrom(env), env), null);
  assert.equal(formChange(formFrom({ ...saved, auth: null }), { ...saved, auth: null }), null);
});

test('only what changed is saved', async () => {
  const { formFrom, formChange } = await load();
  const form = formFrom(saved);
  assert.deepEqual(formChange({ ...form, model: ' other ' }, saved), { model: 'other' });
  assert.deepEqual(formChange({ ...form, small: '' }, saved), { smallModel: '' });
  assert.deepEqual(formChange({ ...form, keyMode: 'paste', key: ' secret ' }, saved), { apiKey: 'secret' });
  assert.deepEqual(formChange({ ...form, keyMode: 'none' }, saved), { auth: 'none' });
  assert.deepEqual(formChange({ ...form, keyMode: 'env', env: '$MY_KEY' }, saved), { apiKeyEnv: 'MY_KEY' });
  assert.deepEqual(formChange({ ...form, protocol: 'anthropic' }, saved), { protocol: 'anthropic', auth: 'x-api-key' });
});

test('a new server gets everything, and never the old model', async () => {
  const { PRESETS, formFrom, formChange, savedAfter } = await load();
  const ollama = PRESETS.find((p) => p.id === 'ollama');
  const form = { ...formFrom(saved), address: ollama.address, protocol: ollama.protocol, keyMode: 'none', model: '', small: '' };
  const change = formChange(form, saved);
  assert.deepEqual(change, { baseUrl: ollama.address, auth: 'none', model: 'default', smallModel: '' });
  const next = savedAfter(saved, change);
  assert.equal(next.hasKey, false);
  assert.equal(formChange(form, next), null);
  const first = formChange({ ...form, keyMode: 'paste', key: 'k' }, { ok: true, configured: false });
  assert.deepEqual(first, { baseUrl: ollama.address, protocol: 'openai', apiKey: 'k', auth: 'bearer' });
});

test('the key itself is not kept after saving', async () => {
  const { savedAfter } = await load();
  assert.ok(!JSON.stringify(savedAfter(saved, { apiKey: 'top-secret' })).includes('top-secret'));
});

test('a key belongs to its server', async () => {
  const { formFrom, formErrors } = await load();
  assert.deepEqual(formErrors(formFrom(saved), saved), {});
  assert.match(formErrors({ ...formFrom(saved), address: 'https://other.example.com' }, saved).key, /models\.example\.com/);
  assert.match(formErrors({ ...formFrom(saved), keyMode: 'env', env: 'sk-abc' }, saved).env, /key itself/);
  assert.ok(formErrors({ ...formFrom(saved), keyMode: 'env', env: 'MY KEY' }, saved).env);
  assert.ok(formErrors({ ...formFrom(saved), keyMode: 'paste', key: ' ' }, saved).key);
});

test('an unencrypted address is only fine on this computer', async () => {
  const { keyIsExposed } = await load();
  assert.equal(keyIsExposed('http://localhost:1234/v1'), false);
  assert.equal(keyIsExposed('http://192.168.1.4:1234/v1'), true);
  assert.equal(keyIsExposed('https://models.example.com'), false);
});

test('errors become something to do', async () => {
  const { explainProblem } = await load();
  const local = { address: 'http://localhost:11434/v1', model: 'big' };
  const far = { address: 'https://models.example.com/v1', model: 'big' };
  assert.match(explainProblem("Can't reach localhost:11434 (connection refused)", local).hint, /Start Ollama/);
  assert.equal(explainProblem('HTTP 401: invalid x-api-key', far).field, 'key');
  assert.equal(explainProblem('HTTP 404: model "big" not found, try pulling it first', local).field, 'model');
  assert.equal(explainProblem('HTTP 404: Not Found', far).field, 'address');
  assert.match(explainProblem('429 Too Many Requests', far).title, /too many/);
  assert.match(explainProblem('HTTP 503', far).title, /problem of its own/);
  assert.match(explainProblem('dns error: no such host is known', far).title, /No server named/);
  assert.equal(explainProblem('EXAMPLE_KEY is not set, no key', { ...far, env: 'EXAMPLE_KEY' }).field, 'env');
  assert.ok(explainProblem('', far).title);
});
