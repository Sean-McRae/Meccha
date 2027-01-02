'use strict';

// Live sessions: every open chat is one `meccha live` process that speaks the
// contract of docs/LIVE.md over its pipes. It starts with the first message or
// command, stays while the app runs, and is started again with `--resume` when
// it is needed after it was closed or broke down.
//
// A Meccha program from before `live` still works, one process per reply: the
// lines it lacks are added here, so that the window knows one way only.

const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');

const { app } = require('electron');
const cli = require('./cli.js');
const incognito = require('./incognito.js');
const provider = require('./provider.js');
const { handle, send, text, errorText } = require('./ipc.js');

const timing = {
  frame: 16, // ms between two messages to the window while text streams
  force: 500, // one that is ended by force may save what it has
  fence: 3000, // it says in this time what of the waiting messages it still has
  grace: 5000, // a process has to stop its commands and save its session
  interrupt: 12000, // a turn has to end after it was told to stop
  talk: 4000, // the microphone has to be closed after the end of voice mode
  idle: 30 * 60000, // nothing asked, said or running: the process may go
  answer: 15000, // `get`
};

// chat id -> { chat, run, proc, full, quiet, unheard, dictation, opts, turn, asks, commands, gets, state, queue, connection, closing, stale, last, gone }
const sessions = new Map();
const opening = new Map(); // chat id -> promise
let runs = 0;
const AUTONOMY = ['ask', 'full']; // in programs and in the browser

// ── The program ────────────────────────────────────────────────────────────

let standIn = null; // { file, args, env }: tests and the playtest put their own here
let known = { key: '', full: false };

/** How to start a session: { file, args, full }. Asked of the program once, without starting one. */
async function program() {
  if (standIn) return { full: true, ...standIn };
  const file = cli.binaryToStart();
  let key = file;
  try {
    key = `${file} ${fs.statSync(file).mtimeMs}`;
  } catch {}
  if (known.key !== key) {
    // An older one takes `live` for the words of a prompt, and shows its own help.
    const res = await cli.runCli(['live', '--help'], 10000);
    if (res.timedOut) return { file, args: [], full: false };
    known = { key, full: /\bmeccha(\.exe)? live\b/i.test(res.stdout) };
  }
  return { file, args: known.full ? ['live'] : [], full: known.full };
}

/** What every way of starting takes. */
function commonArgs({ cwd, sessionId, copy, mode, model, effort }) {
  const args = [];
  if (cli.MODES.has(mode)) args.push(`--permission-mode=${mode}`);
  if (typeof model === 'string' && model.trim()) args.push(`--model=${model.trim()}`);
  if (cli.EFFORTS.has(effort)) args.push(`--effort=${effort}`);
  args.push(`--cwd=${cwd}`);
  if (typeof sessionId === 'string' && /^[\w-]+$/.test(sessionId)) args.push(`--resume=${sessionId}`, ...(copy ? ['--fork-session'] : []));
  return args;
}

/** The command line for one message to an older program. The words themselves go through stdin. */
const onceArgs = (opts) => ['-p', '--output-format', 'stream-json', '--include-partial-messages', '--no-color', ...commonArgs(opts)];

/** An older program reads files by path: @paths under the words. */
const withFiles = (words, files) => [words, files.map((f) => `@${/\s/.test(f) ? `"${f}"` : f}`).join('\n')].filter(Boolean).join('\n\n');

const failed = (title, detail, action) => ({ error: `${title}. ${detail}`, failure: { title, detail, action } });

/** Text that arrived within one frame becomes one event, also that of a helper. */
function joinDeltas(events) {
  const out = [];
  const inner = (event) => (event.type === 'helper' ? event.event || {} : event);
  const deltaOf = (event) => inner(event).type === 'stream_event' && inner(event).event && inner(event).event.delta;
  for (const event of events) {
    const delta = deltaOf(event);
    const last = out[out.length - 1];
    const before = last && last.type === event.type && last.agent_id === event.agent_id && deltaOf(last);
    const key = delta && (delta.type === 'text_delta' ? 'text' : delta.type === 'thinking_delta' ? 'thinking' : null);
    if (key && before && before.type === delta.type) {
      const line = inner(last);
      const joined = { ...line, event: { ...line.event, delta: { ...before, [key]: before[key] + delta[key] } } };
      out[out.length - 1] = last.type === 'helper' ? { ...last, event: joined } : joined;
    } else out.push(event);
  }
  return out;
}

/** Comes many times a second, and may wait for the next frame. */
const flows = (event) => ['stream_event', 'progress', 'job'].includes(event.type) || (event.type === 'agent' && event.kind === 'activity') || (event.type === 'helper' && !!event.event && flows(event.event));

// ── Starting and ending ────────────────────────────────────────────────────

const chatId = (value) => (typeof value === 'string' && /^[\w-]{1,100}$/.test(value) ? value : '');

/** The session of a chat, started when there is none: { session } or { error, failure? }. */
async function open(opts) {
  const chat = chatId(opts.chat);
  if (!chat) return { error: 'This chat has no name.' };
  if (opening.has(chat)) return opening.get(chat);
  const now = sessions.get(chat);
  // Changed by hand, or by another program: nobody told this window.
  if (now && now.connection !== provider.connection()) now.stale = true;
  if (now && !now.closing && !(now.stale && !needed(now))) return { session: now };
  const starting = (async () => {
    if (now) await close(now, 'idle');
    return (await takeOver(chat, opts)) || begin(chat, opts);
  })().finally(() => opening.delete(chat));
  opening.set(chat, starting);
  return starting;
}

// While the person writes, the program starts already: out of sight, under this
// name, for the one chat they write in. It does nothing until it is sent to.
const AHEAD = 'the next one';
/** The incognito chat that owns what a session keeps, or null for an ordinary one. Nothing started for one of them may serve another. */
const secretOf = ({ secret, incognito: on, chat }) => secret || (on === true || incognito.known(chat) ? chatId(chat) : null);
const sameStart = (a, b) => ['cwd', 'sessionId', 'copy', 'mode', 'model', 'effort', 'autonomy'].every((name) => (a[name] || null) === (b[name] || null)) && secretOf(a) === secretOf(b);

/** The person begins to write (`typing` in docs/LIVE.md). What they write is not told. */
const typing = (s) => s && s.full && !s.closing && write(s, { type: 'typing' });

let latest = null; // the start ahead that was asked for last

/** `first`: the empty message box got its first content. */
async function ahead(opts) {
  // By the same way as a message, so that it stays behind one that was sent before.
  const own = opening.has(opts.chat) ? (await open(opts)).session : running(opts.chat);
  if (own) {
    if (opts.first) typing(own);
    return { ok: true };
  }
  const mine = {};
  latest = mine;
  mine.done = startAhead(opts, () => latest !== mine);
  return mine.done;
}

/** Someone who looks through their drafts asks for many: only the last one is started. */
async function startAhead(opts, late) {
  if (opening.has(AHEAD)) await opening.get(AHEAD);
  if (late()) return latest.done;
  const now = sessions.get(AHEAD);
  if (now && !now.closing && !now.stale && now.connection === provider.connection() && sameStart(now.opts, opts)) {
    if (opts.first) typing(now);
    return { ok: true };
  }
  if (now && now.dictation && !now.closing) return { ok: true }; // the person is speaking to it
  if (now) await close(now, 'idle');
  // One process per message has nothing to start before there is one.
  const { full } = await program();
  if (late()) return latest.done;
  if (!full) return { ok: true };
  const starting = begin(AHEAD, opts, { quiet: true }).finally(() => opening.delete(AHEAD));
  opening.set(AHEAD, starting);
  typing((await starting).session);
  return { ok: true };
}

/** The session that was started ahead, when it is the one that is wanted now. */
async function takeOver(chat, opts) {
  if (opening.has(AHEAD)) await opening.get(AHEAD);
  const s = sessions.get(AHEAD);
  if (!s || s.closing || s.stale || s.connection !== provider.connection() || !sameStart(s.opts, opts)) return null;
  sessions.delete(AHEAD);
  sessions.set(chat, s);
  Object.assign(s, { chat, quiet: false, out: batch(chat, s.run, false) });
  for (const event of s.unheard) s.out.add(event);
  return { session: s };
}

async function begin(chat, opts, { quiet = false } = {}) {
  const { cwd, sessionId, copy, mode, model, effort, autonomy } = opts;
  const secret = secretOf(opts);
  if (!standIn && !cli.binaryFound().found) {
    return failed('A part of Meccha is missing', 'Security software may have removed it. Install Meccha again. Your chats stay.');
  }
  if (!cli.isDir(cwd)) {
    return failed('This folder is no longer there', `${text(cwd, 1000)} was moved, renamed or deleted, or its drive is not connected. Open the folder where it is now and start a new chat there.`);
  }
  if (!provider.isConfigured()) {
    return failed('No model is connected yet', 'Meccha needs a model: one on this computer, or one from an online service. Connect it in Settings, then send your message again.', 'settings.open');
  }
  const { file, args, full, env = {} } = await program();
  let own = {};
  if (secret) {
    // Without a folder that goes again it would be kept: then it is not started.
    try {
      if (!full) throw new Error('This version of the Meccha program does not have it. Update it first.');
      own = (await incognito.folders(secret)).env;
    } catch (err) {
      return failed('The incognito chat could not be started', `${errorText(err)} Nothing was sent.`);
    }
  }
  if (ending) return { error: 'Meccha is closing.' };
  runs += 1;
  const s = {
    chat, run: runs, proc: null, file, args, full, quiet, opts: { cwd, sessionId, copy: !!copy, mode, model, effort, autonomy: AUTONOMY.includes(autonomy) ? autonomy : null, secret },
    turn: false, asks: new Map(), commands: new Set(), gets: new Map(), state: {}, queue: [], taken: new Set(),
    connection: provider.connection(), closing: null, stale: false, last: Date.now(), stopTimer: null, killing: null, later: [], unheard: [], out: batch(chat, runs, quiet),
  };
  s.gone = new Promise((resolve) => { s.over = resolve; });
  if (full) {
    try {
      s.proc = start(file, [...args, ...commonArgs(s.opts)], cwd, { ...cli.childEnv(), ...env, ...own });
    } catch (err) {
      return { error: errorText(err) };
    }
    listen(s.proc, {
      event: (event) => heard(s, event),
      line: (line) => s.closing || s.out.stderr(line),
      over: (code, signal, error) => ended(s, { code, signal, error }),
    });
  }
  sessions.set(chat, s);
  // The first line it reads: before any message, whoever sends that.
  if (full && s.opts.autonomy) write(s, { type: 'set', autonomy: s.opts.autonomy });
  if (!full) s.out.add({ type: 'ready', protocol: 0, session_id: sessionId || null });
  return { session: s };
}

const start = (file, args, cwd, env) => spawn(file, args, { cwd, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, detached: process.platform !== 'win32' });

/** Events to the window. Deltas and the last lines of a command travel together, once a frame; the rest at once. */
function batch(chat, run, quiet) {
  let pending = [];
  let timer = null;
  let last = 0; // when something was sent
  const flush = () => {
    clearTimeout(timer);
    timer = null;
    if (!pending.length) return;
    last = performance.now();
    const events = joinDeltas(pending);
    pending = [];
    if (!quiet) send('live:event', { chat, run, events });
  };
  return {
    flush,
    add(event) {
      pending.push(event);
      // The first word goes at once; what follows it closely goes together.
      if (!flows(event) || performance.now() - last > timing.frame) flush();
      else if (!timer) timer = setTimeout(flush, timing.frame);
    },
    stderr(line) {
      flush();
      if (!quiet) send('live:stderr', { chat, run, line });
    },
  };
}

/** Hear a process: each JSON line, what it writes for people, and once that it is over. */
function listen(proc, { event, line: other, over }) {
  cli.eachLine(proc.stdout, (line) => {
    if (!line.trim()) return;
    let said;
    try {
      said = JSON.parse(line);
    } catch {}
    if (said && typeof said === 'object' && !Array.isArray(said)) event(said);
    else other(line);
  });
  cli.eachLine(proc.stderr, (line) => {
    if (line.trim()) other(line.trimEnd());
  });
  let done = false;
  const end = (code, signal, error) => {
    if (done) return;
    done = true;
    if (process.platform !== 'win32' && proc.pid) {
      // What it did not end itself of its own group.
      try { process.kill(-proc.pid, 'SIGKILL'); } catch {}
    }
    over(code, signal, error);
  };
  proc.on('error', (err) => end(null, null, errorText(err)));
  proc.on('close', (code, signal) => end(code, signal));
  // What a command left running may keep the pipes open.
  proc.on('exit', (code, signal) => setTimeout(() => end(code, signal), 1500));
  proc.stdin.on('error', () => {});
}

/** One line of the program: what has to be known here, then on to the window. */
function heard(s, event) {
  s.last = Date.now();
  if (event.type === 'got') {
    const answer = s.gets.get(event.id);
    s.gets.delete(event.id);
    if (answer) answer(event);
    return;
  }
  if (event.type === 'dictation' && event.id !== null) {
    if (s.dictation && event.id === s.dictation.id) s.dictation.tell(event.event || {});
    if (s.stale && !needed(s)) close(s, 'idle');
    return;
  }
  if (event.type === 'talk' && event.id === s.talk && /^(ended|needs_model|error)$/.test((event.event || {}).type)) {
    s.talk = null;
    clearTimeout(s.talkTimer);
  }
  // Said before anybody listened: told when a chat takes it over.
  if (s.quiet) s.unheard = [...s.unheard.filter((e) => e.type !== event.type || e.type !== 'state'), event];
  if ((event.type === 'turn' || event.type === 'steered') && event.id) s.taken.add(event.id);
  if (event.type === 'turn') s.turn = true;
  else if (event.type === 'result') {
    s.turn = false;
    s.held = event.subtype === 'interrupted';
    clearTimeout(s.stopTimer);
  }
  else if (event.type === 'ask') s.asks.set(String(event.id), event);
  else if (event.type === 'ask_closed') s.asks.delete(String(event.id));
  else if (event.type === 'state') {
    // A skill came or went: the home screen has it with the next "/".
    if (event.abilities !== (s.state || {}).abilities) lists.clear();
    s.state = event;
  }
  else if (event.type === 'queue') s.queue = Array.isArray(event.ids) ? event.ids : [];
  else if (event.type === 'output' && event.done) s.commands.delete(event.id);
  s.out.add(event);
  if (s.stale && !needed(s)) close(s, 'idle');
}

function ended(s, { code = null, signal = null, error = null } = {}) {
  clearTimeout(s.stopTimer);
  clearTimeout(s.talkTimer);
  clearTimeout(s.killing);
  s.out.flush();
  if (sessions.get(s.chat) === s) sessions.delete(s.chat);
  for (const answer of s.gets.values()) answer(null);
  s.gets.clear();
  if (s.dictation) s.dictation.over(1);
  // By itself, with nothing to do: it was told to leave (/exit).
  const why = s.closing || (code === 0 && !working(s) ? 'idle' : 'crash');
  if (!s.quiet) send('live:closed', { chat: s.chat, run: s.run, why, code, signal, error });
  s.over();
}

/**
 * Close a session. Its input ends: that lets it stop what runs and save what
 * was said. What is left after a while is killed with everything it started.
 * Resolves when the process is gone.
 */
function close(s, why = 'stopped') {
  if (s.closing) return s.gone;
  s.closing = why;
  s.asks.clear();
  if (!s.proc) ended(s);
  else if (s.full) {
    s.proc.stdin.end();
    s.killing = setTimeout(() => killTree(s.proc), timing.grace);
  } else endOnce(s);
  return s.gone;
}

/** Every process that `pid` started, and those started by them, out of `ps`' list. */
function descendants(list, pid) {
  const children = new Map();
  for (const line of String(list).split('\n')) {
    const [child, parent] = line.trim().split(/\s+/).map(Number);
    if (child && parent) children.set(parent, [...(children.get(parent) || []), child]);
  }
  const found = [];
  for (const queue = [pid]; queue.length; ) {
    for (const child of children.get(queue.shift()) || []) {
      if (child === pid || found.includes(child)) continue;
      found.push(child);
      queue.push(child);
    }
  }
  return found;
}

/** On macOS and Linux a reply is a group of its own; the commands it runs are groups under it. */
function killGroups(pid) {
  let started = [];
  try {
    started = descendants(spawnSync('ps', ['-A', '-o', 'pid=,ppid='], { encoding: 'utf8', timeout: 2000 }).stdout, pid);
  } catch {}
  for (const id of [pid, ...started]) {
    for (const target of [-id, id]) {
      try { process.kill(target, 'SIGKILL'); } catch {}
    }
  }
}

const taskkill = `${process.env.SystemRoot || 'C:\\Windows'}\\System32\\taskkill.exe`;
const wholeTree = (proc) => ['/pid', String(proc.pid), '/T', '/F'];

function killTree(proc) {
  if (!proc.pid || proc.exitCode !== null || proc.signalCode !== null) return;
  if (process.platform !== 'win32') {
    killGroups(proc.pid);
    return;
  }
  spawn(taskkill, wholeTree(proc), { windowsHide: true, stdio: 'ignore' }).on('error', () => {
    try { proc.kill(); } catch {}
  });
}

// However this process ends, if it still can: what runs is ended with it. After
// a crash the CLI finds nobody reading its output and stops by itself.
process.on('exit', () => {
  // On Windows the CLI watches the same pipe, and ends its commands with it.
  if (process.platform === 'win32') return;
  for (const { proc } of sessions.values()) if (proc) killTree(proc);
});

/** Something is being done, by a turn, a command or in the background. After a stop, messages wait for the person. */
function working(s) {
  const runs = (list) => Array.isArray(list) && list.some((t) => t && (t.running === true || /^(running|queued|starting|waiting)$/i.test(t.status || t.state || '')));
  return s.turn || s.commands.size > 0 || (s.queue.length > 0 && !s.held) || runs(s.state.tasks) || runs(s.state.agents);
}

/** It has something to do, listens to a program, watches along, films, or has something open with the person: a question, or their voice. */
const needed = (s) => working(s) || s.asks.size > 0 || !!s.dictation || !!s.talk || ['listening', 'watching', 'recording'].some((name) => Array.isArray(s.state[name]) && s.state[name].length > 0) || !!(s.state.camera || {}).on;

/** Long idle ones go. A mission goes on by itself, and a question waits for the person. */
function closeIdle(now = Date.now()) {
  for (const s of sessions.values()) if (!needed(s) && !s.state.mission && now - s.last > timing.idle) close(s, 'idle');
}
setInterval(closeIdle, 60000).unref();

/** What a session read at its start has changed (trust, the connection): it starts anew when it has nothing to do. */
function refresh(cwd = null, except = null) {
  lists.clear();
  for (const s of sessions.values()) {
    if (s.chat === except) continue;
    if (cwd && path.resolve(s.opts.cwd) !== path.resolve(cwd)) continue;
    s.stale = true;
    if (!needed(s)) close(s, 'idle');
  }
}

// ── A program without `live`: one process per message ──────────────────────

function once(s, message) {
  if (s.turn) {
    s.queue.push(message.id);
    s.later.push(message);
    s.out.add({ type: 'queue', ids: [...s.queue] });
    return;
  }
  s.turn = true;
  s.stopping = false;
  s.out.add({ type: 'turn', id: message.id });
  let result = false;
  const over = (code, signal, error) => {
    s.proc = null;
    s.turn = false;
    clearTimeout(s.killing);
    if (error) s.out.stderr(`✗ ${error}`);
    if (s.closing) return ended(s, { code, signal });
    if (!result) {
      if (!s.stopping) return ended(s, { code: code || 1, signal, error });
      s.out.add({ type: 'result', subtype: 'interrupted', is_error: false, permission_denials: [] });
    }
    const wait = s.later;
    s.queue = [];
    s.later = [];
    // After a stop or an error the person decides about the rest.
    const next = s.stopping || result === 'error' ? null : wait.shift();
    if (next) {
      s.later = wait;
      s.queue = wait.map((m) => m.id);
      once(s, next);
    }
    if (wait.length || next) s.out.add({ type: 'queue', ids: [...s.queue] });
    if (s.stale && !working(s)) close(s, 'idle');
  };
  try {
    s.proc = start(s.file, [...s.args, ...onceArgs(s.opts)], s.opts.cwd, cli.childEnv());
  } catch (err) {
    over(1, null, errorText(err));
    return;
  }
  const deaf = () => s.closing || s.stopping;
  listen(s.proc, {
    event: (event) => {
      if (deaf()) return;
      if (event.type === 'system' && event.subtype === 'init' && event.session_id) Object.assign(s.opts, { sessionId: event.session_id, copy: false });
      if (event.type === 'result') result = event.is_error ? 'error' : 'ok';
      s.last = Date.now();
      s.out.add(event);
    },
    line: (line) => deaf() || s.out.stderr(line),
    over,
  });
  s.proc.stdin.end(withFiles(message.text, message.files), 'utf8');
}

/** It is told by a signal, or, on Windows, which has none, by closing the pipe it writes to: it watches for that. */
function endOnce(s) {
  if (!s.proc) return;
  s.stopping = true;
  const { proc } = s;
  if (process.platform === 'win32') proc.stdout.destroy();
  else {
    try { proc.kill('SIGTERM'); } catch {}
  }
  clearTimeout(s.killing);
  s.killing = setTimeout(() => killTree(proc), timing.grace);
}

// ── What the window may ask ────────────────────────────────────────────────

const write = (s, line) => {
  s.last = Date.now();
  s.proc.stdin.write(`${JSON.stringify(line)}\n`);
  return { ok: true, run: s.run };
};
const running = (chat) => {
  const s = sessions.get(chatId(chat));
  return s && !s.closing ? s : null;
};
const NOT_RUNNING = { error: 'Nothing is running in this chat.' };
const outcome = ({ session, ...rest }) => (session ? { ok: true, run: session.run, full: session.full } : rest);

async function sendMessage(opts) {
  const id = chatId(opts.id);
  const words = typeof opts.text === 'string' ? opts.text : '';
  const files = (Array.isArray(opts.files) ? opts.files : []).filter((f) => typeof f === 'string' && path.isAbsolute(f));
  if (!id || (!words.trim() && !files.length)) return { error: 'There is nothing to send.' };
  const opened = await open(opts);
  const s = opened.session;
  if (!s) return opened;
  if (!s.full) once(s, { id, text: words, files });
  else {
    s.turn = true; // it will be: nothing may close it in between
    s.held = false;
    s.taken.delete(id); // one that was taken back comes again under its id
    write(s, { type: 'user', id, text: words, files, when: opts.when === 'next' ? 'next' : 'now' });
  }
  return outcome(opened);
}

async function runCommand(opts) {
  const id = chatId(opts.id);
  const line = typeof opts.line === 'string' ? opts.line.trim() : '';
  if (!id || !/^[/!#]\s*\S/.test(line)) return { error: 'This is not a command.' };
  const opened = await open(opts);
  const s = opened.session;
  if (!s) return opened;
  if (s.full) {
    s.commands.add(id);
    write(s, { type: 'command', id, line });
  } else if (line.startsWith('/')) {
    // Skills and commands of the folder work as a message; the program says so of others.
    s.out.add({ type: 'output', id, markdown: '', done: true, ok: true });
    once(s, { id, text: line, files: [] });
  } else s.out.add({ type: 'output', id, markdown: 'This version of the Meccha program can do this only in a terminal. Update it to have it here.', done: true, ok: false });
  return outcome(opened);
}

/**
 * Speaking: the session of the chat listens, or the one that is started ahead
 * for it. `tell` gets each event, `over` is called once when nothing more can
 * come. Answers { say(word) }, or null when there is no session to be had.
 */
async function dictate(opts, id, { tell, over }) {
  let s = running(opts.chat);
  if (!s && cli.isDir(opts.cwd) && provider.isConfigured() && (standIn || cli.binaryFound().found)) {
    await ahead(opts);
    s = sessions.get(AHEAD);
    if (s && !sameStart(s.opts, opts)) s = null;
  }
  if (s && !s.closing && s.full) await microphoneFree(s);
  if (!s || s.closing || !s.full) return null;
  const end = (code = 0) => {
    if (!s.dictation || s.dictation.id !== id) return;
    clearTimeout(s.dictation.timer);
    s.dictation = null;
    over(code);
  };
  let heardOf = false;
  s.dictation = {
    id,
    tell(event) {
      heardOf = true;
      tell(event);
      if (/^(final|cancelled|needs_model|error)$/.test(event.type)) end();
    },
    over: end,
  };
  write(s, { type: 'dictate', id, do: 'start' });
  return {
    say(word) {
      const one = s.dictation;
      if (one && one.id === id) write(s, { type: 'dictate', id, do: word });
      if (one && one.id === id && word === 'cancel') {
        one.ends = true;
        clearTimeout(one.timer);
        one.timer = setTimeout(() => s.dictation === one && close(s, 'stopped'), timing.talk);
      }
      if (heardOf) return;
      // A program that does not know the word never answers it.
      tell({ type: 'cancelled', text: '' });
      end();
    },
  };
}

/**
 * Voice mode: { talk, do, hands }, `talk` is its id. The session of the chat
 * listens and speaks; what happens comes with its other lines.
 */
let unwanted = ''; // the talk that was ended last: it may not have begun yet

async function talk(opts) {
  const id = chatId(opts.talk);
  const word = ['start', 'stop', 'mute', 'unmute', 'hush', 'press', 'release'].find((w) => w === opts.do);
  if (!id || !word) return { error: 'There is nothing to do.' };
  if (word !== 'start') {
    if (word === 'stop') unwanted = id;
    // Said while the session still starts.
    if (opening.has(opts.chat)) await opening.get(opts.chat);
    const s = running(opts.chat);
    if (!s || !s.full) return NOT_RUNNING;
    return word === 'stop' && s.talk === id ? endTalk(s) : write(s, { type: 'talk', id, do: word });
  }
  const opened = await open(opts);
  const s = opened.session;
  if (!s) return opened;
  if (!s.full) return { error: 'This version of the Meccha program cannot do this. Update it to talk with it.' };
  // One before it is ending, or a page that is gone left it.
  if (s.talk) endTalk(s);
  await microphoneFree(s);
  if (id === unwanted) return outcome(opened);
  if (s.closing) return talk(opts);
  s.talk = id;
  write(s, { type: 'talk', id, do: 'start', hands: opts.hands === 'key' ? 'key' : 'free' });
  return outcome(opened);
}

/** Who ended the one and begins the other is not told that the microphone is taken. */
async function microphoneFree(s) {
  const ends = () => (s.talk && s.talkEnds === s.talk) || (s.dictation && s.dictation.ends);
  while (ends() && !s.closing) await new Promise((resolve) => setTimeout(resolve, 20));
}

/** The microphone closes. Does the session not say so soon, it closes itself: the chat goes on with the next message. */
function endTalk(s) {
  const id = s.talk;
  s.talkEnds = id;
  clearTimeout(s.talkTimer);
  s.talkTimer = setTimeout(() => s.talk === id && close(s, 'stopped'), timing.talk);
  return write(s, { type: 'talk', id, do: 'stop' });
}

function interrupt({ chat }) {
  const s = running(chat);
  if (!s) return NOT_RUNNING;
  if (!s.full) {
    endOnce(s);
    return { ok: true };
  }
  write(s, { type: 'interrupt' });
  clearTimeout(s.stopTimer);
  // It does not listen any more: the next message starts it again.
  if (s.turn) s.stopTimer = setTimeout(() => s.turn && close(s, 'stopped'), timing.interrupt);
  return { ok: true };
}

/** Only the process that asked gets an answer, only one, and only one that was offered. */
function answer({ chat, run, id, choice, note, answers, text: typed }) {
  const s = running(chat);
  const ask = s && s.run === run && typeof id === 'string' && s.asks.get(id);
  if (!ask) return { error: 'This question is no longer open.' };
  const line = { type: 'answer', id };
  const turnedDown = (ask.kind === 'question' || ask.kind === 'input') && (choice === 'deny' || choice === 'stop'); // closed without an answer
  if (ask.kind === 'input' && !turnedDown) {
    // Perhaps a key: from here to the process, and nowhere else.
    if (typeof typed !== 'string' || !typed.trim()) return { error: 'There is nothing to send.' };
    line.text = typed;
  } else if (ask.kind === 'question' && !turnedDown) {
    const questions = Array.isArray(ask.questions) ? ask.questions : [];
    if (!Array.isArray(answers) || answers.length !== questions.length) return { error: 'Answer every question.' };
    line.answers = [];
    for (const [i, q] of questions.entries()) {
      const offered = new Set((q.options || []).map((o) => o.label));
      const given = answers[i] || {};
      const labels = (Array.isArray(given.labels) ? given.labels : []).filter((l) => offered.has(l));
      const other = typeof given.other === 'string' ? given.other.trim() : '';
      if (other && q.other === false) return { error: 'This answer was not offered.' };
      if (!labels.length && !other) return { error: 'Answer every question.' };
      if (!q.multi && labels.length > 1) return { error: 'Choose one answer.' };
      line.answers.push({ labels, ...(other ? { other } : {}) });
    }
  } else {
    if (!['allow', 'always', 'deny', 'stop'].includes(choice) || (choice === 'always' && !ask.always)) return { error: 'This answer was not offered.' };
    line.choice = choice;
    if (typeof note === 'string' && note.trim()) line.note = note.trim();
  }
  s.asks.delete(id);
  return write(s, line);
}

/** null as a model, an effort or an autonomy means that of Meccha's own configuration. */
function set({ chat, mode, model, effort, autonomy }) {
  const s = running(chat);
  if (!s) return NOT_RUNNING;
  const line = { type: 'set' };
  if (cli.MODES.has(mode)) line.mode = mode;
  if (typeof model === 'string' && model.trim()) line.model = model.trim();
  if (model === null) line.model = null;
  if (effort === null || cli.EFFORTS.has(effort)) line.effort = effort;
  if (autonomy === null || AUTONOMY.includes(autonomy)) line.autonomy = autonomy;
  // For the next start too.
  if (line.autonomy !== undefined) s.opts.autonomy = autonomy;
  if (line.mode) s.opts.mode = line.mode;
  if (model === null || line.model) s.opts.model = model;
  if (effort === null || line.effort) s.opts.effort = effort;
  if (Object.keys(line).length > 1 && s.full) write(s, line);
  return { ok: true };
}

const lists = new Map(); // folder -> { at, answer }: the commands, for the home screen

/** A line that a `got` answers; null when none came in time. */
async function got(s, line, ms = timing.answer) {
  runs += 1;
  const id = `g${runs}`;
  const event = await new Promise((resolve) => {
    s.gets.set(id, resolve);
    setTimeout(resolve, ms, null).unref();
    write(s, { ...line, id });
  });
  s.gets.delete(id);
  return event;
}

/** Bring a window forward that Meccha works in. Only a click of the person asks for it. */
async function showWindow({ chat, window }) {
  const s = running(chat);
  if (!s) return { ok: false, ...NOT_RUNNING };
  const named = Number.isSafeInteger(window) ? window : text(window, 200);
  if (!s.full || !named) return { ok: false, error: 'This window cannot be shown from here.' };
  const event = await got(s, { type: 'show_window', window: named });
  return event && !event.error ? { ok: true } : { ok: false, error: event ? text(event.error, 1000) : 'Meccha gave no answer.' };
}

/** What the files of a session have of its helpers, when it does not run: all of them, all one did, or what they wrote to each other. */
async function saved(session, cwd, agent, words) {
  if (typeof session !== 'string' || !/^[\w-]+$/.test(session)) return { ok: false, ...NOT_RUNNING };
  const res = await cli.cliJson(['sessions', 'show', session, '--json', ...(agent ? [`--helper=${agent}`] : [words ? '--words' : '--helpers']), '--cwd', cli.existingDir(cwd)], 60000);
  // An older program does not know the words.
  return res.ok ? { ok: true, data: res.data } : { ok: false, error: res.code === 2 ? 'This version of the Meccha program cannot say.' : res.error };
}

/**
 * Follow what a helper does or a background command prints: `helper` and `job`
 * lines tell it. `whole` instead, when only the files are left of it.
 */
async function watch({ chat, session, cwd, agent, task, on }) {
  const s = running(chat);
  const line = { type: 'watch', ...(agent ? { agent_id: text(agent, 300) } : { task_id: text(task, 200) }), ...(on === false ? { on: false } : {}) };
  if (s && s.full) return write(s, line);
  if (on === false) return { ok: true };
  if (!agent) return { ok: false, ...NOT_RUNNING };
  const res = await saved(session, cwd, text(agent, 300));
  return res.ok ? { ok: true, whole: res.data } : res;
}

/** The person says something to a helper that works. */
async function tell({ chat, agent, text: words }) {
  const s = running(chat);
  if (!s || !s.full) return { ok: false, ...NOT_RUNNING };
  if (typeof words !== 'string' || !words.trim()) return { ok: false, error: 'There is nothing to send.' };
  const event = await got(s, { type: 'tell', agent_id: text(agent, 300), text: words });
  if (event && !event.error) return { ok: true };
  return { ok: false, error: event ? text(event.error, 1000) : 'This version of the Meccha program cannot do this.' };
}

async function get({ chat, session, cwd, what, agent, task, before }) {
  if (!['commands', 'state', 'models', 'agent', 'agents', 'words', 'output'].includes(what)) return { ok: false, error: 'Meccha does not know this.' };
  let s = running(chat);
  if (!s && (what === 'agents' || what === 'words')) return saved(session, cwd, null, what === 'words');
  let own = false;
  const next = sessions.get(AHEAD);
  if (!s && what === 'commands' && next && !next.closing && next.opts.cwd === cwd) s = next;
  if (!s && what === 'commands') {
    const before = lists.get(cwd);
    if (before && Date.now() - before.at < 10000) return before.answer;
    const opened = await begin(`list of ${cwd}`, { cwd }, { quiet: true });
    if (!opened.session) return { ok: false, error: opened.error };
    s = opened.session;
    own = true;
  }
  if (!s) return { ok: false, ...NOT_RUNNING };
  if (!s.full) {
    if (own) close(s, 'idle');
    return { ok: false, error: 'This version of the Meccha program cannot say.' };
  }
  const event = await got(s, { type: 'get', what, ...(what === 'agent' ? { agent_id: text(agent, 300) } : {}), ...(what === 'output' ? { task_id: text(task, 200), ...(Number.isSafeInteger(before) ? { before } : {}) } : {}) });
  if (own) close(s, 'idle');
  if (!event || event.error) return { ok: false, error: event ? text(event.error, 1000) : 'Meccha gave no answer.' };
  const result = { ok: true, data: event.value };
  if (own) lists.set(cwd, { at: Date.now(), answer: result });
  return result;
}

/**
 * Take back messages that wait: { free: those the session has no more, taken:
 * those it has begun with or takes in now }. It does what it is told in order,
 * so its answer to a question asked after them settles it.
 */
async function takeBack({ chat, ids }) {
  const s = running(chat);
  if (!s) return NOT_RUNNING;
  const these = (Array.isArray(ids) ? ids : []).map((id) => text(id, 100)).filter(Boolean);
  if (!s.full) {
    const free = these.filter((id) => s.later.some((m) => m.id === id));
    s.later = s.later.filter((m) => !free.includes(m.id));
    s.queue = s.queue.filter((id) => !free.includes(id));
    return { ok: true, free, taken: these.filter((id) => !free.includes(id)) };
  }
  for (const id of these) write(s, { type: 'unqueue', id });
  const answered = await got(s, { type: 'get', what: 'state' }, timing.fence);
  if (!answered || s.closing) return { ok: true };
  s.out.flush();
  const taken = these.filter((id) => s.taken.has(id) || s.queue.includes(id));
  return { ok: true, free: these.filter((id) => !taken.includes(id)), taken };
}

/** One line to a running session. An older program has nothing but the messages that wait. */
const simple = (line) => (payload) => {
  const s = running(payload.chat);
  if (!s) return NOT_RUNNING;
  if (s.full) return write(s, line(payload));
  const { id } = payload;
  s.later = s.later.filter((m) => m.id !== id);
  s.queue = s.queue.filter((q) => q !== id);
  s.out.add({ type: 'queue', ids: [...s.queue] });
  return { ok: true };
};

// ── The app ────────────────────────────────────────────────────────────────

let ending = false;

function stopAll() {
  for (const s of sessions.values()) close(s, 'stopped');
}

/** An incognito chat is closed: what it kept goes with its process. */
async function forget({ chat }) {
  const name = chatId(chat);
  for (const one of [name, `${name}-aside`, AHEAD]) {
    if (opening.has(one)) await opening.get(one);
    const s = sessions.get(one);
    if (s && (one !== AHEAD || s.opts.secret === name)) await close(s, 'stopped');
  }
  incognito.forget(name);
  return { ok: true };
}

/** Resolves when no process is left, or after `ms`; then what is left is killed. */
async function settled(ms = timing.grace) {
  const end = Date.now() + ms;
  while (sessions.size && Date.now() < end) await new Promise((r) => setTimeout(r, 50));
  for (const { proc } of sessions.values()) if (proc) killTree(proc);
}

/** For the away rules: whether the person is at the window. */
function presence(focused) {
  for (const s of sessions.values()) if (s.full && !s.closing && !s.quiet) s.proc.stdin.write(`${JSON.stringify({ type: 'presence', focused })}\n`);
}

function installChat() {
  app.on('browser-window-focus', () => presence(true));
  app.on('browser-window-blur', () => presence(false));
  handle('live:open', async (opts) => outcome(await open(opts)));
  handle('live:ahead', ahead);
  handle('live:send', sendMessage);
  handle('live:command', runCommand);
  handle('live:interrupt', interrupt);
  handle('live:talk', talk);
  handle('live:camera', simple(({ on }) => ({ type: 'camera', on: on === true })));
  handle('live:takeBack', takeBack);
  handle('live:answer', answer);
  handle('live:set', set);
  handle('live:get', get);
  handle('live:watch', watch);
  handle('live:tell', tell);
  handle('live:unwatch', simple(({ id }) => ({ type: 'unwatch', id: Number.isSafeInteger(id) ? id : 0 })));
  handle('live:unqueue', simple(({ id }) => ({ type: 'unqueue', id: text(id, 100) })));
  handle('live:stopTask', simple(({ id }) => ({ type: 'stop', task_id: text(id, 200) })));
  handle('live:showWindow', showWindow);
  handle('live:refresh', ({ cwd, except }) => {
    refresh(typeof cwd === 'string' && cwd ? cwd : null, chatId(except) || null);
    return { ok: true };
  });
  handle('live:forget', forget);
  handle('live:close', ({ chat, force }) => {
    const s = sessions.get(chatId(chat)); // also one that is closing and takes its time
    if (s) close(s, 'stopped');
    if (s && force) setTimeout(() => s.proc && killTree(s.proc), timing.force);
    return { ok: true };
  });
}

module.exports = {
  installChat,
  dictate,
  stopAll,
  settled,
  refresh,
  closeIdle,
  /** End what this chat has running; resolves when its process is gone. */
  closed: async (chat) => { const s = sessions.get(chat); if (s) await close(s, 'stopped'); },
  /** How many chats have something to do. */
  working: () => [...sessions.values()].filter((s) => !s.closing && !s.quiet && working(s)).length,
  running: () => sessions.size,
  /** For the playtest: the process of a chat is gone from one moment to the next. */
  breakDown: (chat) => {
    const { proc } = sessions.get(chat);
    // Windows takes its time with it, and the program would go on meanwhile.
    if (process.platform === 'win32') spawnSync(taskkill, wholeTree(proc), { windowsHide: true, stdio: 'ignore' });
    else killTree(proc);
  },
  /** Nothing is started any more: the app ends. */
  end: () => { ending = true; },
  useStandIn: (program) => { standIn = program; },
  hasLive: async () => (await program()).full,
  timing,
  onceArgs,
  joinDeltas,
  descendants,
  killTree,
};
