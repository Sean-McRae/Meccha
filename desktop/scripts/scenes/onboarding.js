'use strict';

const { base, HOME } = require('./fixtures.js');

const fresh = { version: 2, workspaces: [], activeWorkspace: null, chats: {}, activeChat: {}, permissionMode: 'acceptEdits', prefs: { onboarded: false } };
const none = { providerGet: { ok: true, configured: false, protocol: 'anthropic', baseUrl: 'https://api.anthropic.com', model: 'default', hasKey: false, keyEnv: null } };
const press = (words) => `(() => { const b = [...document.querySelectorAll('dialog[open] button')].find((b) => b.offsetParent && b.textContent.trim() === ${JSON.stringify(words)}); if (!b) throw new Error('no button ' + ${JSON.stringify(words)}); b.click(); return 1; })()`;
const first = (name, extra) => ({ name: `first-${name}`, state: fresh, answers: none, prefs: { onboarded: false }, ...extra });

async function walk({ js, wait, waitFor, shot, click }) {
  await wait(500);
  await shot('1-welcome');
  await js(press('Get started'));
  await wait(350);
  await shot('2-connect');
  if (await js(`document.querySelectorAll('.preset[aria-pressed="true"]').length`)) throw new Error('nothing is chosen yet, and one looks chosen');
  await click('.preset[data-preset="ollama"]');
  await wait(300);
  await shot('3-ollama');
  await js(press('Connect'));
  await waitFor(`!!document.querySelector('.menu')`);
  await wait(250);
  await shot('4-models');
  await js(`document.querySelector('.menu .menu-item').click(); 1`);
  await wait(200);
  await shot('5-testing');
  await waitFor(`!!document.querySelector('.form-success')`);
  await wait(200);
  await shot('6-connected');
  await js(press('Continue'));
  await wait(350);
  await shot('7-folder');
  await js(press('Choose a folder'));
  await wait(200);
  await shot('8-chosen');
  await js(press('Continue'));
  await wait(350);
  await shot('9-permissions');
  await js(press('Start working'));
  await wait(400);
  if (!(await js(`document.activeElement.id === 'input'`))) throw new Error('the message box does not have the focus');
  await shot('home');
}

/** Somebody without a model yet: the program is there but empty, or is not there at all. */
const without = (name, answers, words) => first(name, { answers: { ...none, ...answers }, async run({ js, wait, waitFor, shot, click }) {
  await wait(300);
  await js(press('Get started'));
  await wait(200);
  await click('.preset[data-preset="ollama"]');
  await wait(200);
  if (!(await js(`[...document.querySelectorAll('.get-it .link')].some((b) => b.offsetParent && b.textContent === 'Get Ollama')`))) throw new Error('nowhere to get the program from');
  await js(press('Connect'));
  await waitFor(`document.querySelector('.provider-form').textContent.includes(${JSON.stringify(words)})`);
  await wait(200);
  await shot();
} });

module.exports = [
  first('run', { run: walk }),
  first('run-900', { size: '900x700', run: walk }),
  first('run-720', { size: '720x520', run: walk }),
  first('hosted', { answers: { ...none, providerTest: { ok: false, checks: [], error: "Can't reach api.anthropic.com (connection refused)" }, modelsList: { ok: false, error: 'HTTP 401: invalid x-api-key' } }, async run({ js, wait, waitFor, shot, click, type }) {
    await wait(300);
    await js(press('Get started'));
    await wait(200);
    await click('.preset[data-preset="anthropic"]');
    await wait(300);
    await shot('key');
    await js(press('Connect'));
    await wait(150);
    await shot('no-key');
    await type('sk-example');
    await js(press('Connect'));
    await waitFor(`!!document.querySelector('.form-problem')`);
    await wait(150);
    await shot('refused');
    await js(press('Save anyway'));
    await waitFor(`!!document.querySelector('.form-success')`);
    await wait(150);
    await shot('saved-anyway');
  } }),
  without('local-empty', { modelsList: { ok: true, models: [] } }, 'has no model yet'),
  without('local-off', { modelsList: { ok: false, error: "Can't reach localhost:11434 (connection refused)" } }, 'Start Ollama'),
  first('connected', { answers: {}, async run({ js, wait, shot }) { await wait(600); await shot(); await js(press('Get started')); await wait(350); await shot('folder'); } }),
  first('later', { async run({ wait, key, shot }) { await wait(300); await key('Escape'); await wait(400); await shot(); } }),
  { name: 'first-missing', state: base(), answers: { info: { appVersion: '0.23.0', cliVersion: null, platform: 'win32', arch: 'x64', binary: 'C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe', binaryFound: false, home: HOME, cwd: HOME, pty: true, ptyError: null, isPackaged: true, userName: 'Robin' } }, async run({ js, wait, shot }) { await wait(600); await shot(); await js(press('Look again')); await wait(200); await shot('still'); } },
  { name: 'first-missing-720', size: '720x520', state: base(), answers: { info: { appVersion: '0.23.0', cliVersion: null, platform: 'win32', arch: 'x64', binary: 'C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe', binaryFound: false, home: HOME, cwd: HOME, pty: true, ptyError: null, isPackaged: true, userName: 'Robin' } }, async run({ wait, shot }) { await wait(600); await shot(); } },
];
