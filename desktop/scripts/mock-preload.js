'use strict';

// window.meccha without a CLI: canned answers and a scripted reply, so the
// interface can be looked at and driven with no model, no key and no files
// touched. Used by scripts/shots.js. Keep it in step with preload.js.

const { contextBridge, ipcRenderer } = require('electron');
const fs = require('node:fs');
const path = require('node:path');

const arg = (name) => (process.argv.find((a) => a.startsWith(`--${name}=`)) || '').slice(name.length + 3);
const scene = JSON.parse(Buffer.from(arg('scene') || 'e30=', 'base64').toString('utf8'));
const platform = arg('mock-platform') || process.platform;
const state = scene.state === undefined ? null : scene.state;

const listeners = {};
const on = (name) => (cb) => {
  (listeners[name] = listeners[name] || new Set()).add(cb);
  return () => listeners[name].delete(cb);
};
const fire = (name, payload) => (listeners[name] || []).forEach((cb) => cb(payload));
const later = (value, ms = 20) => new Promise((resolve) => setTimeout(() => resolve(value), ms));
const answer = (name, value) => async () => later(scene.answers && name in scene.answers ? scene.answers[name] : value);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// ── A scripted reply ─────────────────────────────────────────────────────
const running = new Map();
const speed = Number(scene.speed || 1);
let downloading = false; // the speech model

async function play(id, script, sessionId) {
  const run = { stopped: false };
  running.set(id, run);
  const send = (...events) => fire('chat:event', { id, events });
  send({ type: 'system', subtype: 'init', session_id: sessionId || 'mock-0001', model: 'sonata-large', cwd: 'C:\\code\\atlas', tools: [], permissionMode: 'acceptEdits' });
  const started = Date.now();
  let denials = [];
  let error = null;
  for (const step of script) {
    if (run.stopped) break;
    if (step.wait) await wait(step.wait / speed);
    if (step.think || step.text) {
      const kind = step.think ? 'thinking' : 'text';
      const full = step.think || step.text;
      for (const piece of full.match(/[\s\S]{1,9}/g) || []) {
        if (run.stopped) break;
        send({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: `${kind}_delta`, [kind]: piece } } });
        await wait(18 / speed);
      }
      if (run.stopped) break;
      send({ type: 'assistant', message: { content: [{ type: kind, [kind]: full }] } });
    }
    if (step.tools) {
      const uses = step.tools.map((t, i) => ({ type: 'tool_use', id: `${id}-${script.indexOf(step)}-${i}`, name: t.name, input: t.input || {} }));
      send({ type: 'assistant', message: { content: uses } });
      for (let i = 0; i < uses.length; i += 1) {
        const t = step.tools[i];
        await wait((t.ms || 500) / speed);
        if (run.stopped) break;
        if (t.denied) denials.push({ tool_name: t.name, tool_use_id: uses[i].id, tool_input: t.input || {}, reason: t.denied });
        send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: uses[i].id, content: t.result || '', is_error: !!(t.error || t.denied) }] } });
      }
    }
    if (step.system) send({ type: 'system', ...step.system });
    if (step.stderr) fire('chat:stderr', { id, line: step.stderr });
    if (step.fail) error = step.fail;
  }
  if (!run.stopped) {
    send({ type: 'result', subtype: error ? 'error_during_execution' : 'success', is_error: !!error, result: error || '', duration_ms: Date.now() - started, num_turns: 3, usage: { input_tokens: 18211, output_tokens: 920 }, total_cost_usd: 0.021, permission_denials: denials });
  }
  running.delete(id);
  fire('chat:done', { id, code: run.stopped ? null : error ? 1 : 0, signal: run.stopped ? 'SIGTERM' : null });
}

const defaultScript = [
  { think: 'The person wants the date bug fixed. I should look at how dates are read first, then the test.', wait: 300 },
  { text: "I'll look at how dates are parsed, then reproduce the failure." },
  {
    tools: [
      { name: 'Grep', input: { pattern: 'parseDate', path: 'src' }, result: 'src/dates.ts:12: export function parseDate(text: string)\nsrc/import.ts:41: const when = parseDate(row.date)' },
      { name: 'Read', input: { file_path: 'C:\\code\\atlas\\src\\dates.ts' }, result: '    10\t// Dates from the importer\n    11\t\n    12\texport function parseDate(text: string) {\n    13\t  return new Date(text);\n    14\t}' },
    ],
  },
  { tools: [{ name: 'Bash', input: { command: 'npm test -- dates', description: 'Run the date tests' }, result: 'FAIL tests/dates.test.ts\n  × reads a plain date as local time\n\nTests: 1 failed, 11 passed', error: true, ms: 900 }] },
  { text: '`new Date("2026-03-01")` is read as UTC, so west of Greenwich it becomes the day before. I will read plain dates as local time.' },
  { tools: [{ name: 'Edit', input: { file_path: 'C:\\code\\atlas\\src\\dates.ts', old_string: '  return new Date(text);', new_string: '  const plain = /^(\\d{4})-(\\d{2})-(\\d{2})$/.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n  return new Date(text);' }, result: 'Updated src/dates.ts' }] },
  { tools: [{ name: 'Bash', input: { command: 'npm test -- dates' }, result: 'Tests: 12 passed', ms: 900 }] },
  { text: 'Fixed. Plain dates like `2026-03-01` were read as midnight UTC, which is still the day before in the Americas.\n\n- **`src/dates.ts`** now reads a plain date as local time; full timestamps are unchanged.\n- All 12 date tests pass.\n\n```ts\nconst plain = /^(\\d{4})-(\\d{2})-(\\d{2})$/.exec(text);\nif (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n```\n\nImports that ran before this fix may hold dates that are one day early. Do you want me to look for them?' },
];

contextBridge.exposeInMainWorld('meccha', {
  initial: { platform, prefs: (state && state.prefs) || scene.prefs || {} },

  info: answer('info', { appVersion: '0.23.0', cliVersion: '0.23.0', platform, arch: 'x64', binary: 'C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe', binaryFound: true, home: 'C:\\Users\\Robin', cwd: 'C:\\code\\atlas', pty: true, ptyError: null, isPackaged: true, userName: 'Robin' }),
  setTitle: answer('setTitle', true),
  windowTheme: (opts) => ipcRenderer.invoke('mock:theme', opts),
  onWindowState: on('window:state'),
  onMenu: on('menu:action'),
  openExternal: answer('openExternal', true),
  clipboardWrite: async (text) => { fire('mock:clipboard', text); return true; },
  clipboardRead: answer('clipboardRead', 'pasted text'),
  notify: answer('notify', true),
  onNotifyClick: on('app:notifyClick'),
  setBusy: answer('setBusy', true),
  onWake: on('app:wake'),
  onStoreState: on('store:state'),
  onAccessibility: on('app:accessibility'),

  pickFolder: answer('pickFolder', 'C:\\code\\harbor'),
  pickFiles: answer('pickFiles', ['C:\\code\\atlas\\docs\\import-format.md', 'C:\\Users\\Robin\\Pictures\\error.png']),
  pathForFile: (file) => `C:\\Users\\Robin\\Downloads\\${file.name}`,
  saveImage: answer('saveImage', { ok: true, path: 'C:\\Users\\Robin\\AppData\\pasted-1.png', name: 'Pasted image.png' }),
  saveText: answer('saveText', { ok: true, path: 'C:\\Users\\Robin\\Documents\\chat.md' }),
  searchFiles: async ({ query = '' } = {}) => {
    const all = ['src/dates.ts', 'src/import.ts', 'src/index.ts', 'src/api/routes.ts', 'src/api/session.ts', 'tests/dates.test.ts', 'tests/import.test.ts', 'docs/import-format.md', 'package.json', 'README.md'];
    return later({ ok: true, files: all.filter((f) => f.toLowerCase().includes(query.toLowerCase())).map((rel) => ({ rel, path: `C:\\code\\atlas\\${rel.replace(/\//g, '\\')}`, kind: 'file' })) });
  },
  thumbnail: answer('thumbnail', { ok: true, dataUrl: 'data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="96" height="72"><rect width="96" height="72" fill="%23c9b8a0"/><path d="M0 72l30-34 20 20 14-12 32 26z" fill="%236f7f6a"/><circle cx="72" cy="20" r="8" fill="%23f3e6c8"/></svg>' }),
  openFile: answer('openFile', { ok: true }),
  showItem: answer('showItem', true),
  gitInfo: answer('gitInfo', { ok: true, repo: true, branch: 'fix/import-dates', changed: 3 }),

  storeLoad: async () => later(state),
  storeAside: answer('storeAside', ''),
  storeSave: answer('storeSave', true),
  storeSaveNow: () => true,

  providerGet: answer('providerGet', { ok: true, configured: true, protocol: 'anthropic', baseUrl: 'https://models.example.com/v1', model: 'sonata-large', smallModel: 'sonata-mini', auth: 'x-api-key', hasKey: true, keyEnv: 'EXAMPLE_API_KEY', configPath: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\config.json' }),
  providerSet: answer('providerSet', { ok: true }),
  providerTest: async () => later(scene.answers && scene.answers.providerTest ? scene.answers.providerTest : { ok: true, model: 'sonata-large', ms: 412, checks: [{ name: 'Server answers', ok: true }, { name: 'Model found', ok: true }] }, 900 / speed),
  modelsList: answer('modelsList', { ok: true, current: 'sonata-large', models: [{ id: 'sonata-large' }, { id: 'sonata-medium' }, { id: 'sonata-mini' }, { id: 'etude-code-32b' }] }),
  skillsList: answer('skillsList', { ok: true, items: [{ name: 'expert', description: 'Playbook for expert work in any field', builtin: true }, { name: 'research', description: 'Playbook for deep research', builtin: true }, { name: 'release-notes', description: 'Writes release notes from the merged changes', builtin: false }] }),
  agentsList: answer('agentsList', { ok: true, items: [{ name: 'Explore', description: 'Fast read-only codebase explorer', builtin: true }, { name: 'Plan', description: 'Architect for implementation plans', builtin: true }] }),
  connectorsList: answer('connectorsList', { ok: true, items: [{ name: 'issues', status: 'connected', tools: 14, detail: '' }, { name: 'design', status: 'error', tools: 0, detail: 'The server closed the connection' }], configPath: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\mcp.json' }),
  openConfig: answer('openConfig', true),

  sessionsList: async (cwd) => later({ ok: true, sessions: (scene.sessions || {})[cwd] || [] }),
  sessionsShow: answer('sessionsShow', { ok: true, session: { meta: { id: 's-1', title: 'Terminal session', model: 'sonata-large' }, messages: [{ role: 'user', content: 'What does this repo do?' }, { role: 'assistant', content: [{ type: 'text', text: 'It imports travel bookings.' }] }] } }),
  folderTrust: answer('folderTrust', { ok: true }),

  termCreate: async () => {
    if (scene.answers && scene.answers.termCreate) return later(scene.answers.termCreate);
    setTimeout(() => fire('term:data', { id: 'mock-term', data: scene.terminal || '\x1b[38;2;98;205;189m●\x1b[0m Meccha 0.23.0  \x1b[2msonata-large · C:\\code\\atlas\x1b[0m\r\n\r\n\x1b[2m────────────────────────────────────────\x1b[0m\r\n\x1b[38;2;98;205;189m❯\x1b[0m ' }), 60);
    return later({ id: 'mock-term', mode: 'acceptEdits' });
  },
  termWrite: async (id, data) => { fire('term:data', { id, data }); return true; },
  termResize: answer('termResize', true),
  termKill: async (id) => { fire('term:exit', { id, exitCode: 0 }); return true; },
  onTermData: on('term:data'),
  onTermExit: on('term:exit'),

  chatSend: async ({ id, sessionId }) => {
    if (scene.answers && scene.answers.chatSend) return scene.answers.chatSend;
    play(id, scene.script || defaultScript, sessionId);
    return { ok: true };
  },
  chatAbort: async (id) => { const r = running.get(id); if (r) r.stopped = true; return true; },
  onChatEvent: on('chat:event'),
  onChatStderr: on('chat:stderr'),
  onChatDone: on('chat:done'),

  updateCheck: answer('updateCheck', { current: '0.23.0', latest: '0.23.0', updateAvailable: false, versionIsNewer: false }),
  updateDownload: async () => {
    for (let p = 0; p <= 100; p += 10) { fire('update:progress', { percent: p, received: p, total: 100 }); await wait(120 / speed); }
    return { ok: true, path: 'C:\\Users\\Robin\\AppData\\updates\\Meccha.exe', name: 'Meccha-0.24.0-win-x64.exe', version: '0.24.0' };
  },
  updateInstall: answer('updateInstall', { ok: true }),
  onUpdateProgress: on('update:progress'),
  onCliUpdated: on('cli:updated'),

  voiceStatus: answer('voiceStatus', { ready: true, on: true, state: 'ready', microphone: '', microphones: [{ id: 'm1', name: 'Headset microphone', default: true, muted: false }, { id: 'm2', name: 'Laptop microphone', default: false, muted: false }] }),
  voiceDownload: async () => {
    if (scene.answers && 'voiceDownload' in scene.answers) return later(scene.answers.voiceDownload);
    const total = 482e6;
    downloading = true;
    for (let done = 0; done <= total && downloading; done += total / 60) {
      fire('voice:progress', { type: 'progress', done: Math.round(done), total });
      await wait(120 / speed);
    }
    if (!downloading) return { ok: false, cancelled: true, error: 'The download was stopped.' };
    fire('voice:progress', { type: 'checking' });
    await wait(400 / speed);
    downloading = false;
    return { ok: true };
  },
  voiceDownloadCancel: async () => { downloading = false; return { ok: true }; },
  voiceStart: async ({ id }) => {
    const words = 'read plain dates as local time and add a test for it'.split(' ');
    (async () => {
      fire('voice:event', { id, event: { type: 'state', state: 'listening' } });
      for (let i = 1; i <= words.length; i += 1) {
        await wait(220 / speed);
        fire('voice:event', { id, event: { type: 'state', state: 'speech' } });
        fire('voice:event', { id, event: { type: 'text', text: words.slice(0, i).join(' ') } });
      }
    })();
    return { ok: true, id };
  },
  voiceStop: async (id) => { fire('voice:event', { id, event: { type: 'final', text: 'read plain dates as local time and add a test for it' } }); fire('voice:done', { id, code: 0 }); return true; },
  voiceCancel: async (id) => { fire('voice:event', { id, event: { type: 'cancelled' } }); fire('voice:done', { id, code: 0 }); return true; },
  voiceSetMicrophone: answer('voiceSetMicrophone', { ok: true }),
  onVoiceEvent: on('voice:event'),
  onVoiceDone: on('voice:done'),
  onVoiceProgress: on('voice:progress'),
});

contextBridge.exposeInMainWorld('mock', {
  fire: (name, payload) => fire(name, payload),
  read: (file) => fs.readFileSync(path.resolve(file), 'utf8'),
});
