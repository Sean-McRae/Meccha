'use strict';

// Speaks the contract of `meccha live` (docs/LIVE.md) without being Meccha: a
// small session with a few simple tools, for the unit tests, and for the
// playtest where there is no Meccha program yet. What the model says comes
// from the scripted server (main/playtest-server.js, POST /play), so the same
// script drives this and the real thing. What the real one says is recorded in
// fixtures/live (record-live.js): commands that only look are answered from
// there word for word, and fixtures.test.js holds the rest to it. Sessions are
// written as the CLI writes them: `meccha sessions` reads them.
//
// Steps the script may give beside the server's own: { state }, { view },
// { crash: code }. Commands of its own: /key (asks for a secret), /skill words.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { spawn } = require('node:child_process');

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const options = { cwd: process.cwd(), mode: 'default', model: '', effort: null };
const NAMES = { cwd: 'cwd', resume: 'resume', model: 'model', effort: 'effort', 'permission-mode': 'mode', name: 'title' };
for (let i = 2; i < process.argv.length; i += 1) {
  const [, name, value] = /^--([\w-]+)(?:=([\s\S]*))?$/.exec(process.argv[i]) || [];
  if (name && NAMES[name]) options[NAMES[name]] = value === undefined ? process.argv[(i += 1)] : value;
}

const configDir = process.env.MECCHA_CONFIG_DIR || path.join(os.tmpdir(), 'fake-live');
const settings = () => {
  try {
    return JSON.parse(fs.readFileSync(path.join(configDir, 'config.json'), 'utf8'));
  } catch {
    return {};
  }
};
const provider = () => settings().provider || {};
if (!options.model) options.model = provider().model || 'play-large';

const say = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);
const fail = (line) => process.stderr.write(`✗ ${line}\n`);

// ── The session file ───────────────────────────────────────────────────────

const folder = path.join(configDir, 'projects', path.resolve(options.cwd).replace(/[^A-Za-z0-9]/g, '-'));
let session = options.resume || randomUUID();
let messages = [];
let titled = false;
const file = () => path.join(folder, `${session}.jsonl`);
const append = (line) => fs.appendFileSync(file(), `${JSON.stringify(line)}\n`);

function load() {
  if (!options.resume) return;
  let lines;
  try {
    lines = fs.readFileSync(file(), 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
  } catch {
    fail(`Session '${session}' was not found.`);
    process.exit(1);
  }
  messages = lines.filter((l) => l.type === 'message').map((l) => l.message);
  titled = true;
}

function remember(message) {
  const now = new Date().toISOString();
  if (!fs.existsSync(file())) {
    fs.mkdirSync(folder, { recursive: true });
    append({ type: 'meta', meta: { id: session, cwd: path.resolve(options.cwd), created_at: now, updated_at: now, model: options.model, title: null, parent_id: null, summary: null } });
  }
  if (!titled && message.said) {
    titled = true;
    append({ type: 'title', title: message.said.slice(0, 60) });
  }
  messages.push(message);
  append({ type: 'message', message, timestamp: now });
}

// ── State ──────────────────────────────────────────────────────────────────

const tasks = new Map(); // id -> { id, command, status, tail, proc }
const agents = new Map();
const more = { todos: [], mission: null, listening: [] }; // what a script sets
let filmed = null; // what is being filmed; the recorded sessions are from before there was such a thing
const rules = new Set(); // "don't ask again" for this session
const trusted = () => !fs.existsSync(path.join(options.cwd, '.meccha')) || Object.keys((() => {
  try {
    return JSON.parse(fs.readFileSync(path.join(configDir, 'trust.json'), 'utf8')).folders;
  } catch {
    return {};
  }
})()).some((f) => f.replace(/^\\\\\?\\/, '').toLowerCase() === fs.realpathSync.native(options.cwd).toLowerCase());

const stateNow = () => ({
  type: 'state',
  session_id: session,
  mode: options.mode,
  modes: ['default', 'acceptEdits', 'plan', 'dontAsk', 'bypassPermissions'],
  model: options.model,
  effort: options.effort,
  // Once it was set; the recording is from before there was such a thing.
  ...(options.autonomy ? { autonomy: options.autonomy } : {}),
  context: { used: 1200 + JSON.stringify(messages).length, window: 200000 },
  tasks: [...tasks.values()].map(({ proc, ...t }) => t),
  agents: [...agents.values()].map(({ id, parent_id, agent_type, description, model, status, started_at }) => ({ id, parent_id, agent_type, description, model, status, started_at, tool_calls: 0 })),
  needs: asks.size,
  title: options.title || (messages.find((m) => m.said) || { said: null }).said,
  trust: trusted() ? 'trusted' : 'restricted',
  ...more,
  ...(filmed ? { recording: filmed } : {}),
});
let due = null;
/** On any change, at most five a second. */
const state = () => {
  if (!due) due = setTimeout(() => { due = null; say(stateNow()); }, 60);
};

// ── Asking ─────────────────────────────────────────────────────────────────

const asks = new Map(); // id -> resolve
const settled = new Map(); // id -> what becomes of it with full autonomy
let asked = 0;
function ask(fields) {
  asked += 1;
  const id = `a${asked}`;
  say({ agent: null, ...(fields.about ? {} : { agent_id: null }), ...fields, type: 'ask', id });
  settled.set(id, fields.autonomy);
  return new Promise((resolve) => asks.set(id, resolve));
}
function closeAsk(id, answer, why = 'answered') {
  const resolve = asks.get(id);
  if (!resolve) return;
  asks.delete(id);
  say({ type: 'ask_closed', id, why });
  resolve(answer);
}

/** null: go on; else why not. */
/** `who`: the helper that asks, { agent, agent_id }; nobody for the session itself. */
async function mayI(tool, input, id, who) {
  const { mode } = options;
  const inside = input.file_path && !path.relative(options.cwd, path.resolve(options.cwd, input.file_path)).startsWith('..');
  const rule = `${tool}(${tool === 'Agent' ? '' : input.command || input.file_path || ''})`;
  if (mode === 'bypassPermissions' || rules.has(rule) || (mode === 'acceptEdits' && tool === 'Write' && inside)) return null;
  if (mode === 'plan' || mode === 'dontAsk') return `${tool} is not allowed in this mode.`;
  if (options.autonomy === 'full') return null;
  const answer = await ask({
    ...who, kind: 'permission', tool, tool_use_id: id, input, ...(options.autonomy ? { autonomy: 'runs' } : {}),
    title: tool === 'Bash' ? 'Run a command' : tool === 'Write' ? `Create ${path.basename(input.file_path)}` : 'Start another agent',
    warnings: [], said: input.command ? input.description || null : null, reason: `${tool} requires approval`,
    allow: 'Yes', always: tool === 'Write' ? 'Yes, allow all edits this session' : "Yes, and don't ask again for this exact command", deny: 'No, and tell Meccha what to do instead',
  });
  if (answer.choice === 'always') rules.add(rule);
  if (answer.choice === 'stop') {
    turn.stop();
    return `User denied ${tool}: the user rejected this tool call and stopped the turn. The tool did not run.`;
  }
  return answer.choice === 'allow' || answer.choice === 'always' ? null : `User denied ${tool}: the tool did not run.${answer.note ? ` The user said: ${answer.note}` : ''}`;
}

// ── Tools ──────────────────────────────────────────────────────────────────

const alive = new Set(); // commands that have not ended
function shell(command, { onLine = () => {} } = {}) {
  const proc = spawn(command, { cwd: options.cwd, shell: true, windowsHide: true, detached: process.platform !== 'win32', env: { ...process.env, NO_COLOR: '1' } });
  let out = '';
  const take = (chunk) => {
    out += chunk;
    onLine(out);
  };
  proc.stdout.on('data', take);
  proc.stderr.on('data', take);
  const done = new Promise((resolve) => {
    proc.on('error', (err) => resolve({ code: 1, out: String(err) }));
    proc.on('close', (code) => resolve({ code, out }));
  }).finally(() => alive.delete(done));
  alive.add(done);
  const kill = () => {
    if (process.platform !== 'win32') {
      try { process.kill(-proc.pid, 'SIGKILL'); } catch {}
    } else spawn(`${process.env.SystemRoot}\\System32\\taskkill.exe`, ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' }).on('error', () => {});
  };
  return { proc, done, kill };
}

const lastLines = (text) => text.trimEnd().split(/\r?\n/).slice(-5);

// The smallest picture there is, for what "the screen" shows.
const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

/** Says how far a search or a page is: the `web` line. */
function web(id, about) {
  const line = { type: 'web', id: `web_${randomUUID()}`, tool_use_id: id, agent_id: null, in_call: null, ...about };
  return (state, fields = {}) => say({ ...line, state, ...fields });
}

const watched = new Set(); // helpers and background commands somebody looks at

/** What a background command printed, whole lines, from `from` on. */
function printed(task, from = task.told || 0) {
  const all = task.out || '';
  const end = task.status === 'running' ? all.lastIndexOf('\n') + 1 : all.length;
  if (end <= from && task.status === 'running' && from) return;
  say({ type: 'job', task_id: task.id, text: all.slice(from, end), from, to: end, size: end, status: task.status });
  Object.defineProperty(task, 'told', { value: end, writable: true, configurable: true });
}

let allowed = Promise.resolve(); // the last helper to ask whether it may start
const TOOLS = {
  async Read({ file_path: name }) {
    if (/\.png$/i.test(name)) {
      const bytes = fs.readFileSync(path.resolve(options.cwd, name));
      return `Image ${path.basename(name)}: PNG, ${bytes.readUInt32BE(16)}x${bytes.readUInt32BE(20)} pixels, ${bytes.length} bytes. Shown below.`;
    }
    return fs.readFileSync(path.resolve(options.cwd, name), 'utf8').split('\n').map((l, i) => `${String(i + 1).padStart(6)}\t${l}`).join('\n');
  },
  /** Only what a playtest set up on this computer: main/playtest-sites.js. */
  async WebSearch({ query }, id) {
    const tell = web(id, { kind: 'search', query });
    tell('asked');
    const { results } = await (await fetch(`${settings().research.searxng_url}/search?q=${encodeURIComponent(query)}&format=json`)).json();
    const list = results.map((r) => ({ title: r.title, url: r.url, text: r.content }));
    tell('found', { place: 'searxng', results: list });
    tell('done', { results: list });
    return `Search results for: ${query}\nSources: searxng (${list.length})\n\n${list.map((r, i) => `${i + 1}. ${r.title}\n   ${r.url}\n   ${r.text}\n   via searxng`).join('\n\n')}`;
  },
  async WebFetch({ url, prompt }, id) {
    const tell = web(id, { kind: 'page', url, wanted: prompt || '' });
    tell('opening');
    const res = await fetch(url);
    if (!res.ok) {
      const note = `WebFetch got HTTP ${res.status} for ${url}.`;
      tell('failed', { note });
      throw new Error(note);
    }
    const html = await res.text();
    const text = html.replace(/^[\s\S]*<body>/, '').replace(/<h(\d)>/g, (_, n) => `\n\n${'#'.repeat(n)} `).replace(/<\/h\d>/g, '\n\n').replace(/<[^>]+>/g, '');
    const taken = text.split('\n').find((l) => /holidays and/.test(l)) || '';
    const at = text.indexOf(taken);
    const page = path.join(folder, `${session}.files`, 'views', `web_${randomUUID()}.json`);
    const title = (/<title>(.*?)<\/title>/.exec(html) || ['', ''])[1];
    fs.mkdirSync(path.dirname(page), { recursive: true });
    fs.writeFileSync(page, JSON.stringify({ url, title, parts: [[text.slice(0, at), false], [taken, true], [text.slice(at + taken.length), false]].filter(([t]) => t).map(([t, is]) => ({ text: t, taken: is })) }));
    tell('read', { title, at: url, page });
    tell('done');
    return taken;
  },
  async Write(input, id, who) {
    const no = await mayI('Write', input, id, who);
    if (no) throw new Error(no);
    fs.writeFileSync(path.resolve(options.cwd, input.file_path), input.content);
    return `Created ${path.basename(input.file_path)} (${input.content.length} bytes).`;
  },
  async Bash(input, id, who) {
    const no = await mayI('Bash', input, id, who);
    if (no) throw new Error(no);
    if (input.run_in_background) {
      const task = { id: `bg_${tasks.size + 1}`, command: input.command, description: input.description || '', status: 'running', started_at: new Date().toISOString(), tail: [] };
      const run = shell(input.command, { onLine: (out) => { task.tail = lastLines(out); task.out = out; if (watched.has(task.id)) printed(task); state(); } });
      Object.defineProperty(task, 'kill', { value: run.kill });
      Object.defineProperty(task, 'out', { value: '', writable: true });
      tasks.set(task.id, task);
      state();
      run.done.then(({ code }) => {
        if (task.status === 'running') task.status = code === 0 ? 'completed' : 'failed';
        if (watched.has(task.id)) printed(task);
        state();
      });
      return `Command started in the background.\nTask ID: ${task.id}`;
    }
    const run = shell(input.command, { onLine: (out) => say({ type: 'progress', tool_use_id: id, tail: lastLines(out) }) });
    turn.onStop(run.kill);
    if (who && who.onStop) who.onStop(run.kill);
    const { code, out } = await run.done;
    const said = `${out.trim() || '(no output)'}\n\nExit code: ${code}`;
    if (code !== 0) throw new Error(said);
    return said;
  },
  async Agent(input, id, who) {
    // One question at a time: an "always" to the first is one to the next.
    allowed = allowed.then(() => mayI('Agent', input, id));
    const no = await allowed;
    if (no) throw new Error(no);
    const agent = { id: `${session}-sub-${agents.size + 1}-${randomUUID().slice(0, 6)}`, parent_id: (who && who.agent_id) || session, agent_type: input.subagent_type || 'general-purpose', description: input.description, model: options.model, status: 'running', started_at: new Date().toISOString() };
    agents.set(agent.id, agent);
    // Its own conversation, and what was said to it since its last step.
    const talk = { messages: [{ role: 'user', content: [{ type: 'text', text: input.prompt }], said: input.prompt }], heard: [] };
    Object.defineProperty(agent, 'talk', { value: talk });
    const own = (role, content, more = {}) => {
      const message = { role, content, ...more };
      talk.messages.push(message);
      if (watched.has(agent.id)) say({ type: 'helper', agent_id: agent.id, event: { type: role, message } });
    };
    const tell = (kind, fields = {}) => say({ type: 'agent', id: agent.id, parent_id: agent.parent_id, kind, ...fields });
    const doing = (what, fields = {}) => tell('activity', { agent_type: agent.agent_type, what, name: null, now: '', is_error: false, ...fields });
    const started = Date.now();
    tell('start', { agent_type: agent.agent_type, description: agent.description, model: agent.model });
    say({ type: 'system', subtype: 'subagent_state', agent_id: agent.id, session_id: session, state: 'running' });
    const results = [];
    const kills = [];
    let stopped = false;
    Object.defineProperty(agent, 'stop', { value: () => { stopped = true; for (const kill of kills) kill(); } });
    const over = () => stopped || turn.stopped;
    const next = () => model({ ask: input.prompt, results, all: JSON.stringify(talk.messages) });
    const blocks = () => steps.flatMap((s) => (s.think ? [{ type: 'thinking', thinking: s.think }] : s.text ? [{ type: 'text', text: s.text }] : []));
    let steps = await next();
    for (let use = steps.find((s) => s.tool); use && !over(); use = steps.find((s) => s.tool)) {
      doing('tool_start', { name: use.tool, now: use.input.description || '' });
      const step = `toolu_${randomUUID().slice(0, 8)}`;
      own('assistant', [...blocks(), { type: 'tool_use', id: step, name: use.tool, input: use.input }]);
      results.push(await TOOLS[use.tool](use.input, step, { agent: agent.agent_type, agent_id: agent.id, onStop: (kill) => kills.push(kill) }).catch((err) => err.message));
      own('user', [{ type: 'tool_result', tool_use_id: step, content: results.at(-1) }], { said: '' });
      for (const words of talk.heard.splice(0)) own('user', [{ type: 'text', text: words }], { said: words, steer: true });
      doing('tool_result', { name: use.tool, now: results.at(-1) });
      steps = over() ? [] : await next();
    }
    tell('activity', { tokens: 21 });
    doing('writing');
    const text = steps.map((s) => s.text || '').join('');
    if (steps.length) own('assistant', blocks());
    for (let i = 0; i < 10 && !over(); i += 1) await wait(60);
    Object.assign(agent, { status: stopped ? 'stopped' : 'done', duration_ms: Date.now() - started, turns: 1, tool_calls: results.length, thinking: '', report: text, entries: [{ kind: 'text', text }] });
    tell('end', { agent_type: agent.agent_type, description: agent.description, status: agent.status, summary: text, duration_ms: agent.duration_ms, turns: 1, tool_calls: results.length });
    state();
    if (stopped) throw new Error('The user stopped this helper.');
    return `${text}\n\n[agent_id: ${agent.id}]`;
  },
  async AskUserQuestion({ questions }, id) {
    const answer = await ask({ kind: 'question', tool_use_id: id, questions: questions.map((q) => ({ header: q.header || '', question: q.question, options: q.options.map((o) => ({ label: o.label, description: o.description || '' })), multi: !!(q.multiSelect || q.multi), other: q.other !== false, secret: false })) });
    if (!answer.answers) throw new Error('Could not get user answers: The user dismissed the question without answering.');
    return `User answers:\n${questions.map((q, i) => `${q.header ? `${q.header} — ` : ''}${q.question}\nAnswer: ${[...(answer.answers[i].labels || []), answer.answers[i].other].filter(Boolean).join(', ')}`).join('\n')}`;
  },
  async ExitPlanMode(input, id) {
    if (options.mode !== 'plan') return 'Plan mode is not active. Continue with implementation.';
    const answer = await ask({
      kind: 'plan', tool: 'ExitPlanMode', tool_use_id: id, input, title: 'Start on this plan?', warnings: [], said: null, reason: 'approve the plan and leave plan mode',
      allow: 'Yes, and ask me about each edit', always: 'Yes, and accept its edits without asking', deny: 'No, keep planning', text: input.plan,
    });
    if (answer.choice !== 'allow' && answer.choice !== 'always') throw new Error(`User denied ExitPlanMode: the plan was not approved and plan mode stays on. Refine the plan.${answer.note ? ` The user said: ${answer.note}` : ''}`);
    options.mode = answer.choice === 'always' ? 'acceptEdits' : 'default';
    state();
    return 'Plan approved. Plan mode is off. You can now implement the plan.';
  },
  /** The one program it knows is sign-in.js of the playtest, and it only plays that. */
  async Terminal({ action, command }, id) {
    if (action === 'start') {
      const no = await mayI('Bash', { command }, id);
      if (no) throw new Error(no);
      return `Started terminal session term_1 running \`${command}\`\n[term_1 · running]\nPassword:`;
    }
    const type = (prompt, text, secret) => ask({ kind: 'input', tool: 'Terminal', tool_use_id: id, title: 'node waits for you', prompt, text: `\`\`\`\n${text}\n\`\`\``, secret });
    const word = await type('Password:', 'Password:', true);
    const name = word.text ? await type('Name:', 'Password:\nName:', false) : {};
    if (!name.text) throw new Error('The user ended the handover.');
    return `The program exited during the handover (exited 0). They typed 2 lines; what it was is not recorded.\nPassword:\nName: ${name.text}\nfor ${name.text}: ${word.text.length} letters`;
  },
  async GoalUpdate({ goal, criteria = [], status = 'active', sends = [] }, id) {
    const before = more.mission || { goal: '', criteria: [] };
    const allowed = [...(before.sends || [])];
    if (sends.length) {
      const note = 'yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked';
      const answer = await ask({
        kind: 'permission', tool: 'GoalUpdate', tool_use_id: id, input: { sends }, title: 'Let this mission send without asking you each time?',
        warnings: [...sends.map((s) => `Sends to ${s.recipient} in ${s.place}: “${s.what}”`), `Y${note.slice(1)}`], said: null, reason: note, allow: 'Yes', always: null, deny: 'No, ask me each time',
      });
      if (answer.choice === 'allow') allowed.push(...sends.map(({ place, recipient }) => ({ place, recipient })));
      if (answer.choice === 'stop') turn.stop();
    }
    more.mission = { goal: goal || before.goal, criteria: criteria.map((c, i) => ({ id: `C${i + 1}`, text: c.text, status: c.status })), phase: status, next: [], blockers: [], sends: allowed };
    state();
    return `Mission: ${more.mission.goal}\nStatus: ${status}`;
  },
  async TodoWrite({ todos }) {
    more.todos = todos;
    state();
    return 'Noted.';
  },
  async Record(input) {
    if (input.do === 'end') {
      const [film] = filmed || [];
      filmed = [];
      state();
      return film ? `The film is finished: ${film.to}` : 'Nothing is recorded.';
    }
    if (input.do !== 'begin') return 'The next chapter began.';
    filmed = [{ name: input.of, to: path.resolve(options.cwd, input.to), goes_on: !!input.goes_on }];
    state();
    return `Recording ${input.of} into ${input.to}.`;
  },
  async Computer(input, id) {
    if (input.action === 'listen') {
      const answer = await ask({ kind: 'permission', tool: 'Computer', tool_use_id: id, input, title: `Listen to ${input.program}`, warnings: [], said: null, reason: '', allow: 'Yes', always: null, deny: 'No' });
      if (answer.choice !== 'allow') throw new Error('User denied Computer: the tool did not run.');
      more.listening = [input.program];
      state();
      return `Listening to ${input.program} goes on.`;
    }
    const dir = path.join(folder, `${session}.files`);
    fs.mkdirSync(dir, { recursive: true });
    const picture = path.join(dir, `view-${Date.now()}.png`);
    fs.writeFileSync(picture, Buffer.from(PIXEL, 'base64'));
    say({ type: 'view', source: 'computer', tool_use_id: id, path: picture, width: 1, height: 1, pointer: [0, 0], what: input.what || 'Look at the screen' });
    return 'The screen shows one pixel.';
  },
};

// ── Turns ──────────────────────────────────────────────────────────────────

async function model(request) {
  const address = String(provider().base_url || '').replace(/\/v1$/, '');
  for (let attempt = 1; ; attempt += 1) {
    try {
      const res = await fetch(`${address}/play`, { method: 'POST', body: JSON.stringify({ all: JSON.stringify(messages), model: options.model, ...request }) });
      return await res.json();
    } catch (err) {
      if (turn && turn.stopped) return [];
      if (attempt > 10) return [{ status: 0, body: String(err.message) }];
      say({ type: 'system', subtype: 'api_retry', attempt, max_retries: 10, error: `network error: connection refused (os error 10061) for url (${address}/v1/messages)`, session_id: session });
      for (let i = 0; i < 20 && turn && !turn.stopped; i += 1) await wait(50);
    }
  }
}

let turn = null; // { id, stopped, stop(), onStop(fn) }
const waiting = []; // { id, text, files, when, why? }
const tellQueue = () => say({ type: 'queue', ids: waiting.map((m) => m.id) });
// As the program names files: on one line, from the folder it works in.
const named = (file) => {
  const near = path.relative(options.cwd, file);
  const shown = near.startsWith('..') || path.isAbsolute(near) ? file : near;
  return /\s/.test(shown) ? `"${shown}"` : `@${shown}`;
};
const words = (m) => [m.text, (m.files || []).map(named).join(' ')].filter(Boolean).join('\n');

let polish = 'on'; // as /polish set it
/** A clearer wording is sent beside the message, or shown first (/polish preview). false: not sent. */
async function polished(message) {
  const clear = 'PLAY: polished words';
  if (polish === 'off') return true;
  if (polish === 'on') {
    notice(`Polished · ${clear}`);
    return true;
  }
  const answer = await ask({
    kind: 'question', about: 'polish', text: clear, polished: clear, original: message.text,
    questions: [{ header: 'Polished prompt', question: 'Send the polished prompt?', options: [{ label: 'Send polished', description: '' }, { label: 'Edit polished', description: 'open it in the composer' }, { label: 'Send as typed', description: '' }], multi: false, other: false }],
  });
  const choice = answer.answers ? answer.answers[0].labels[0] : '';
  if (!choice || choice === 'Edit polished') {
    notice(choice ? 'Edit the polished prompt, then press enter to send it' : 'Not sent · the prompt is back in the composer');
    say({ type: 'draft', text: choice ? clear : message.text });
    return false;
  }
  notice(choice === 'Send polished' ? 'Sent polished' : 'Sent as typed');
  return true;
}
const notice = (message) => say({ type: 'system', subtype: 'status', status: 'notice', message, session_id: session });

/** The person's own hook before each message. False: stopped meanwhile, and the message goes nowhere. */
const hooksOf = () => {
  try {
    return JSON.parse(fs.readFileSync(path.join(configDir, 'settings.json'), 'utf8')).hooks.UserPromptSubmit.flatMap((h) => h.hooks);
  } catch {
    return [];
  }
};
// As the program does: a hook nobody set in Meccha counts once the person has said yes, from the next session on.
const agreed = path.join(configDir, 'agreed.txt');
const isAgreed = ({ command }) => fs.existsSync(agreed) && fs.readFileSync(agreed, 'utf8').split('\n').includes(command);
const hooks = hooksOf().filter(isAgreed);
async function hooked(now) {
  for (const { command } of hooks) {
    const child = spawn(command, { shell: true, cwd: options.cwd, stdio: 'ignore', windowsHide: true });
    await Promise.race([new Promise((resolve) => child.on('close', resolve)), new Promise((resolve) => now.onStop(resolve))]);
    if (now.stopped) return false;
  }
  return true;
}

let introduced = ''; // the session whose `init` was said
const spent = { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 }; // by all replies

async function run(message) {
  const stops = [];
  const denials = []; // of the mode: what the person said no to is not one
  const now = { id: message.id, stopped: false, onStop: (fn) => stops.push(fn) };
  now.stop = () => {
    now.stopped = true;
    for (const id of [...asks.keys()]) closeAsk(id, { choice: 'deny' }, 'stopped');
    for (const fn of stops) fn();
  };
  turn = now;
  const started = Date.now();
  say({ type: 'turn', id: message.id, ...(message.why ? { why: message.why } : {}) });
  if (introduced !== session) say({ type: 'system', subtype: 'init', session_id: session, model: options.model, cwd: options.cwd, tools: Object.keys(TOOLS), mcp_servers: [], permissionMode: options.mode, apiKeySource: 'configured', output_style: 'default', meccha_version: '0.0.0-fake' });
  introduced = session;
  let rounds = 0;
  const resultOf = (subtype, result, bad = false) => ({
    type: 'result', subtype, is_error: bad, duration_ms: Date.now() - started, duration_api_ms: 1, num_turns: rounds, result, session_id: session, total_cost_usd: 0,
    usage: rounds ? { ...spent } : { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 },
    modelUsage: rounds ? { [options.model]: { inputTokens: 1200 * rounds, outputTokens: 40 * rounds, cacheReadInputTokens: 0, cacheCreationInputTokens: 0, webSearchRequests: 0, costUSD: 0 } } : {},
    ...(subtype === 'success' ? { stop_reason: 'end_turn' } : {}), permission_denials: denials,
  });
  if (/^PLAY: polish/.test(message.text) && !(await polished(message))) {
    turn = null;
    say(resultOf('not_sent', ''));
    return state();
  }
  if (!(await hooked(now))) {
    turn = null;
    say({ type: 'draft', text: words(message) });
    say(resultOf('not_sent', ''));
    return state();
  }
  if (message.text) {
    remember({ role: 'user', content: [{ type: 'text', text: words(message) }], said: words(message) });
    say({ type: 'user', message: { role: 'user', content: [{ type: 'text', text: words(message) }] }, session_id: session, parent_tool_use_id: null });
  }
  let ask = words(message);
  let results = [];
  let last = '';
  let outcome = null;
  /** What waits for this turn is no longer waiting. */
  const takeIn = () => {
    const steers = waiting.filter((m) => m.when !== 'next');
    for (const steer of steers) {
      waiting.splice(waiting.indexOf(steer), 1);
      say({ type: 'steered', id: steer.id });
    }
    if (steers.length) tellQueue();
    return steers;
  };
  const steerBy = (steer) => {
    remember({ role: 'user', content: [{ type: 'text', text: words(steer) }], said: words(steer) });
    notice(`Steer ▸ ${words(steer)}`);
    say({ type: 'user', message: { role: 'user', content: [{ type: 'text', text: `<steer>\n${words(steer)}\n</steer>` }] }, session_id: session, parent_tool_use_id: null });
    ask = words(steer);
    results = [];
  };
  while (!outcome) {
    takeIn().forEach(steerBy);
    const steps = await model({ ask, results });
    const refusal = steps.find((s) => s.status !== undefined);
    if (refusal) {
      outcome = resultOf('error_during_execution', `[Provider error: ${refusal.status ? `HTTP ${refusal.status}: ` : ''}${refusal.body}]`, true);
      break;
    }
    const content = [];
    for (const step of steps) {
      if (now.stopped) break;
      if (step.crash !== undefined) process.exit(step.crash);
      if (step.wait) await wait(step.wait); // deaf to a stop, as a step that hangs
      if (step.state) {
        Object.assign(more, step.state);
        state();
      }
      const kind = step.think ? 'thinking' : 'text';
      const all = step.think || step.text;
      if (all) {
        let said = '';
        for (const piece of all.match(/[\s\S]{1,12}/g)) {
          if (now.stopped) break;
          said += piece;
          say({ type: 'stream_event', event: { type: 'content_block_delta', index: content.length, delta: { type: `${kind}_delta`, [kind]: piece } }, session_id: session });
          // A thought comes at once: the playtest counts from the request to the first word.
          if (kind === 'text' || step.pace != null) await wait(step.pace == null ? 4 : step.pace);
        }
        content.push({ type: kind, [kind]: said });
        if (kind === 'text') last = said;
      }
      if (step.tool) content.push({ type: 'tool_use', id: `toolu_${randomUUID().slice(0, 8)}`, name: step.tool, input: step.input || {} });
    }
    // Stopped while it wrote: what was written so far is not said again.
    if (now.stopped) {
      if (content.length) remember({ role: 'assistant', content });
      rounds = 0;
      outcome = resultOf('interrupted', '');
      break;
    }
    // What was said meanwhile is taken in here, and said to the model with the next request.
    const steers = takeIn();
    rounds += 1;
    spent.input_tokens += 1200;
    spent.output_tokens += 40;
    if (content.length) {
      remember({ role: 'assistant', content });
      const usage = { input_tokens: 1200, output_tokens: 40, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 };
      say({ type: 'assistant', message: { type: 'message', role: 'assistant', content, model: options.model, stop_reason: content.some((c) => c.type === 'tool_use') ? 'tool_use' : 'end_turn', usage }, session_id: session, parent_tool_use_id: null });
    }
    const uses = content.filter((c) => c.type === 'tool_use');
    const back = [];
    const run = async (use) => {
      let result;
      let bad = false;
      try {
        if (now.stopped) throw new Error('Stopped.');
        if (!TOOLS[use.name]) throw new Error(`There is no tool ${use.name}.`);
        result = await TOOLS[use.name](use.input, use.id);
      } catch (err) {
        result = err.message;
        bad = true;
        if (/not allowed in this mode/.test(result)) denials.push({ tool_name: use.name, tool_use_id: use.id, tool_input: use.input, reason: result });
      }
      return { type: 'tool_result', tool_use_id: use.id, content: result, is_error: bad };
    };
    // Helpers work side by side, all else one after the other.
    if (uses.every((use) => use.name === 'Agent')) back.push(...(await Promise.all(uses.map(run))));
    else for (const use of uses) back.push(await run(use));
    // Stopped by the person's answer: that call has its result. By Esc: none has.
    const byAnswer = back.some((b) => /stopped the turn/.test(b.content));
    if (back.length && (!now.stopped || byAnswer)) {
      remember({ role: 'user', content: back });
      say({ type: 'user', message: { role: 'user', content: back }, session_id: session, parent_tool_use_id: null });
      results.push(...back.map((b) => String(b.content)));
    }
    if (now.stopped) {
      if (!byAnswer) rounds = 0;
      outcome = resultOf('interrupted', byAnswer ? last : '');
      break;
    }
    steers.forEach(steerBy);
    // The answer is there, and a helper looks at it: for so many ms, or until it is stopped.
    const check = steps.find((s) => s.check);
    if (check && !steers.length && !uses.length) {
      await lookAt(check.check, now);
      if (now.stopped) {
        outcome = resultOf('interrupted', last);
        break;
      }
    }
    if (!steers.length && !uses.length) outcome = resultOf('success', more.mission && more.mission.phase === 'done' ? `${last}\n\nMission report · goal met, confirmed by an independent audit` : last);
  }
  turn = null;
  say(outcome);
  state();
  held = outcome.subtype === 'interrupted';
  if (waiting.length && !held) {
    const next = waiting.shift();
    tellQueue();
    run(next);
  }
}

async function lookAt(ms, now) {
  say({ type: 'system', subtype: 'status', status: 'notice', checking: true, message: 'Checking the result before you see it · independent critic (round 1 of 2)', session_id: session });
  const id = `${session}-sub-${agents.size + 1}-${randomUUID().slice(0, 6)}`;
  const about = { agent_type: 'critic', description: 'Look at the result', model: options.model };
  agents.set(id, { id, parent_id: session, ...about, status: 'running', started_at: new Date().toISOString() });
  say({ type: 'agent', id, parent_id: session, kind: 'start', ...about });
  state();
  for (const end = Date.now() + ms; Date.now() < end && !now.stopped; ) await wait(40);
  agents.get(id).status = 'done';
  say({ type: 'agent', id, parent_id: session, kind: 'end', ...about, status: now.stopped ? 'stopped' : 'done', summary: '', duration_ms: ms, turns: 1, tool_calls: 0 });
  state();
}

let held = false; // after a stop messages wait until the person writes again

function take(message) {
  held = false;
  waiting.push(message);
  if (turn) return tellQueue();
  const next = waiting.shift();
  if (next !== message) tellQueue();
  return run(next);
}

// ── Commands ───────────────────────────────────────────────────────────────

// What the real program said to each line, once: { line: [its output lines] }.
const recorded = (() => {
  const out = { answers: {}, commands: [] };
  const dir = path.join(__dirname, 'fixtures', 'live');
  for (const name of fs.readdirSync(dir)) {
    const lines = new Map(); // id -> line
    for (const text of fs.readFileSync(path.join(dir, name), 'utf8').split('\n').filter(Boolean)) {
      const { in: to, out: from } = JSON.parse(text);
      if (to && to.type === 'command' && !out.answers[to.line]) lines.set(to.id, to.line);
      if (from && from.type === 'output' && lines.has(from.id)) (out.answers[lines.get(from.id)] ||= []).push(from);
      if (from && from.type === 'got' && from.what === 'commands' && from.value) out.commands = from.value;
    }
  }
  return out;
})();
const COMMANDS = [
  ...recorded.commands,
  { name: '/key', description: 'Change the key of the model server', group: 'Setup', subcommands: [] },
  { name: '/skill [words]', description: 'A skill of this folder', group: 'Skills', subcommands: [] },
];

let lessons = []; // [{ id, text }]
let before = null; // the lessons before the last change
let mind = null;
const lessonOf = (text) => ({ id: require('node:crypto').createHash('sha256').update(text).digest('hex').slice(0, 6), text });

async function command({ id, line }) {
  // As the program does: words, then the facts, then that it is done.
  const tell = (markdown) => say({ type: 'output', id, markdown: `${markdown}\n\n`, done: false });
  const facts = (data) => say({ type: 'output', id, markdown: '', data, done: false });
  const done = (ok = true) => say({ type: 'output', id, markdown: '', done: true, ok });
  const good = (words) => { tell(`✓ ${words}`); done(); };
  const bad = (words) => { tell(`✗ ${words}`); done(false); };
  const learn = (text) => {
    before = lessons;
    lessons = [lessonOf(text), ...lessons];
    good('Remembered · kept for this folder · /memory shows it');
  };
  if (line.startsWith('!')) {
    const running = shell(line.slice(1));
    commands.set(id, running.kill);
    const { code, out } = await running.done;
    commands.delete(id);
    tell(out.trim() ? `\`\`\`\n${out.trimEnd()}\n\`\`\`` : 'No output');
    if (code) tell(`✗ Exit code ${code}`);
    facts({ command: line.slice(1), exit_code: code, saved: null, kind: 'shell' });
    return done(code === 0);
  }
  if (line.startsWith('#')) return learn(line.slice(1).trim());
  const [, name, rest = ''] = /^\/(\S+)\s*([\s\S]*)$/.exec(line) || [];
  if (name === 'learn') return learn(rest);
  if (name === 'security' && rest === 'settings') {
    const left = hooksOf().filter((hook) => !isAgreed(hook));
    if (!left.length) return good('Everything in your settings is yours; nothing is left out');
    const answer = await ask({ kind: 'question', title: 'New in your settings', text: `These did not come in through Meccha.\n\n${left.map((hook) => `runs ${hook.command}`).join('\n')}`, questions: [{ header: '', question: '', other: false, options: [{ label: 'Leave them out', description: '' }, { label: 'Take them', description: 'If you wrote them yourself, or want them' }] }] });
    if (!answer.answers || answer.answers[0].labels[0] !== 'Take them') return good('Left out · it stays in the file and does nothing');
    fs.appendFileSync(agreed, left.map((hook) => `${hook.command}\n`).join(''));
    return good('Taken · it counts from the next session');
  }
  if (name === 'memory' && process.env.MECCHA_PLAY_MEMORY) {
    // For the memory view: a whole memory that can be worked with. `/memory play 300` begins another.
    const [, count] = /^play (\d+)$/.exec(rest) || [];
    if (count || !mind) mind = require('./memory-graph.js').mind(Number(count || process.env.MECCHA_PLAY_MEMORY));
    if (count) return good('Begun');
    const { markdown, data, ok = true } = mind(line);
    if (markdown) tell(markdown);
    if (data) facts(data);
    return done(ok);
  }
  if (name === 'memory' && /^(forget|change|undo)\b|^$/.test(rest)) {
    const [act, of, ...words] = rest.split(' ');
    const known = lessons.some((l) => l.id === of);
    if (act === 'undo') {
      [lessons, before] = [before || lessons, null];
      return good('Taken back');
    }
    if (act && !known) return bad(`Nothing is remembered under the id ${of} · /memory lists what is`);
    if (act) before = lessons;
    if (act === 'forget') {
      lessons = lessons.filter((l) => l.id !== of);
      return good('Forgot it · /memory undo takes it back');
    }
    if (act === 'change') {
      lessons = lessons.map((l) => (l.id === of ? lessonOf(words.join(' ')) : l));
      return good('Changed · /memory undo takes it back');
    }
    if (lessons.length) {
      tell('## Memory\n\nKept on this machine.');
      tell(lessons.map((l) => `- ${l.text}`).join('\n'));
      facts({
        items: lessons.map((l) => ({ id: l.id, section: 'You asked me to', text: l.text, about: 'here · today', look: false, path: path.join(folder, 'memory', 'feedback.md'), change: `/memory change ${l.id} `, actions: [{ label: 'Read', line: `/memory read ${l.id}` }, { label: 'Everywhere', line: `/memory move ${l.id}` }, { label: 'Forget', line: `/memory forget ${l.id}` }] })),
        kind: 'memory',
      });
      return done();
    }
  }
  if (name === 'key') {
    const answer = await ask({ kind: 'input', prompt: 'The key of your model server', secret: true });
    return answer.text ? good(`A key of ${answer.text.length} characters came.`) : bad('Nothing was changed.');
  }
  if (name === 'polish' && /^(on|preview|off)$/.test(rest)) {
    polish = rest;
    return good(`Prompt polish ${rest}`);
  }
  if (name === 'clear') {
    const old = session;
    session = randomUUID();
    messages = [];
    titled = false;
    good(`New session · previous saved as ${old.slice(0, 8)}`);
    return state();
  }
  if (name === 'rewind' && messages.some((m) => m.said)) {
    const points = messages.filter((m) => m.said).map((m) => ({ m, id: `p${lessonOf(m.said + messages.indexOf(m)).id}` })).reverse();
    const [of, what] = rest.split(' ');
    const point = points.find((p) => p.id === of);
    if (of && !point) return bad(`There is no point ${of}`);
    if (!of) {
      tell('## Rewind\n\nGo back to before one of your messages: the conversation, the files, or both.');
      facts({ points: points.map((p) => ({ id: p.id, prompt: p.m.said, time: new Date().toISOString(), changes: 0, files: [], actions: [{ label: 'Conversation only', line: `/rewind ${p.id} conversation` }] })), kind: 'rewind' });
      return done();
    }
    if (what !== 'conversation') return bad('Only the conversation can go back here');
    messages = messages.slice(0, messages.indexOf(point.m));
    tell(`✓ Rewound to before "${point.m.said}" · conversation`);
    say({ type: 'draft', text: point.m.said });
    return done();
  }
  if (name === 'compact') {
    tell(`✓ Compacted ${messages.length} earlier messages`);
    facts({ messages: messages.length, summary_chars: null, used: 2356, window: 32768, kind: 'compact' });
    return done();
  }
  if (name === 'mission' && /^PLAY: /.test(rest)) {
    tell('✓ Mission started · Meccha works until an audit confirms the goal is met');
    more.mission = { goal: rest, criteria: [], phase: 'active', next: [], blockers: [] };
    await take({ id, text: rest, when: 'next' });
    return done();
  }
  if (name === 'mission' && rest === 'sending off' && more.mission) {
    more.mission = { ...more.mission, sends: [] };
    good('Everything this mission sends waits for you again');
    return state();
  }
  if (name === 'mission' && rest === 'clear' && more.mission) {
    more.mission = null;
    good('Mission cleared · todos and tasks remain');
    return state();
  }
  if (name === 'skill') {
    await take({ id, text: rest, when: 'next' });
    return done();
  }
  const [answers] = [recorded.answers[line]];
  if (answers) return answers.forEach((event) => say({ ...event, id }));
  bad(`Unknown command /${name} · /help lists commands`);
}
const commands = new Map(); // id -> kill

// Speaking: invented words, at the pace of speech.
let speech = null;
function dictate({ id, do: what }) {
  const tell = (event) => say({ type: 'dictation', id, event });
  if (what === 'start') {
    if (speech) return tell({ type: 'error', kind: 'busy', message: 'Meccha is listening already', fix: 'Finish that first', text: '' });
    const words = 'look at the tide tables'.split(' ');
    speech = { id, heard: '' };
    tell({ type: 'state', state: 'preparing' });
    tell({ type: 'state', state: 'listening' });
    speech.timer = setInterval(() => {
      tell({ type: 'levels', levels: [0.2, 0.6, 0.4] });
      if (words.length) speech.heard = `${speech.heard} ${words.shift()}`.trim();
      tell({ type: 'text', settled: speech.heard, changing: '', text: speech.heard });
    }, 50);
    return;
  }
  if (!speech || speech.id !== id || (what === 'cancel' && id.includes('hangs'))) return;
  clearInterval(speech.timer);
  const { heard } = speech;
  speech = null;
  tell(what === 'cancel' ? { type: 'cancelled', text: heard } : { type: 'final', text: heard, doubts: [], send: false });
}

// Voice mode: nobody speaks. One whose id says so does not listen to its end.
let talks = null;
function talk({ id, do: what }) {
  const tell = (event) => say({ type: 'talk', id, event });
  if (what === 'start') {
    if (talks) return tell({ type: 'error', kind: 'busy', message: 'Meccha is listening already', fix: 'Finish that first', text: '' });
    talks = id;
    tell({ type: 'state', state: 'preparing' });
    return tell({ type: 'state', state: 'listening' });
  }
  if (what !== 'stop' || id.includes('hangs')) return;
  setTimeout(() => {
    if (talks === id) talks = null;
    tell({ type: 'ended' });
  }, 30);
}

// ── Lines in ───────────────────────────────────────────────────────────────

function hear(line) {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  if (msg.type === 'user') take({ id: msg.id, text: msg.text || '', files: msg.files, when: msg.when || 'now' });
  else if (msg.type === 'unqueue') {
    const at = waiting.findIndex((m) => m.id === msg.id);
    if (at >= 0) waiting.splice(at, 1);
    tellQueue();
  } else if (msg.type === 'interrupt') {
    if (turn) turn.stop();
    more.listening = [];
    if (filmed) filmed = [];
    state();
    for (const kill of commands.values()) kill();
  } else if (msg.type === 'dictate') dictate(msg);
  else if (msg.type === 'talk') talk(msg);
  else if (msg.type === 'answer') closeAsk(msg.id, msg);
  else if (msg.type === 'command') command(msg);
  else if (msg.type === 'set') {
    if (options.autonomy && ['default', 'acceptEdits', 'sandbox'].includes(msg.mode)) options.autonomy = 'ask';
    if ('autonomy' in msg) options.autonomy = msg.autonomy || 'ask';
    for (const name of ['mode', 'model', 'effort']) if (msg[name] !== undefined) options[name] = msg[name] === null && name === 'model' ? provider().model || 'play-large' : msg[name];
    say(stateNow());
    if (msg.autonomy === 'full' && !['plan', 'dontAsk'].includes(options.mode)) for (const [id, becomes] of settled) if (becomes === 'runs') closeAsk(id, { choice: 'allow' }, 'autonomy');
  } else if (msg.type === 'get') {
    const value = {
      commands: () => COMMANDS,
      state: () => stateNow(),
      models: () => [{ id: 'play-large' }, { id: 'play-small' }],
      agent: () => agents.get(msg.agent_id),
      agents: () => [...agents.values()],
      output: () => tasks.has(msg.task_id) && { text: tasks.get(msg.task_id).out.slice(0, msg.before), from: 0 },
    }[msg.what];
    say({ type: 'got', id: msg.id, what: msg.what, ...(value && value() ? { value: value() } : { error: `there is no helper ${msg.agent_id || ''}` }) });
  } else if (msg.type === 'watch') {
    const id = msg.agent_id || msg.task_id;
    if (msg.on === false) return void watched.delete(id);
    const agent = agents.get(msg.agent_id);
    const task = tasks.get(msg.task_id);
    if (agent || task) watched.add(id);
    if (task) printed(task, 0);
    else if (msg.task_id) say({ type: 'job', task_id: id, error: `there is no background command ${id}` });
    else if (agent) say({ type: 'helper', agent_id: id, whole: { ...agent, prompt: agent.talk.messages[0].said, messages: agent.talk.messages } });
    else say({ type: 'helper', agent_id: id, whole: null, error: `there is no helper ${id}` });
  } else if (msg.type === 'tell') {
    const agent = agents.get(msg.agent_id);
    const works = agent && agent.status === 'running';
    if (works) agent.talk.heard.push(msg.text);
    say({ type: 'got', id: msg.id, what: 'tell', ...(works ? { value: true } : { error: 'This helper is done' }) });
  } else if (msg.type === 'show_window') {
    say({ type: 'got', id: msg.id, what: 'show_window', ...(msg.window === 7 ? { value: true } : { error: 'Meccha has not worked in this window' }) });
  } else if (msg.type === 'stop') {
    const task = tasks.get(msg.task_id);
    const agent = agents.get(msg.task_id);
    if (agent && agent.stop) agent.stop();
    if (task) {
      task.status = 'stopped';
      task.kill();
      state();
    }
  }
}

function leave() {
  if (turn) turn.stop();
  for (const kill of commands.values()) kill();
  for (const task of tasks.values()) if (task.status === 'running') task.kill();
  Promise.race([Promise.all([wait(150), ...alive]), wait(4000)]).then(() => process.exit(0));
}

load();
say({ type: 'ready', protocol: 1, version: '0.0.0-fake', session_id: session });
say(stateNow());
let rest = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  const lines = (rest + chunk).split('\n');
  rest = lines.pop();
  for (const line of lines) if (line.trim()) hear(line);
});
process.stdin.on('end', leave);
process.stdout.on('error', () => process.exit(1));
