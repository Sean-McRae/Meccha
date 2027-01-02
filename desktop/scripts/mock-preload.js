'use strict';

// window.meccha without a CLI: canned answers and a scripted reply, so the
// interface can be looked at and driven with no model, no key and no files
// touched. Used by scripts/shots.js. Keep it in step with preload.js.

const { contextBridge, ipcRenderer } = require('electron');
const fs = require('node:fs');
const path = require('node:path');
const ANSWERS = require('./mock-answers.js');

const arg = (name) => (process.argv.find((a) => a.startsWith(`--${name}=`)) || '').slice(name.length + 3);
const scene = arg('scene') ? JSON.parse(fs.readFileSync(arg('scene'), 'utf8')) : {};
const platform = arg('mock-platform') || process.platform;
const state = scene.state === undefined ? null : scene.state;

const CHECK = {
  ok: true, well: false, version: '0.23.0',
  server: { ok: true, address: 'https://models.example.com/v1', ms: 212, models: 4, error: '' },
  model: { name: 'sonata-large', listed: true },
  chat: { ok: null, reply: '' }, tools: { ok: null, reply: '' },
  connectors: { ok: false, count: 2, servers: [{ name: 'issues', tools: 14, error: '' }, { name: 'design', tools: 0, error: 'The server closed the connection' }] },
  counts: { skills: 9, helpers: 10, commands: 1, instructions: 1 }, warnings: [],
};

const listeners = {};
const on = (name) => (cb) => {
  (listeners[name] = listeners[name] || new Set()).add(cb);
  return () => listeners[name].delete(cb);
};
const fire = (name, payload) => (listeners[name] || []).forEach((cb) => cb(payload));

/** A made-up window for a path, another one for each. */
function shot(file) {
  const n = [...String(file)].reduce((sum, c) => (sum * 31 + c.charCodeAt(0)) % 9973, 7);
  const tint = `hsl(${(n * 47) % 360} 32% 46%)`;
  const rows = Array.from({ length: 9 }, (_, i) => `<rect x="430" y="${250 + i * 66}" width="${300 + ((n * (i + 3) * 37) % 620)}" height="20" rx="6" fill="#c3ccd3"/><rect x="1180" y="${250 + i * 66}" width="${60 + ((n * (i + 2) * 13) % 120)}" height="20" rx="6" fill="#d9dfe4"/>`).join('');
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1440" height="900"><rect width="1440" height="900" fill="#fff"/><rect width="1440" height="64" fill="#eceff1"/><rect y="64" width="340" height="836" fill="#f5f6f7"/><rect x="24" y="18" width="190" height="28" rx="8" fill="${tint}"/>${[0, 1, 2, 3, 4].map((i) => `<rect x="36" y="${110 + i * 56}" width="${150 + ((n * (i + 1) * 29) % 120)}" height="18" rx="6" fill="${i === n % 5 ? tint : '#cfd6db'}"/>`).join('')}<text x="430" y="170" font-family="sans-serif" font-size="44" font-weight="600" fill="#2b3338">Bookings ${1200 + (n % 700)}</text>${rows}<rect x="1210" y="800" width="180" height="52" rx="10" fill="${tint}"/><text x="1300" y="834" font-family="sans-serif" font-size="24" fill="#fff" text-anchor="middle">Save</text></svg>`;
}

const pngs = new Map();
async function drawn(svg) {
  if (!pngs.has(svg)) {
    const img = new Image();
    img.src = `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
    await img.decode();
    const canvas = Object.assign(document.createElement('canvas'), { width: img.naturalWidth, height: img.naturalHeight });
    canvas.getContext('2d').drawImage(img, 0, 0);
    const blob = await new Promise((resolve) => canvas.toBlob(resolve));
    pngs.set(svg, new Uint8Array(await blob.arrayBuffer()));
  }
  return pngs.get(svg);
}
const told = []; // what was opened, copied and read, for the scenes that ask
const later = (value, ms = 20) => new Promise((resolve) => setTimeout(() => resolve(value), ms));
const answer = (name, value) => async () => later(scene.answers && name in scene.answers ? scene.answers[name] : value);
let provider = (scene.answers && scene.answers.providerGet) || { ok: true, configured: true, protocol: 'anthropic', baseUrl: 'https://models.example.com/v1', model: 'sonata-large', smallModel: 'sonata-mini', auth: 'x-api-key', hasKey: true, keyEnv: 'EXAMPLE_API_KEY', configPath: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\config.json' };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// ── Live sessions ────────────────────────────────────────────────────────
// A scene may give:
//   script    steps of every reply: { text }, { think }, { tools: [{ name, input,
//             result, ms, error, denied, tail: [lines while it runs] }] }, { wait },
//             { system }, { stderr }, { fail: 'error text' }, { crash: true },
//             { ask: { kind, … } } (waits for the answer; `{answer}` in later
//             texts is what was chosen), { state: {…} }, { lines: [any line of
//             docs/LIVE.md] }, { account: {…} } (that of the result; tool ids: use `id` of a tool)
//   commands  { '/memory': { markdown, data, ok, ms, pieces: [], ask: { kind, … } } }
//   live      { chatId: [lines] }: sent once the window listens, as if that
//             chat's session said them (state, ask, agent, view …)
//   answers   the plain answer of any call, by its name
const chats = new Map(); // chat id -> { run, turn, waiting, asks }
const speed = Number(scene.speed || 1);
let downloading = false; // the speech model, or the voice
/** Who speaks for Meccha, as `meccha voice --status` tells it. */
const speaks = {
  voice: 'Everly', speed: 1, language: 'en', downloaded: true, asked: true,
  offer: { name: 'Phonon, with 30 English voices', credit: 'Gradium · Apache 2.0', bytes: 72e6, done: 0, host: 'models.example.com', folder: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\speaker' },
  voices: [['Everly', 'American', true], ['Maeve', 'British', true], ['Teddy', 'British', false]].map(([name, accent, woman]) => ({ name, accent, woman })),
  ...(scene.speaks || {}),
};
let talking = null; // voice mode: { chat, id }
let talkHangs = false; // it does not answer its end
let kept = { pictures: 4312, bytes: 2.6e9, in_use: 0, working: 0, shown: 3.1e8 };
let everywhere = (scene.answers && scene.answers.autonomyGet && scene.answers.autonomyGet.autonomy) || 'ask';
let runs = 0;
let steps = 0;

const say = (chat, ...events) => {
  const c = chats.get(chat);
  for (const e of events) {
    if (e.type === 'ask') c.open.set(e.id, e.autonomy);
    if (e.type === 'ask_closed') c.open.delete(e.id);
  }
  fire('live:event', { chat, run: c.run, events });
};
const MODES = ['default', 'acceptEdits', 'plan', 'dontAsk', 'bypassPermissions'];

function open(opts) {
  if (chats.has(opts.chat)) return chats.get(opts.chat);
  runs += 1;
  const c = { run: runs, turn: null, waiting: [], asks: new Map(), open: new Map(), session: opts.sessionId || 'mock-0001', state: { mode: opts.mode, modes: MODES, model: opts.model || 'sonata-large', effort: opts.effort || null, autonomy: opts.autonomy || everywhere, context: scene.context || { used: 18400, window: 200000, compacts_at: 160000 }, todos: [], tasks: [], agents: [], mission: null, trust: scene.trust || 'trusted' } };
  chats.set(opts.chat, c);
  setTimeout(() => say(opts.chat, { type: 'ready', protocol: 1, version: '0.23.0', session_id: c.session }, { type: 'state', ...c.state }), 0);
  return c;
}
const state$ = (chat, fields) => {
  const c = chats.get(chat);
  Object.assign(c.state, fields);
  say(chat, { type: 'state', ...c.state });
};
const queue$ = (chat) => say(chat, { type: 'queue', ids: chats.get(chat).waiting.map((m) => m.id) });

function ask(chat, fields) {
  const c = chats.get(chat);
  const id = `a${(steps += 1)}`;
  say(chat, { type: 'ask', id, agent: null, warnings: [], always: null, ...fields });
  return new Promise((resolve) => c.asks.set(id, resolve));
}

async function play(chat, message) {
  const c = chats.get(chat);
  const run = { stopped: false };
  c.turn = run;
  const script = scene.script || defaultScript;
  const send = (...events) => say(chat, ...events);
  send({ type: 'turn', id: message.id, why: message.why }, { type: 'system', subtype: 'init', session_id: c.session, model: c.state.model, cwd: 'C:\\code\\atlas', tools: [], permissionMode: c.state.mode });
  const started = Date.now();
  const denials = [];
  let error = null;
  let account = null;
  let restsOn = null;
  let given = '';
  for (const step of script) {
    if (run.stopped) break;
    if (step.wait) await wait(step.wait / speed);
    if (step.state) state$(chat, step.state);
    if (step.lines) send(...step.lines);
    if (step.crash) {
      chats.delete(chat);
      fire('live:closed', { chat, run: c.run, why: 'crash', code: 3, signal: null, error: null });
      return;
    }
    if (step.ask) {
      const got = await ask(chat, step.ask);
      given = got.answers ? got.answers.flatMap((a) => [...a.labels, a.other]).filter(Boolean).join(', ') : got.choice;
      if (run.stopped) break;
    }
    if (step.think || step.text) {
      const kind = step.think ? 'thinking' : 'text';
      const full = (step.think || step.text).replaceAll('{answer}', given);
      for (const piece of full.match(/[\s\S]{1,9}/g) || []) {
        if (run.stopped) break;
        send({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: `${kind}_delta`, [kind]: piece } } });
        await wait(18 / speed);
      }
      if (run.stopped) break;
      send({ type: 'assistant', message: { content: [{ type: kind, [kind]: full }] } });
    }
    if (step.tools) {
      const uses = step.tools.map((t) => ({ type: 'tool_use', id: t.id || `mock-${(steps += 1)}`, name: t.name, input: t.input || {} }));
      send({ type: 'assistant', message: { content: uses } });
      for (let i = 0; i < uses.length; i += 1) {
        const t = step.tools[i];
        if (t.tail) send({ type: 'progress', tool_use_id: uses[i].id, tail: t.tail });
        await wait((t.ms || 500) / speed);
        if (run.stopped) break;
        if (t.denied) denials.push({ tool_name: t.name, tool_use_id: uses[i].id, tool_input: t.input || {}, reason: t.denied });
        send({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: uses[i].id, content: t.result || '', is_error: !!(t.error || t.denied) }] } });
      }
    }
    if (step.system) send({ type: 'system', ...step.system });
    if (step.stderr) fire('live:stderr', { chat, run: c.run, line: step.stderr });
    if (step.fail) error = step.fail;
    if (step.account) account = step.account;
    if (step.rests_on) restsOn = step.rests_on;
    // What the person said meanwhile goes in between two steps.
    const steers = c.waiting.filter((m) => m.when !== 'next');
    if (steers.length && !run.stopped) {
      c.waiting = c.waiting.filter((m) => m.when === 'next');
      send(...steers.map((m) => ({ type: 'steered', id: m.id })));
      queue$(chat);
    }
  }
  if (!chats.has(chat)) return; // closed meanwhile
  c.turn = null;
  send({ type: 'result', subtype: run.stopped ? 'interrupted' : error ? 'error_during_execution' : 'success', is_error: !!error && !run.stopped, result: error || '', duration_ms: Date.now() - started, num_turns: 3, usage: { input_tokens: 18211, output_tokens: 920 }, total_cost_usd: 0.021, permission_denials: denials, ...(account ? { account } : {}), ...(restsOn ? { rests_on: restsOn } : {}) });
  const next = c.waiting.shift();
  if (next) {
    queue$(chat);
    play(chat, next);
  }
}

const watched = new Map(); // what somebody looks at
const given = (name) => scene.answers && name in scene.answers;
const COMMANDS = [
  { name: 'memory', description: 'What Meccha remembers here', kind: 'command' },
  { name: 'context', description: 'What fills the context window', kind: 'command' },
  { name: 'compact', description: 'Summarize the chat to make room', kind: 'command', argument_hint: '[what to keep]' },
  { name: 'model', description: 'Choose the model', kind: 'command', argument_hint: '[name]' },
  { name: 'settings', description: 'All settings', kind: 'command' },
  { name: 'release-notes', description: 'Writes release notes from the merged changes', kind: 'skill' },
];

const live = {
  liveAhead: async () => ({ ok: true }),
  liveOpen: async (opts) => (given('liveOpen') ? scene.answers.liveOpen : { ok: true, run: open(opts).run, full: true }),
  liveSend: async (opts) => {
    if (given('liveSend')) return scene.answers.liveSend;
    const c = open(opts);
    await wait(0);
    if (c.turn) {
      c.waiting.push(opts);
      queue$(opts.chat);
    } else play(opts.chat, opts);
    return { ok: true, run: c.run, full: true };
  },
  liveCommand: async (opts) => {
    if (given('liveCommand')) return scene.answers.liveCommand;
    const c = open(opts);
    const known = { ...scene.commands, ...Object.fromEntries(Object.entries(ANSWERS).filter(([n]) => !(scene.commands || {})[n])) };
    const name = Object.keys(known).find((n) => opts.line === n || opts.line.startsWith(`${n} `));
    if (/^\/config set autonomy /.test(opts.line)) everywhere = /full/i.test(opts.line) ? 'full' : 'ask';
    const { markdown = '', data = null, ok = true, ms = 60, pieces = [], ask: question = null } = name ? known[name] : { markdown: `Nothing is written for \`${opts.line}\` in this scene.` };
    (async () => {
      if (question) await ask(opts.chat, question);
      for (const piece of pieces) {
        await wait(ms / speed);
        say(opts.chat, { type: 'output', id: opts.id, markdown: piece, done: false });
      }
      await wait(ms / speed);
      say(opts.chat, { type: 'output', id: opts.id, markdown, ...(data === null ? {} : { data }), done: true, ok });
    })();
    return { ok: true, run: c.run, full: true };
  },
  liveUnqueue: async ({ chat, id }) => {
    const c = chats.get(chat);
    if (!c) return { error: 'Nothing is running in this chat.' };
    c.waiting = c.waiting.filter((m) => m.id !== id);
    queue$(chat);
    return { ok: true };
  },
  liveTakeBack: async ({ chat, ids }) => {
    const c = chats.get(chat);
    if (!c) return { error: 'Nothing is running in this chat.' };
    const free = ids.filter((id) => c.waiting.some((m) => m.id === id));
    c.waiting = c.waiting.filter((m) => !ids.includes(m.id));
    queue$(chat);
    return { ok: true, free, taken: ids.filter((id) => !free.includes(id)) };
  },
  // Voice mode is led by the scene: `window.mock.talk(event)`.
  liveTalk: async (opts) => {
    if (opts.do === 'start') {
      open(opts);
      talking = { chat: opts.chat, id: opts.talk };
      setTimeout(() => say(talking.chat, { type: 'talk', id: talking.id, event: { type: 'state', state: 'listening' } }), 30);
    } else if (opts.do === 'stop' && talkHangs) return { ok: true };
    else if (opts.do === 'stop') say(talking.chat, { type: 'talk', id: talking.id, event: { type: 'ended' } });
    else if (/mute$/.test(opts.do)) say(talking.chat, { type: 'talk', id: talking.id, event: { type: 'state', state: opts.do === 'mute' ? 'muted' : 'listening' } });
    return { ok: true, full: true };
  },
  liveCamera: async ({ chat, on: open }) => {
    say(chat, { type: 'state', camera: { on: open, allowed: true, asked: false }, watching: open ? [{ name: 'the camera', camera: true, for: [], company: false, unseen: null, to: 'api.example.com', tokens_a_minute: 9000 }] : [] });
    return { ok: true };
  },
  talkSign: async (shows) => { fire('mock:sign', shows); return true; },
  onTalkAct: on('talk:act'),
  liveInterrupt: async ({ chat }) => {
    const c = chats.get(chat);
    if (!c) return { error: 'Nothing is running in this chat.' };
    if (c.turn) c.turn.stopped = true;
    else say(chat, { type: 'state', listening: [], watching: [], recording: [] });
    for (const [id, resolve] of c.asks) {
      say(chat, { type: 'ask_closed', id, why: 'stopped' });
      resolve({ choice: 'deny' });
    }
    c.asks.clear();
    return { ok: true };
  },
  liveAnswer: async (opts) => {
    if (given('liveAnswer')) return later(scene.answers.liveAnswer);
    const c = chats.get(opts.chat);
    if (!c || c.run !== opts.run) return { error: 'This question is no longer open.' };
    await wait(120 / speed);
    say(opts.chat, { type: 'ask_closed', id: opts.id, why: 'answered' });
    const resolve = c.asks.get(opts.id);
    c.asks.delete(opts.id);
    if (opts.choice === 'stop' && c.turn) c.turn.stopped = true;
    if (resolve) resolve(opts);
    return { ok: true };
  },
  liveSet: async ({ chat, mode, model, effort, autonomy }) => {
    if (!chats.has(chat)) return { error: 'Nothing is running in this chat.' };
    if (['default', 'acceptEdits', 'sandbox'].includes(mode) && autonomy === undefined) autonomy = 'ask';
    state$(chat, { ...(mode ? { mode } : {}), ...(model !== undefined ? { model: model || 'sonata-large' } : {}), ...(effort !== undefined ? { effort } : {}), ...(autonomy !== undefined && !scene.refuses ? { autonomy: autonomy || everywhere } : {}) });
    // What is open is settled as each ask says of itself.
    const c = chats.get(chat);
    if (autonomy !== undefined && c.state.autonomy === 'full' && !['plan', 'dontAsk'].includes(c.state.mode)) {
      for (const [id, becomes] of [...c.open]) {
        if (!becomes || becomes === 'waits') continue;
        say(chat, { type: 'ask_closed', id, why: 'autonomy' });
        const resolve = c.asks.get(id);
        c.asks.delete(id);
        if (resolve) resolve({ choice: becomes === 'left' ? 'deny' : 'allow' });
      }
    }
    return { ok: true };
  },
  liveGet: async ({ chat, what, before }) => {
    if (given(`get:${what}`)) return later(scene.answers[`get:${what}`]);
    if (what === 'output' && scene.earlier) return later({ ok: true, data: { text: scene.earlier.slice(0, before), from: 0, to: before, size: before } });
    const data = { commands: COMMANDS, models: [{ id: 'sonata-large' }, { id: 'sonata-mini' }], state: (chats.get(chat) || {}).state }[what];
    return later(data ? { ok: true, data } : { ok: false, error: 'Nothing is running in this chat.' });
  },
  // A helper's session and a command's output, as the scene has them: all of
  // it at first, and then what still comes.
  liveWatch: async ({ chat, agent, task, on: wanted }) => {
    const key = `${chat} ${agent || task}`;
    watched.delete(key);
    if (wanted === false) return { ok: true };
    if (!chats.has(chat)) return { ok: false, error: 'Nothing is running in this chat.' };
    const look = {};
    watched.set(key, look);
    const mine = () => watched.get(key) === look && chats.has(chat);
    const { then = [], every = 400, ...first } = ((agent ? scene.helpers : scene.outputs) || {})[agent || task] || {};
    (async () => {
      await wait(60 / speed);
      if (!mine()) return;
      if (agent) say(chat, { type: 'helper', agent_id: agent, ...(first.messages ? { whole: first } : { whole: null, error: `there is no helper ${agent}` }) });
      else {
        const { text = '', from = 0, status = 'running' } = first;
        say(chat, { type: 'job', task_id: task, text, from, to: from + text.length, size: from + text.length, status });
      }
      let to = (first.from || 0) + (first.text || '').length;
      for (const next of then) {
        await wait((next.wait ?? every) / speed);
        if (!mine()) return;
        if (agent) say(chat, { type: 'helper', agent_id: agent, event: next.event || next });
        else say(chat, { type: 'job', task_id: task, text: next.text, from: to, to: (to += next.text.length), size: to, status: next.status || 'running' });
      }
    })();
    return { ok: true };
  },
  liveTell: async ({ chat, agent, text }) => {
    setTimeout(() => say(chat, { type: 'helper', agent_id: agent, event: { type: 'user', message: { role: 'user', content: [{ type: 'text', text }], said: text, steer: true } } }), (scene.reads || 900) / speed);
    return { ok: true };
  },
  liveShowWindow: answer('liveShowWindow', { ok: true }),
  liveUnwatch: async ({ chat, id }) => {
    const c = chats.get(chat);
    if (c) state$(chat, { watching: (c.state.watching || []).filter((w) => w.id !== id) });
    return { ok: true };
  },
  liveStopTask: async ({ chat, id }) => {
    const c = chats.get(chat);
    if (!c) return { error: 'Nothing is running in this chat.' };
    state$(chat, { tasks: c.state.tasks.map((t) => (t.id === id ? { ...t, status: 'stopped' } : t)) });
    return { ok: true };
  },
  liveRefresh: async () => ({ ok: true }),
  liveClose: async ({ chat }) => {
    const c = chats.get(chat);
    if (!c) return { ok: true };
    if (c.turn) c.turn.stopped = true;
    chats.delete(chat);
    fire('live:closed', { chat, run: c.run, why: 'stopped', code: 0, signal: null, error: null });
    return { ok: true };
  },
  onLiveEvent: (cb) => {
    // The scene's own lines, once everybody listens.
    if (scene.live) {
      const ready = setInterval(() => {
        if (!('ready' in document.documentElement.dataset)) return;
        clearInterval(ready);
        for (const [chat, lines] of Object.entries(scene.live)) {
          const c = open({ chat, mode: (state && state.permissionMode) || 'acceptEdits' });
          for (const line of lines) if (line.type === 'state') Object.assign(c.state, line);
          setTimeout(() => say(chat, ...lines), 10);
        }
      }, 20);
    }
    return on('live:event')(cb);
  },
  onLiveStderr: on('live:stderr'),
  onLiveClosed: on('live:closed'),
};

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

  info: answer('info', { appVersion: '0.23.0', cliVersion: '0.23.0', platform, arch: 'x64', binary: 'C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe', binaryFound: true, home: 'C:\\Users\\Robin', cwd: 'C:\\code\\atlas', isPackaged: true, userName: 'Robin' }),
  drawn: answer('drawn', true),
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
  // `answers.pictures`: SVG by path; what is not there is drawn from its name, null is gone.
  picture: async ({ path: file }) => {
    told.push(`read ${file}`);
    const svg = ((scene.answers && scene.answers.pictures) || {})[file];
    return svg === null ? { ok: false, error: 'This picture is no longer there.' } : { ok: true, type: 'image/png', bytes: await drawn(svg || shot(scene.answers && scene.answers.same ? 'the same' : file)) };
  },
  webPage: async ({ path: file }) => { const parts = ((scene.answers || {}).pages || {})[file]; return parts ? { ok: true, page: { parts } } : { ok: false, error: 'The text of this page is no longer there.' }; },
  copyPicture: async ({ path: file }) => { told.push(`copy ${file}`); return { ok: true }; },
  told: () => told,
  openFile: async ({ path: file }) => { told.push(`open ${file}`); return answer('openFile', { ok: true })(); },
  showItem: async (file) => { told.push(`show ${file}`); return true; },
  // `answers.made`: what lies on the disk: { path, kind, size, at, born, show, text }, newest first.
  filesMade: async () => later({ ok: true, files: ((scene.answers || {}).made || []).map(({ show, text, url, ...file }) => file), whole: !(scene.answers || {}).madeTooMuch }),
  filesFind: async ({ names }) => {
    const there = (scene.answers || {}).made || [];
    const ends = (p, name) => p.replace(/\\/g, '/').toLowerCase().endsWith(name.replace(/\\/g, '/').replace(/\/$/, '').toLowerCase());
    return later({ ok: true, found: Object.fromEntries(names.map((name) => [name, there.find((f) => ends(f.path, name)) || (/[\\/]$/.test(name) && there.some((f) => f.path.replace(/\\/g, '/').includes(`/${name}`)) ? { path: `C:\\code\\atlas\\${name.slice(0, -1)}`, kind: 'folder' } : null)])) });
  },
  fileRead: async ({ path: file }) => {
    const one = ((scene.answers || {}).made || []).find((f) => f.path === file);
    return later(one ? { ok: true, opens: true, show: 'none', ...one } : { ok: false, gone: true, error: 'This file is no longer there. It may have been moved, renamed or deleted.' });
  },
  gitInfo: answer('gitInfo', { ok: true, repo: true, branch: 'fix/import-dates', changed: 3 }),

  draftEdit: async ({ text }) => {
    if (scene.saved) setTimeout(() => fire('draft:saved', { id: 'd1', text: scene.saved }), 400);
    fire('mock:draft', text);
    return { ok: true, id: 'd1' };
  },
  draftDone: answer('draftDone', { ok: true, text: null }),
  onDraftSaved: on('draft:saved'),
  terminalOpen: answer('terminalOpen', { ok: true }),
  storeLoad: async () => later(state),
  storeAside: answer('storeAside', ''),
  storeSave: answer('storeSave', true),
  storeSaveNow: () => true,

  // What was saved is what is read afterwards, as with the real program.
  autonomyGet: async () => ({ ok: true, autonomy: everywhere }),
  providerGet: async () => later({ ...provider }),
  providerSet: async (change) => {
    const done = (scene.answers && scene.answers.providerSet) || { ok: true };
    if (done.ok) {
      const { apiKey, apiKeyEnv, ...rest } = change || {};
      provider = { ...provider, ok: true, configured: true, ...rest, ...(apiKey ? { hasKey: true, keyEnv: null } : {}), ...(apiKeyEnv ? { hasKey: true, keyEnv: apiKeyEnv } : {}) };
    }
    return later(done);
  },
  providerTest: async (change) => later(scene.answers && scene.answers.providerTest ? scene.answers.providerTest : { ok: true, model: (change && change.model) || provider.model, ms: 412, checks: [{ name: 'Server answers', ok: true }, { name: 'Model found', ok: true }] }, 900 / speed),
  modelsList: answer('modelsList', { ok: true, current: 'sonata-large', models: [{ id: 'sonata-large' }, { id: 'sonata-medium' }, { id: 'sonata-mini' }, { id: 'etude-code-32b' }] }),
  skillsList: answer('skillsList', { ok: true, items: [{ name: 'expert', description: 'Playbook for expert work in any field', builtin: true }, { name: 'research', description: 'Playbook for deep research', builtin: true }, { name: 'release-notes', description: 'Writes release notes from the merged changes', builtin: false }] }),
  agentsList: answer('agentsList', { ok: true, items: [{ name: 'Explore', description: 'Fast read-only codebase explorer', builtin: true }, { name: 'Plan', description: 'Architect for implementation plans', builtin: true }] }),
  connectorsList: answer('connectorsList', { ok: true, items: [{ name: 'issues', status: 'connected', tools: 14, detail: '' }, { name: 'design', status: 'error', tools: 0, detail: 'The server closed the connection' }], configPath: 'C:\\Users\\Robin\\AppData\\Roaming\\meccha\\mcp.json' }),
  openConfig: answer('openConfig', true),

  sessionsList: async () => later((scene.answers && scene.answers.sessionsList) || { ok: true, sessions: Object.entries(scene.sessions || {}).flatMap(([cwd, list]) => list.map((s) => ({ cwd, ...s }))) }),
  onSessionsChanged: on('sessions:changed'),
  sessionsShow: answer('sessionsShow', { ok: true, whole: true, session: { meta: { id: 's-1', title: 'Terminal session', model: 'sonata-large' }, messages: [{ role: 'user', content: 'What does this repo do?' }, { role: 'assistant', content: [{ type: 'text', text: 'It imports travel bookings.' }] }] } }),
  folderTrust: answer('folderTrust', { ok: true }),
  keptPictures: async ({ id } = {}) => later((scene.answers && scene.answers.keptPictures) || (id ? { ok: true, pictures: 132, bytes: 41e6, in_use: 3, working: 0, id, session_bytes: 48e6 } : { ok: true, ...kept })),
  keptClear: async () => {
    const gone = { pictures: kept.pictures - 12, bytes: kept.bytes - 9e6, in_use: 12, working: 1 };
    kept = { pictures: 12, bytes: 9e6, in_use: 0, working: 0, shown: 3.1e8 };
    return later({ ok: true, ...gone });
  },
  keptDeleteChat: answer('keptDeleteChat', { ok: true }),
  keptRoom: answer('keptRoom', { ok: true, pictures: 4312, bytes: 4e8, in_use: 0, working: 0, free: 3e11, size: 1e12 }),

  folderTrusted: answer('folderTrusted', { ok: true, folders: [{ folder: 'C:\\code\\atlas', at: '2026-03-02 09:14' }, { folder: 'C:\\code\\harbor-site', at: '2026-02-11 17:40' }] }),
  folderRevoke: answer('folderRevoke', { ok: true }),
  auditLog: answer('auditLog', { ok: true, whole: true, problem: '', events: [
    { ts: '2026-03-02T09:41:00Z', kind: 'egress-ask', subject: 'WebFetch', target: 'forms.example.com', detail: 'after reading a page from the web' },
    { ts: '2026-03-02T09:20:00Z', kind: 'mcp-pin-changed', subject: 'issues', target: 'create_issue', detail: 'its description is another one than before' },
    { ts: '2026-03-02T09:14:00Z', kind: 'trust', subject: 'C:\\code\\atlas', target: '', detail: '' },
  ] }),
  checkUp: answer('checkUp', CHECK),

  ...live,

  updateCheck: answer('updateCheck', { current: '0.23.0', latest: '0.23.0', updateAvailable: false, versionIsNewer: false }),
  updateDownload: async () => {
    for (let p = 0; p <= 100; p += 10) { fire('update:progress', { percent: p, received: p, total: 100 }); await wait(120 / speed); }
    return { ok: true, path: 'C:\\Users\\Robin\\AppData\\updates\\Meccha.exe', name: 'Meccha-0.24.0-win-x64.exe', version: '0.24.0' };
  },
  updateInstall: answer('updateInstall', { ok: true }),
  onUpdateProgress: on('update:progress'),
  onCliUpdated: on('cli:updated'),

  voiceStatus: async () => ({ ...(await answer('voiceStatus', { ready: true, on: true, state: 'ready', microphone: '', microphones: [{ id: 'm1', name: 'Headset microphone', default: true, muted: false }, { id: 'm2', name: 'Laptop microphone', default: false, muted: false }] })()), speaks: { ...speaks } }),
  voiceSet: async (change) => { Object.assign(speaks, change); return { ok: true }; },
  // Meccha's own voice, silent: 0.2 s for a sentence.
  voiceSay: async ({ id }) => {
    setTimeout(() => {
      fire('voice:sound', { type: 'sound', id, rate: 24000, samples: Buffer.alloc(9600).toString('base64') });
      fire('voice:sound', { type: 'said', id, who: speaks.voice });
    }, 20);
    return { ok: true };
  },
  voiceHush: async () => ({ ok: true }),
  onVoiceSound: on('voice:sound'),
  voiceDownload: async ({ what } = {}) => {
    if (scene.answers && 'voiceDownload' in scene.answers) return later(scene.answers.voiceDownload);
    const total = what === 'voice' ? speaks.offer.bytes : 482e6;
    downloading = true;
    for (let done = 0; done <= total && downloading; done += total / 60) {
      fire('voice:progress', { type: 'progress', done: Math.round(done), total, what });
      await wait(120 / speed);
    }
    if (!downloading) return { ok: false, cancelled: true, error: 'The download was stopped.' };
    fire('voice:progress', { type: 'checking', what });
    await wait(400 / speed);
    downloading = false;
    if (what === 'voice') speaks.downloaded = true;
    return { ok: true };
  },
  voiceSentences: async ({ blocks }) => ({ sentences: blocks.map((b, block) => { const say = b.runs.map((r) => r.text).join(''); return { block, from: 0, to: say.length, say, language: 'en' }; }), own: speaks.downloaded && speaks.voice !== 'system' ? 'en' : null }),
  voiceDownloadCancel: async () => { downloading = false; return { ok: true }; },
  voiceStart: async ({ id }) => {
    const { state, offer } = (scene.answers || {}).voiceStatus || {};
    if (state === 'needs_model') {
      fire('voice:event', { id, event: { type: 'needs_model', offer } });
      return { ok: true, id, levels: true };
    }
    const words = 'read plain dates as local time and add a test for it'.split(' ');
    (async () => {
      fire('voice:event', { id, event: { type: 'state', state: 'listening' } });
      for (let i = 1; i <= words.length; i += 1) {
        for (let n = 0; n < 4; n += 1) {
          fire('voice:event', { id, event: { type: 'levels', levels: [0.5 + 0.4 * Math.sin(i * 3 + n), 0.3] } });
          await wait(55 / speed);
        }
        fire('voice:event', { id, event: { type: 'state', state: 'speech' } });
        fire('voice:event', { id, event: { type: 'text', text: words.slice(0, i).join(' ') } });
      }
    })();
    return { ok: true, id, levels: true };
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
  on: (name, cb) => void on(name)(cb),
  say: (chat, ...lines) => say(chat, ...lines),
  read: (file) => fs.readFileSync(path.resolve(file), 'utf8'),
  /** Answers too large to travel with the scene. */
  /** What happens in voice mode; { message, text } begins a turn with it as well. */
  talkHangs: (now) => { talkHangs = now; },
  talk: (event) => say(talking.chat, { type: 'talk', id: talking.id, event }),
  line: (event, chat = talking.chat) => say(chat, event),
  /** What the session of a chat says of itself from now on. */
  keep: (chat, fields) => state$(chat, fields),
  commands: (more) => { scene.commands = { ...scene.commands, ...more }; },
});
