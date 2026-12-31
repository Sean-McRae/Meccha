'use strict';

const { base, sessions } = require('./fixtures.js');

const PAGES = ['general', 'appearance', 'model', 'permissions', 'work', 'computer', 'memory', 'capabilities', 'security', 'voice', 'keyboard', 'checkup', 'about'];
const SMALL = { '900': '900x700', '720': '720x520' };

const open = (page) => `window.__meccha.runAction('settings.open', ${JSON.stringify(page)}); 1`;
const settings = (name, page, extra = {}) => ({
  name: `settings-${name}`,
  state: base(extra.fields),
  sessions,
  ...extra,
  async run(tools) {
    await tools.js(open(page));
    await tools.wait(extra.settle || 450);
    if (extra.act) await extra.act(tools);
    else await tools.shot();
  },
});
const bottom = `document.querySelector('.settings-scroll').scrollTop = 1e5; 1`;
const press = (words) => `(() => { const b = [...document.querySelectorAll('dialog[open] button')].find((b) => b.offsetParent && b.textContent.trim() === ${JSON.stringify(words)}); if (!b) throw new Error('no button ' + ${JSON.stringify(words)}); b.click(); return 1; })()`;

const more = (name) => `(() => { const b = [...document.querySelectorAll('.known .icon-btn')].find((b) => b.getAttribute('aria-label').includes(${JSON.stringify(name)})); if (!b) throw new Error('no row ' + ${JSON.stringify(name)}); b.click(); return 1; })()`;
const item = (words) => `(() => { const b = [...document.querySelectorAll('.menu [role^="menuitem"]')].find((b) => b.textContent.trim() === ${JSON.stringify(words)}); if (!b) throw new Error('no entry ' + ${JSON.stringify(words)}); b.click(); return 1; })()`;

const answers = {
  none: { providerGet: { ok: true, configured: false, protocol: 'anthropic', baseUrl: 'https://api.anthropic.com', model: 'default', hasKey: false, keyEnv: null } },
  pasted: { providerGet: { ok: true, configured: true, protocol: 'openai', baseUrl: 'https://models.example.com/v1', model: 'sonata-large', smallModel: null, auth: 'bearer', hasKey: true, keyEnv: null } },
};
// The scene travels on a command line, which Windows ends at 32,000 characters.
const many = Array.from({ length: 120 }, (_, i) => ({ name: `${['review', 'release', 'import', 'chart', 'letter'][i % 5]}-${i + 1}`, description: i !== 2 ? 'Checks a change with care' : 'A longer description that goes on for a while, to see how a row looks when the words need more than one line and somebody wrote down every detail they could think of', builtin: i > 90 }));
const release = { current: '0.23.0', latest: '0.24.0', updateAvailable: true, versionIsNewer: true, htmlUrl: 'https://github.com/example/releases/tag/v0.24.0', asset: { name: 'Meccha-0.24.0-win-x64.exe' } };

module.exports = [
  ...PAGES.map((page) => settings(page, page, { async act({ js, wait, shot }) { await shot(); if (await js(`document.querySelector('.settings-scroll').scrollHeight > document.querySelector('.settings-scroll').clientHeight + 40`)) { await js(bottom); await wait(80); await shot('end'); } } })),
  ...Object.entries(SMALL).flatMap(([name, size]) => PAGES.map((page) => settings(`${name}-${page}`, page, { size }))),

  // ── What the program knows and does ──
  settings('memory-row', 'memory', { async act({ js, wait, shot, key }) {
    await js(more('Run the date tests'));
    await wait(150);
    await shot('menu');
    await js(item('Change'));
    await wait(250);
    await shot('change');
    await key('Escape');
    await wait(150);
    await js(more('Run the date tests'));
    await js(item('Forget'));
    await wait(500);
    await shot('forgot');
    await js(press('Read'));
    await wait(400);
    await shot('read');
  } }),
  settings('memory-search', 'memory', { async act({ js, wait, shot, type, key }) {
    await js(`document.querySelector('.known-search input').focus(); 1`);
    await type('dates');
    await key('Return');
    await wait(300);
    await shot();
  } }),
  settings('memory-folds', 'memory', { fields: { activeChat: { 'C:\\code\\atlas': 'c1' } }, async act({ js, wait, shot }) {
    await js(`document.querySelectorAll('.fold').forEach((f) => { f.open = true; }); 1`);
    await wait(500);
    await js(`document.querySelector('.fold').scrollIntoView({ block: 'start' }); 1`);
    await shot();
    await js(bottom);
    await shot('end');
  } }),
  settings('memory-empty', 'memory', { commands: { '/memory': { markdown: 'Nothing is remembered yet.', data: { kind: 'memory', items: [] } } } }),
  settings('memory-many', 'memory', { commands: { '/memory': { markdown: '', data: { kind: 'memory', items: Array.from({ length: 60 }, (_, i) => ({ id: `m${i}`, section: i < 40 ? 'Noted while working' : 'What worked', text: i % 7 ? `Note ${i + 1} about the importer` : 'A long note that goes on and on because whoever wrote it wanted to be sure that nothing about the importer, its dates, its files and its owners was ever left out', about: 'yesterday', actions: [{ label: 'Read', line: `/memory read m${i}` }] })) } } } }),
  settings('memory-nomodel', 'memory', { answers: { liveCommand: { error: 'No model is connected yet. Connect one.', failure: { title: 'No model is connected yet', detail: 'Meccha needs a model.', action: 'settings.open' } } } }),
  settings('memory-crash', 'memory', { commands: { '/memory': { markdown: '✗ **The memory folder cannot be read** · access denied', ok: false } } }),
  settings('work-speed', 'work', { async act({ js, wait, shot }) {
    await js(`document.querySelector('.fold').open = true; 1`);
    await wait(400);
    await js(press('Measure'));
    await wait(1200);
    await js(bottom);
    await shot();
  } }),
  settings('computer-turns', 'computer', { async act({ js, wait, shot }) {
    await js(`[...document.querySelectorAll('.choice input')].find((i) => i.value === 'when I am idle').click(); 1`);
    await js(`document.querySelector('.settings-page .switch').click(); 1`);
    await wait(400);
    await shot();
  } }),
  settings('computer-kept', 'computer', { async act({ js, wait, shot }) {
    const said = async (what, expr) => { if (!(await js(expr))) await js(`console.error(${JSON.stringify(`expected: ${what}`)})`); };
    await js(`window.__meccha.runAction('settings.open', 'computer', 'kept-pictures'); 1`);
    await wait(500);
    await shot();
    await js(press('Delete all'));
    await wait(200);
    await shot('asks');
    await said('Enter alone deletes nothing', `document.activeElement.textContent === 'Cancel'`);
    await js(press('Delete pictures'));
    await wait(700);
    await said('what stays is said', `document.querySelector('.settings-page').textContent.includes('12 stay because a report shows them')`);
    await shot('deleted');
  } }),
  settings('permissions-hold', 'permissions', { async act({ js, wait, shot }) {
    await js(`window.__meccha.runAction('settings.open', 'permissions', 'hold-back'); 1`);
    await wait(500);
    await shot();
  } }),
  settings('computer-old', 'computer', { commands: { '/config': { markdown: '', data: { kind: 'config', settings: [] } } } }),
  settings('work-old', 'work', { commands: { '/config': { markdown: 'This version of the Meccha program can do this only in a terminal. Update it to have it here.', ok: false } } }),
  settings('plugins', 'capabilities', { async act({ js, wait, shot, type, key }) {
    await js(press('Plugins'));
    await wait(400);
    await shot();
    await js(`document.querySelector('.with-act input').focus(); 1`);
    await type('maps');
    await key('Return');
    await wait(400);
    await shot('found');
    await js(press('Install'));
    await wait(300);
    await shot('sure');
    await js(press('Cancel'));
    await js(`document.querySelector('.fold').open = true; 1`);
    await wait(300);
    await js(bottom);
    await shot('markets');
  } }),
  settings('plugins-asks', 'capabilities', {
    commands: { '/plugins add': { markdown: '✓ **Installed map-maker** · 1 skill, 1 tool server', ask: { kind: 'question', title: 'map-maker starts programs on this computer by itself', text: 'node C:\\Users\\Robin\\map-maker\\server.js', questions: [{ header: 'Plugin', question: 'Install it?', other: false, options: [{ label: 'Install', description: 'It may start these.' }, { label: 'Leave it', description: 'Nothing is installed.', closes: true }] }] } } },
    async act({ js, wait, shot }) {
      await js(press('Plugins'));
      await wait(300);
      await js(press('Find'));
      await wait(300);
      await js(press('Install'));
      await wait(250);
      await js(`[...document.querySelectorAll('dialog:last-of-type .btn.primary')].pop().click(); 1`);
      await wait(400);
      await shot();
      const ways = await js(`[...document.querySelectorAll('dialog.set-ask button')].filter((b) => b.offsetParent).map((b) => b.textContent.trim() || b.getAttribute('aria-label')).join()`);
      if (!ways.endsWith('Cancel,Install')) throw new Error(`One way out: ${ways}`);
      await js(`document.querySelector('dialog.set-ask .btn.primary').click(); 1`);
      await wait(600);
      await shot('done');
    },
  }),
  settings('permission-asks', 'capabilities', {
    commands: { '/plugins add': { markdown: '✓ **Installed map-maker**', ask: { kind: 'permission', tool: 'Bash', title: 'Run a command', input: { command: 'npm install map-maker' }, warnings: ['Runs outside the sandbox: it can change any file and use the network', 'Your rule Bash(npm install:*) asks every time'], reason: 'ask rule `Bash(npm install:*)`' } } },
    async act({ js, wait, shot }) {
      await js(press('Plugins'));
      await wait(300);
      await js(press('Find'));
      await wait(300);
      await js(press('Install'));
      await wait(250);
      await js(`[...document.querySelectorAll('dialog:last-of-type .btn.primary')].pop().click(); 1`);
      await wait(400);
      if (await js(`document.querySelectorAll('dialog.set-ask .ask-warnings li').length`) !== 1) throw new Error('One warning, and the rule beside it');
      await shot();
    },
  }),
  settings('hooks', 'capabilities', { async act({ js, wait, shot }) { await js(press('Hooks')); await wait(350); await shot(); } }),
  settings('security-restricted', 'security', {
    trust: 'restricted',
    commands: { '/security trust': { markdown: '✓ **Trusted this folder** · its own setup loads from the next session', ask: { kind: 'question', title: 'Trust this folder?', text: 'It brings its own setup, which can act without asking you:\n\nruns npm test at the end of every turn\nstarts the tool server issues', questions: [{ header: '', question: '', other: false, options: [{ label: 'Open without it', description: 'Nothing above takes effect', closes: true }, { label: 'Trust it', description: 'Asks again when these files change' }] }] } } },
    async act({ js, wait, shot }) {
      await shot();
      await js(press('See what it brings'));
      await wait(350);
      await shot('ask');
    },
  }),
  settings('security-left-out', 'security', {
    commands: {
      '/security settings': { markdown: '✓ Taken · it counts from the next session', ask: { kind: 'question', title: 'New in your settings', text: 'These did not come in through Meccha. You may have written them, or a program or an agent did.\n\nstarts the tool server issues\nallows Bash(npm test)', questions: [{ header: '', question: '', other: false, options: [{ label: 'Leave them out', description: 'They stay in the file and do nothing; /security settings brings them up again' }, { label: 'Take them', description: 'If you wrote them yourself, or want them' }] }] } },
      '/security': { markdown: '', data: { kind: 'security', facts: [{ name: 'folder', value: 'trusted' }, { name: 'your settings', value: '2 left out, not set by you in Meccha · /security settings' }, { name: 'secrets', value: 'none found' }], sources: [], hosts: [], secrets: 0, restricted: [] } },
    },
    async act({ js, wait, shot }) {
      await shot();
      await js(press('See what it is'));
      await wait(350);
      await shot('ask');
    },
  }),
  settings('security-forget', 'security', { async act({ js, wait, shot }) { await js(press('Delete all sign-ins')); await wait(300); await shot(); } }),
  settings('security-changed', 'security', { answers: { auditLog: { ok: true, whole: false, problem: 'line 212 of 2026-03.jsonl does not follow from the one before', events: [] }, folderTrusted: { ok: true, folders: [] } }, async act({ js, wait, shot }) { await js(bottom); await wait(80); await shot(); } }),
  settings('checkup-bad', 'checkup', { answers: { checkUp: { ok: true, well: false, version: '0.23.0', server: { ok: false, address: 'http://127.0.0.1:8080/v1', models: 0, error: 'network error: error sending request for url (http://127.0.0.1:8080/v1/models): Connection refused (os error 10061)' }, model: { name: 'etude-code-32b', listed: true }, chat: { ok: null }, tools: { ok: false }, connectors: { ok: true, count: 0, servers: [] }, counts: { skills: 3, helpers: 10, commands: 0, instructions: 0 }, warnings: ['Restricted folder: its hooks and skills are ignored until you trust it · meccha trust'] } } }),
  settings('voice-language', 'voice', { async act({ js, wait, shot }) { await js(press('Choose')); await wait(400); await shot(); } }),

  // With one column the pages are a page of their own: there and back by keyboard, and the search leads to its hit.
  settings('one-column', 'general', { size: '480x620', async act({ js, wait, shot, type, key, win, zoom }) {
    win.setContentSize(Math.round(480 * zoom), Math.round(620 * zoom));
    await wait(200);
    await js(`document.querySelector('.settings-main h2').focus(); 1`);
    const must = async (test, words) => { if (!(await js(test))) throw new Error(words); };
    await must(`document.activeElement.matches('.settings-main h2') && !document.querySelector('.settings-side').offsetWidth`, 'The page should have the room to itself');
    await shot();
    await js(`document.querySelector('.settings-list').focus(); 1`);
    await key('Space');
    await wait(80);
    await must(`document.activeElement.dataset.page === 'general' && !document.querySelector('.settings-main').offsetWidth`, 'The list should come in the place of the page');
    await shot('list');
    await key('Down');
    await wait(80);
    await must(`document.activeElement.dataset.page === 'appearance' && !!document.querySelector('.settings-side').offsetWidth`, 'The arrow keys should stay in the list');
    await key('Space');
    await wait(80);
    await must(`document.activeElement.matches('.settings-main h2') && document.activeElement.textContent === 'Appearance'`, 'The chosen page should open');
    await js(`document.querySelector('.settings-list').click(); document.querySelector('.settings-side input').focus(); 1`);
    await type('size');
    await js(`document.querySelector('.nav-item.hit').click(); 1`);
    await wait(250);
    await must(`!document.querySelector('.settings-side').offsetWidth && !!document.activeElement.closest('[data-setting="textSize"]')`, 'A hit should lead to its setting');
    await shot('found');
  } }),
  settings('search', 'general', { async act({ js, shot, type, key, wait }) {
    await js(`document.querySelector('.settings-side input').focus(); 1`);
    await type('size');
    await shot();
    await key('Return');
    await wait(250);
    await shot('found');
    await js(`document.querySelector('.settings-side input').select(); 1`);
    await type('nothing like this');
    await shot('none');
  } }),
  settings('focus', 'general', { async act({ js, wait, shot, key }) {
    // With one column the arrow back stands where the list was.
    if (await js(`!!document.querySelector('.settings-nav').offsetWidth`)) await key('Down');
    else await js(`window.__meccha.runAction('settings.open', 'appearance'); document.querySelector('.settings-list').focus(); 1`);
    await wait(300);
    await shot('nav');
    await key('Tab');
    await key('Tab');
    await wait(200);
    if (!(await js(`document.activeElement.name.startsWith('theme')`))) throw new Error('Tab goes from the list past Close to the page');
    await shot('theme');
    await js(`document.querySelector('.segmented [aria-checked=true]').focus(); 1`);
    await key('Right');
    await shot('control');
    await js(`window.__meccha.runAction('settings.open', 'permissions'); 1`);
    await js(`document.querySelector('.choice input:checked').focus(); 1`);
    await key('Down');
    await shot('choice');
    await key('Escape');
    await wait(150);
    if (await js(`!!document.querySelector('dialog[open]')`)) throw new Error('Esc did not close Settings');
  } }),
  settings('model-none', 'model', { answers: answers.none }),
  settings('model-key', 'model', { answers: { ...answers.pasted, providerTest: { ok: false, model: 'sonata-large', ms: 180, checks: [{ name: 'Server answers', ok: true }, { name: 'Key accepted', ok: false }], error: 'HTTP 401 Unauthorized: {"error":{"message":"Incorrect API key provided","type":"invalid_request_error"}}' } }, async act({ js, shot, wait, waitFor }) {
    await shot();
    await js(press('Test connection'));
    await wait(250);
    await shot('testing');
    await waitFor(`!!document.querySelector('.form-problem')`);
    await js(`document.querySelector('.form-problem details').open = true; 1`);
    await wait(200);
    await shot('refused');
  } }),
  settings('model-variable', 'model', { answers: { providerGet: { ok: true, configured: true, protocol: 'openai', baseUrl: 'https://openrouter.ai/api/v1', model: 'sonata-large', smallModel: '', auth: 'bearer', hasKey: false, keyEnv: 'OPENROUTER_API_KEY' } }, async act({ js, shot }) { await js(`document.querySelector('.set-lead').scrollIntoView(); document.querySelector('.settings-scroll').scrollTop = 200; 1`); await shot(); } }),
  settings('model-pass', 'model', { async act({ js, shot, wait, waitFor }) {
    await js(press('Test connection'));
    await waitFor(`!!document.querySelector('.form-success')`);
    await wait(150);
    await shot();
  } }),
  settings('model-move', 'model', { answers: { ...answers.pasted }, async act({ js, shot, wait, waitFor, click }) {
    await click('.preset[data-preset="ollama"]');
    await js(`document.querySelector('.replaces').scrollIntoView({ block: 'center' }); 1`);
    await shot('ollama');
    await js(press('Test and save'));
    await waitFor(`!!document.querySelector('.menu')`);
    await wait(250);
    await shot('choose');
    await js(`document.querySelectorAll('.menu .menu-item')[3].click(); 1`);
    await waitFor(`!!document.querySelector('.form-success')`);
    await wait(150);
    await shot('done');
  } }),
  settings('model-errors', 'model', { answers: { ...answers.pasted, providerSet: { ok: false, error: 'The configuration file could not be written: access is denied.' } }, async act({ js, shot, wait, waitFor, click, type }) {
    await click('.preset[data-preset="openrouter"]');
    await shot('known');
    await js(press('Test and save'));
    await wait(200);
    await shot('missing-key');
    await click('.more-button');
    await shot('all');
    await js(press('In an environment variable'));
    await js(`document.querySelector('[id$="-env"]').select(); 1`);
    await type('sk-or-v1-0000000000');
    await js(press('Test and save'));
    await wait(150);
    await shot('key-as-variable');
    await js(`document.querySelector('[id$="-address"]').select(); 1`);
    await type('http://10.0.0.5:99999/v1');
    await js(press('Test and save'));
    await wait(150);
    await shot('address');
    await js(`document.querySelector('[id$="-address"]').select(); 1`);
    await type('http://10.0.0.5:8000/v1');
    await js(`document.querySelector('[id$="-env"]').select(); 1`);
    await type('ROUTER_KEY');
    await js(`document.querySelector('[id$="-model"]').select(); 1`);
    await type('sonata-large');
    await shot('unencrypted');
    await js(press('Test and save'));
    await waitFor(`!!document.querySelector('.form-problem')`);
    await shot('not-saved');
  } }),
  settings('model-other', 'model', { async act({ js, shot, wait, click }) {
    await shot();
    await click('.preset[data-preset="lmstudio"]');
    await wait(150);
    await shot('known');
    await click('.preset:not([data-preset])');
    await wait(150);
    if (!(await js(`document.activeElement.id.endsWith('-address')`))) throw new Error('Another server goes to the address');
    await shot('back');
    await js(`document.querySelector('[id$="-model"]').focus(); document.querySelector('.provider-form').requestSubmit(); 1`);
    await wait(60);
    if (!(await js(`document.activeElement.id.endsWith('-model') && document.activeElement.readOnly`))) throw new Error('The test took the focus away');
  } }),
  settings('model-own-fails', 'model', { answers: { ...answers.none, modelsList: { ok: true, models: [{ id: 'sonata-large' }] }, providerTest: { ok: false, checks: [{ name: 'Server answers', ok: true }], error: 'HTTP 404: not found' } }, async act({ js, shot, wait, waitFor, click, type }) {
    await click('.preset:not([data-preset])');
    await type('http://10.0.0.5:8000');
    await shot();
    const seen = (await js(`[...document.querySelectorAll('.form-rest .set-label')].filter((l) => l.offsetParent).map((l) => l.textContent).join()`));
    if (seen !== 'Address,Key,Model') throw new Error(`Address, key and model first, the rest under More: ${seen}`);
    await js(`document.querySelector('.provider-form').requestSubmit(); 1`);
    await waitFor(`!!document.querySelector('.form-problem')`);
    await wait(200);
    if (!(await js(`document.querySelector('.more-button').getAttribute('aria-expanded') === 'true'`))) throw new Error('What the test failed on is not in sight');
    await shot('opened');
  } }),
  settings('model-override', 'model', { fields: { model: 'etude-code-32b', effort: 'high' }, async act({ js, shot, click, wait }) { await shot(); await js(bottom); await click('.set-select'); await wait(250); await shot('effort'); } }),
  settings('model-unreadable', 'model', { answers: { providerGet: { ok: false, error: 'config.json is not valid JSON: expected a comma at line 7.' } } }),
  settings('permissions-full', 'permissions', { fields: { permissionMode: 'bypassPermissions' }, async act({ shot, hover }) { await hover('.choice'); await shot(); } }),
  settings('permissions-sandbox', 'permissions', { fields: { permissionMode: 'sandbox' } }),
  settings('voice-model', 'voice', { answers: { voiceStatus: { ready: false, state: 'needs_model', microphone: 'gone', microphones: [{ id: 'm1', name: 'Headset microphone with a remarkably long name, USB', default: true, muted: true }], offer: { name: 'Speech model, small', credit: 'Example Lab', bytes: 482e6, host: 'models.example.com', folder: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\voice' } } }, async act({ js, shot, wait, waitFor, click }) {
    await shot();
    await click('.set-select');
    await wait(250);
    await shot('microphones');
    await js(`window.__meccha.closeMenu(); 1`);
    await js(press('Download'));
    await waitFor(`document.querySelector('.progress-block') && +document.querySelector('.progress-block').getAttribute('aria-valuenow') >= 30`);
    await shot('downloading');
    await js(press('Cancel'));
    await waitFor(`[...document.querySelectorAll('dialog[open] button')].some((b) => b.textContent.trim() === 'Download')`);
    await shot('cancelled');
  } }),
  settings('voice-none', 'voice', { answers: { voiceStatus: { ready: false, state: 'unavailable', microphones: [], error: { message: 'No sound system was found.', fix: 'Start PulseAudio or PipeWire, then check again.' } } } }),
  settings('cap-many', 'capabilities', { answers: { skillsList: { ok: true, items: many } }, async act({ js, shot, type }) {
    await shot();
    await js(`document.querySelector('.settings-main input[type=search]').focus(); 1`);
    await type('chart-1');
    await shot('filtered');
    await type('xyz');
    await shot('nothing');
  } }),
  settings('cap-connectors', 'capabilities', { answers: { connectorsList: { ok: true, items: [{ name: 'issues', status: 'connected', tools: 14, detail: '' }, { name: 'design', status: 'error', tools: 0, detail: 'The server closed the connection before it said anything. It was started with: design-server --stdio' }, { name: 'calendar', status: 'off', tools: 0, detail: '' }] } }, async act({ js, shot, wait }) { await js(press('Connectors')); await wait(200); await shot(); } }),
  settings('cap-empty', 'capabilities', { answers: { connectorsList: { ok: true, items: [] }, skillsList: { ok: false, error: 'meccha exited with code 1: settings.json: unknown field `skilz` at line 3' } }, async act({ js, shot, wait }) { await shot('error'); await js(press('Connectors')); await wait(200); await shot(); } }),
  settings('about-data', 'about', { answers: { info: { appVersion: '0.23.0', cliVersion: '0.22.5', platform: 'win32', arch: 'x64', binary: '', binaryFound: true, home: 'C:\\Users\\Robin', cwd: 'C:\\code\\atlas', pty: true, isPackaged: true, userData: 'C:\\Users\\Robin\\AppData\\Roaming\\Meccha' } }, async act({ js, wait, shot }) { await js(press('Copy')); await wait(150); await shot(); } }),
  settings('update', 'about', { answers: { updateCheck: release }, speed: 0.6, async act({ js, shot, wait, waitFor }) {
    await waitFor(`document.querySelector('.update-line').textContent.includes('is out')`);
    await shot('available');
    await js(press('Download'));
    await waitFor(`parseInt((document.querySelector('.update-percent') || {}).textContent) >= 40`);
    await shot('downloading');
    await waitFor(`document.querySelector('.update-line').textContent.includes('is ready')`);
    await shot('ready');
  } }),
  settings('update-error', 'about', { answers: { updateCheck: { error: 'getaddrinfo ENOTFOUND api.github.com' } } }),
  { name: 'settings-update-toast', state: base(), sessions, async run({ js, wait, shot }) { await wait(1500); await js(`window.__meccha.runAction('update.next'); 1`); await wait(400); await shot(); } },
];
