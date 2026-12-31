'use strict';

// Speaks the contract of `meccha live` (docs/LIVE.md) without being Meccha:
// a small session with a few simple tools, for the unit tests and for the
// playtest while the real program has no `live`. What the model says comes
// from the scripted server (main/playtest-server.js, POST /play), so the same
// script drives this and the real thing. Sessions are written as the CLI
// writes them: `meccha sessions` and `--resume` in a terminal read them.
//
// Steps the script may give beside the server's own: { state }, { view },
// { crash: code }. Commands: /memory, /learn, /plugins (asks), /key (asks for a secret), /clear,
// /rewind, /compact, /crash, /skill words (a turn), !shell, #lesson.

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
const provider = () => {
  try {
    return JSON.parse(fs.readFileSync(path.join(configDir, 'config.json'), 'utf8')).provider || {};
  } catch {
    return {};
  }
};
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
const more = { todos: [], mission: null }; // what a script sets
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
  context: { used: 1200 + JSON.stringify(messages).length, window: 200000 },
  tasks: [...tasks.values()].map(({ proc, ...t }) => t),
  agents: [...agents.values()].map(({ id, parent_id, agent_type, description, model, status, started_at }) => ({ id, parent_id, agent_type, description, model, status, started_at, tool_calls: 0 })),
  title: options.title || null,
  trust: trusted() ? 'trusted' : 'restricted',
  ...more,
});
let due = null;
/** On any change, at most five a second. */
const state = () => {
  if (!due) due = setTimeout(() => { due = null; say(stateNow()); }, 60);
};

// ── Asking ─────────────────────────────────────────────────────────────────

const asks = new Map(); // id -> resolve
let asked = 0;
function ask(fields) {
  asked += 1;
  const id = `a${asked}`;
  say({ type: 'ask', id, agent: null, warnings: [], said: '', reason: '', always: null, ...fields });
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
async function mayI(tool, input, id) {
  const { mode } = options;
  const inside = input.file_path && !path.relative(options.cwd, path.resolve(options.cwd, input.file_path)).startsWith('..');
  const rule = `${tool}(${input.command || input.file_path || ''})`;
  if (mode === 'bypassPermissions' || rules.has(rule) || (mode === 'acceptEdits' && tool === 'Write' && inside)) return null;
  if (mode === 'plan' || mode === 'dontAsk') return 'This is not allowed in this mode.';
  const answer = await ask({
    kind: 'permission', tool, tool_use_id: id, input,
    title: tool === 'Bash' ? 'Run a command' : 'Write a file',
    said: input.description || '',
    always: "Yes, and don't ask again for this exact command",
  });
  if (answer.choice === 'always') rules.add(rule);
  if (answer.choice === 'stop') turn.stop();
  return answer.choice === 'allow' || answer.choice === 'always' ? null : `The person said no.${answer.note ? ` ${answer.note}` : ''}`;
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

const TOOLS = {
  async Read({ file_path: name }) {
    return fs.readFileSync(path.resolve(options.cwd, name), 'utf8').split('\n').map((l, i) => `${String(i + 1).padStart(6)}\t${l}`).join('\n');
  },
  async Write(input, id) {
    const no = await mayI('Write', input, id);
    if (no) throw new Error(no);
    fs.writeFileSync(path.resolve(options.cwd, input.file_path), input.content);
    return `Wrote ${input.file_path}`;
  },
  async Bash(input, id) {
    const no = await mayI('Bash', input, id);
    if (no) throw new Error(no);
    if (input.run_in_background) {
      const task = { id: `bash_${tasks.size + 1}`, command: input.command, status: 'running', tail: [] };
      const run = shell(input.command, { onLine: (out) => { task.tail = lastLines(out); state(); } });
      Object.defineProperty(task, 'kill', { value: run.kill });
      tasks.set(task.id, task);
      state();
      run.done.then(({ code }) => {
        if (task.status === 'running') task.status = code === 0 ? 'completed' : 'failed';
        state();
      });
      return `Started background command ${task.id}`;
    }
    const run = shell(input.command, { onLine: (out) => say({ type: 'progress', tool_use_id: id, tail: lastLines(out) }) });
    turn.onStop(run.kill);
    const { code, out } = await run.done;
    if (code !== 0) throw new Error(out || `Exit code ${code}`);
    return out;
  },
  async Agent(input, id) {
    const agent = { id: `${session}-sub-${agents.size + 1}`, parent_id: null, agent_type: input.subagent_type || 'general-purpose', description: input.description, model: options.model, status: 'running', started_at: new Date().toISOString() };
    agents.set(agent.id, agent);
    const tell = (kind, fields = {}) => say({ type: 'agent', id: agent.id, parent_id: null, kind, agent_type: agent.agent_type, ...fields });
    const started = Date.now();
    tell('start', { description: agent.description, model: agent.model });
    say({ type: 'system', subtype: 'subagent_state', agent_id: agent.id, state: 'running', session_id: session });
    const steps = await model({ ask: input.prompt, results: [] });
    tell('activity', { what: 'tool_start', name: 'Read', now: 'notes.txt', is_error: false });
    tell('activity', { tokens: 1240 });
    const text = steps.map((s) => s.text || '').join('');
    for (let i = 0; i < 10 && !turn.stopped; i += 1) await wait(60);
    Object.assign(agent, { status: 'done', duration_ms: Date.now() - started, prompt: input.prompt, report: text, entries: [{ kind: 'text', text }] });
    tell('end', { description: agent.description, status: 'done', summary: text.slice(0, 120), duration_ms: agent.duration_ms, turns: 1, tool_calls: 0 });
    state();
    return `${text}\n\n[agent_id: ${agent.id}]`;
  },
  async AskUserQuestion({ questions }, id) {
    const answer = await ask({ kind: 'question', tool: 'AskUserQuestion', tool_use_id: id, title: 'Meccha asks', questions });
    if (!answer.answers) throw new Error('No answer came.');
    return questions.map((q, i) => `${q.question}: ${[...(answer.answers[i].labels || []), answer.answers[i].other].filter(Boolean).join(', ')}`).join('\n');
  },
  async ExitPlanMode({ plan }, id) {
    const answer = await ask({ kind: 'plan', tool: 'ExitPlanMode', tool_use_id: id, title: 'Read the plan', text: plan });
    if (answer.choice !== 'allow' && answer.choice !== 'always') throw new Error(`Not yet.${answer.note ? ` ${answer.note}` : ''}`);
    options.mode = 'acceptEdits';
    state();
    return 'The plan is approved.';
  },
  async TodoWrite({ todos }) {
    more.todos = todos;
    state();
    return 'Noted.';
  },
  async Computer(input, id) {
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
const words = (m) => [m.text, ...(m.files || []).map((f) => `@${f}`)].filter(Boolean).join('\n');

/** As with "ask me" in the settings: the clearer prompt is shown before anything goes to the model. false: not sent. */
async function polished(message) {
  const clear = 'PLAY: polished words';
  const answer = await ask({ kind: 'question', title: 'Polished prompt', text: clear, questions: [{ header: '', question: 'Send the polished prompt?', other: false, options: [{ label: 'Send polished' }, { label: 'Edit polished' }, { label: 'Send as typed' }] }] });
  const choice = answer.answers ? answer.answers[0].labels[0] : '';
  if (!choice || choice === 'Edit polished') {
    say({ type: 'draft', text: choice ? clear : message.text });
    return false;
  }
  if (choice === 'Send polished') message.text = clear;
  return true;
}

async function run(message) {
  const stops = [];
  const now = { id: message.id, stopped: false, onStop: (fn) => stops.push(fn) };
  now.stop = () => {
    now.stopped = true;
    for (const id of [...asks.keys()]) closeAsk(id, { choice: 'deny' }, 'stopped');
    for (const fn of stops) fn();
  };
  turn = now;
  const started = Date.now();
  say({ type: 'turn', id: message.id, ...(message.why ? { why: message.why } : {}) });
  say({ type: 'system', subtype: 'init', session_id: session, model: options.model, cwd: options.cwd, tools: Object.keys(TOOLS), mcp_servers: [], permissionMode: options.mode, meccha_version: '0.0.0-fake' });
  if (/^PLAY: polish/.test(message.text) && !(await polished(message))) {
    turn = null;
    say({ type: 'result', subtype: 'not_sent', is_error: false, duration_ms: 1, num_turns: 0, result: '', session_id: session, permission_denials: [] });
    return state();
  }
  if (message.text) {
    remember({ role: 'user', content: [{ type: 'text', text: words(message) }], said: words(message) });
    say({ type: 'user', message: { role: 'user', content: [{ type: 'text', text: words(message) }] }, session_id: session, parent_tool_use_id: null });
  }
  const end = (subtype, result) => ({ type: 'result', subtype, is_error: subtype.startsWith('error'), duration_ms: Date.now() - started, num_turns: rounds, result, session_id: session, total_cost_usd: 0, usage: { input_tokens: 1200, output_tokens: 40 }, permission_denials: denials });
  const denials = [];
  let rounds = 0;
  let ask = words(message);
  let results = [];
  let last = '';
  let outcome = null;
  while (!outcome) {
    rounds += 1;
    const steps = await model({ ask, results });
    const refusal = steps.find((s) => s.status !== undefined);
    if (refusal) {
      outcome = end('error_during_execution', `[Provider error: ${refusal.status ? `HTTP ${refusal.status}: ` : ''}${refusal.body}]`);
      break;
    }
    const content = [];
    for (const step of steps) {
      if (now.stopped) break;
      if (step.crash !== undefined) process.exit(step.crash);
      if (step.wait) await wait(step.wait);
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
          say({ type: 'stream_event', event: { type: 'content_block_delta', index: content.length, delta: { type: `${kind}_delta`, [kind]: piece } }, session_id: session, parent_tool_use_id: null });
          await wait(step.pace == null ? 4 : step.pace);
        }
        content.push({ type: kind, [kind]: said });
        if (kind === 'text') last = said;
      }
      if (step.tool) content.push({ type: 'tool_use', id: `toolu_${randomUUID().slice(0, 8)}`, name: step.tool, input: step.input || {} });
    }
    if (content.length) {
      remember({ role: 'assistant', content });
      say({ type: 'assistant', message: { type: 'message', role: 'assistant', content, model: options.model }, session_id: session, parent_tool_use_id: null });
    }
    const uses = content.filter((c) => c.type === 'tool_use');
    const back = [];
    for (const use of uses) {
      let result;
      let bad = false;
      try {
        if (now.stopped) throw new Error('Stopped.');
        if (!TOOLS[use.name]) throw new Error(`There is no tool ${use.name}.`);
        result = await TOOLS[use.name](use.input, use.id);
      } catch (err) {
        result = err.message;
        bad = true;
        if (/^(The person said no|This is not allowed|Not yet)/.test(result)) denials.push({ tool_name: use.name, tool_use_id: use.id, tool_input: use.input, reason: result });
      }
      back.push({ type: 'tool_result', tool_use_id: use.id, content: result, is_error: bad });
    }
    if (back.length) {
      remember({ role: 'user', content: back });
      say({ type: 'user', message: { role: 'user', content: back }, session_id: session, parent_tool_use_id: null });
      results.push(...back.map((b) => String(b.content)));
    }
    if (now.stopped) {
      outcome = end('interrupted', last);
      break;
    }
    const steers = waiting.filter((m) => m.when !== 'next');
    for (const steer of steers) {
      waiting.splice(waiting.indexOf(steer), 1);
      say({ type: 'steered', id: steer.id });
      remember({ role: 'user', content: [{ type: 'text', text: words(steer) }], said: words(steer) });
      ask = words(steer);
      results = [];
    }
    if (steers.length) tellQueue();
    else if (!uses.length) outcome = end('success', last);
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

const COMMANDS = [
  { name: 'memory', description: 'What Meccha remembers here', kind: 'command' },
  { name: 'compact', description: 'Summarize the chat to make room', kind: 'command' },
  { name: 'clear', description: 'Start over with an empty chat', kind: 'command' },
  { name: 'rewind', description: 'Go back to before a message', kind: 'command' },
  { name: 'key', description: 'Change the key of the model server', kind: 'command' },
  { name: 'skill', description: 'A skill of this folder', kind: 'skill', argument_hint: '[words]' },
];

const lessons = []; // [{ id, text }]
let forgotten = null;
async function command({ id, line }) {
  const done = (markdown, extra = {}) => say({ type: 'output', id, markdown, done: true, ok: true, ...extra });
  if (line.startsWith('!')) {
    let told = 0;
    say({ type: 'output', id, markdown: '```text\n', done: false });
    const running = shell(line.slice(1), { onLine: (out) => { say({ type: 'output', id, markdown: out.slice(told), done: false }); told = out.length; } });
    commands.set(id, running.kill);
    const { code, out } = await running.done;
    commands.delete(id);
    done(`${out.slice(told)}\n\`\`\``, { ok: code === 0 });
    return;
  }
  if (line.startsWith('#')) return done(`Noted: ${line.slice(1).trim()}`);
  const [, name, rest = ''] = /^\/(\S+)\s*([\s\S]*)$/.exec(line) || [];
  if (name === 'learn') {
    lessons.push({ id: `n${lessons.length + 1}`, text: rest });
    return done('Remembered.');
  }
  if (name === 'memory') {
    const [, act, of] = /^(forget|undo)\s*(\S*)$/.exec(rest) || [];
    if (act === 'undo' && forgotten) lessons.push(forgotten);
    if (act === 'forget') {
      forgotten = lessons.find((l) => l.id === of) || null;
      if (!forgotten) return done(`Nothing is remembered under the id ${of}`, { ok: false });
      lessons.splice(lessons.indexOf(forgotten), 1);
    }
    if (act) return done(act === 'undo' ? 'Taken back.' : 'Forgotten.');
    const items = lessons.map((l) => ({ id: l.id, section: 'You asked for', text: l.text, about: 'just now', look: false, change: `/memory change ${l.id} `, actions: [{ label: 'Forget', line: `/memory forget ${l.id}` }] }));
    // As the program does: the facts first, then its words.
    say({ type: 'output', id, markdown: '', data: { kind: 'memory', items }, done: false });
    return done(items.length ? items.map((i) => `- ${i.text}`).join('\n') : '**Memory**\n\nNothing is remembered for this folder yet.');
  }
  if (name === 'plugins') {
    const answer = await ask({ kind: 'question', title: 'It starts a program', questions: [{ header: 'Plugin', question: 'Install it?', other: false, options: [{ label: 'Install' }, { label: 'Leave it' }] }] });
    return done(answer.answers && answer.answers[0].labels[0] === 'Install' ? 'Installed.' : 'Nothing was installed.', { ok: !!answer.answers });
  }
  if (name === 'key') {
    const answer = await ask({ kind: 'input', prompt: 'The key of your model server', secret: true });
    return answer.text ? done(`A key of ${answer.text.length} characters came.`) : done('Nothing was changed.', { ok: false });
  }
  if (name === 'crash') process.exit(Number(rest) || 3);
  if (name === 'clear') {
    session = randomUUID();
    messages = [];
    titled = false;
    say({ type: 'system', subtype: 'init', session_id: session, model: options.model, cwd: options.cwd });
    return done('A new chat.\n');
  }
  if (name === 'rewind') {
    const at = messages.findLastIndex((m) => m.said);
    if (at < 0) return done('There is nothing to go back to.\n', { ok: false });
    const { said } = messages[at];
    messages = messages.slice(0, at);
    say({ type: 'draft', text: said });
    return done('Back to before that message.\n');
  }
  if (name === 'compact') {
    say({ type: 'system', subtype: 'compact_boundary', session_id: session });
    return done('The chat is summarized.\n');
  }
  if (name === 'skill') {
    done('');
    return take({ id, text: rest, when: 'next' });
  }
  done(`Unknown command: /${name}\n`, { ok: false });
}
const commands = new Map(); // id -> kill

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
    for (const kill of commands.values()) kill();
  } else if (msg.type === 'answer') closeAsk(msg.id, msg);
  else if (msg.type === 'command') command(msg);
  else if (msg.type === 'set') {
    for (const name of ['mode', 'model', 'effort']) if (msg[name] !== undefined) options[name] = msg[name];
    say(stateNow());
  } else if (msg.type === 'get') {
    const value = {
      commands: () => COMMANDS,
      state: () => stateNow(),
      models: () => [{ id: 'play-large' }, { id: 'play-small' }],
      agent: () => agents.get(msg.agent_id),
    }[msg.what];
    say({ type: 'got', id: msg.id, what: msg.what, ...(value && value() ? { value: value() } : { error: `there is no ${msg.what} ${msg.agent_id || ''}`.trim() }) });
  } else if (msg.type === 'show_window') {
    say({ type: 'got', id: msg.id, what: 'show_window', ...(msg.window === 'w7' ? { value: true } : { error: 'This window is no longer there.' }) });
  } else if (msg.type === 'stop') {
    const task = tasks.get(msg.task_id);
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
