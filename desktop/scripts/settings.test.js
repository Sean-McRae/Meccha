'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

test('the search finds settings by other words too', async () => {
  const { findSettings } = await import('../renderer/js/settings/find.js');
  const pages = [
    { id: 'appearance', title: 'Appearance', entries: [{ id: 'theme', label: 'Theme', words: 'dark light' }, { id: 'textSize', label: 'Text size', words: 'font' }, { id: 'terminal', label: 'Terminal text size', words: 'font' }] },
    { id: 'model', title: 'Model', entries: [{ id: 'model', label: 'Model', words: 'name' }, { id: 'key', label: 'Key', words: 'token' }] },
  ];
  assert.deepEqual(findSettings('dark', pages).map((h) => h.id), ['theme']);
  assert.deepEqual(findSettings('text', pages).map((h) => h.id), ['textSize', 'terminal']);
  assert.deepEqual(findSettings('model token', pages).map((h) => h.id), ['key']);
  assert.equal(findSettings('model', pages).filter((h) => h.label === 'Model').length, 1);
  assert.deepEqual(findSettings('  ', pages), []);
  assert.deepEqual(findSettings('zebra', pages), []);
});

test('diagnostics hold versions, and nothing about the person', async () => {
  const { diagnostics } = await import('../renderer/js/settings/diagnostics.js');
  const info = { appVersion: '1.2.3', cliVersion: '1.2.3', platform: 'win32', arch: 'x64', binary: 'C:\\Users\\Robin\\meccha.exe', home: 'C:\\Users\\Robin', cwd: 'C:\\code\\atlas', userName: 'Robin', pty: false, ptyError: 'C:\\Users\\Robin\\pty.node missing', isPackaged: true };
  const text = diagnostics(info, { status: 'current', theme: 'dark', userAgent: 'Mozilla/5.0 Chrome/140.1.2 Electron/45.8.2', provider: { configured: true, protocol: 'openai', baseUrl: 'https://private.example.com', model: 'secret-model', keyEnv: 'MY_KEY', configPath: 'C:\\Users\\Robin\\config.json' } });
  assert.match(text, /Meccha: 1\.2\.3/);
  assert.match(text, /System: Windows x64/);
  assert.match(text, /Electron: 45\.8\.2/);
  for (const private_ of ['Robin', 'C:\\', 'atlas', 'private.example', 'secret-model', 'MY_KEY']) assert.ok(!text.includes(private_), private_);
});
