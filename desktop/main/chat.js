'use strict';

// Chat view: the same engine through `-p --output-format stream-json`. One
// process per reply, as many at a time as there are chats at work.

const { spawn, spawnSync } = require('node:child_process');

const cli = require('./cli.js');
const provider = require('./provider.js');
const { handle, send, text, errorText } = require('./ipc.js');

const FRAME = 16; // ms between two messages to the window while text streams
const GRACE = 5000; // ms the CLI has to stop its commands and save its session
const MAX_ARGS = 30000; // Windows takes 32767 characters for a whole command line

const chats = new Map(); // request id -> { proc, stopping, timer }

/** The command line for one message. The words themselves go through stdin. */
function chatArgs({ cwd, sessionId, permissionMode, model, effort, allowedTools }) {
  const args = ['-p', '--output-format', 'stream-json', '--include-partial-messages', '--no-color'];
  if (cli.MODES.has(permissionMode)) args.push(`--permission-mode=${permissionMode}`);
  if (typeof model === 'string' && model.trim()) args.push(`--model=${model.trim()}`);
  if (cli.EFFORTS.has(effort)) args.push(`--effort=${effort}`);
  for (const rule of Array.isArray(allowedTools) ? allowedTools : []) {
    if (typeof rule === 'string' && rule.trim()) args.push(`--allowed-tools=${rule}`);
  }
  args.push(`--cwd=${cwd}`);
  if (typeof sessionId === 'string' && /^[\w-]+$/.test(sessionId)) args.push(`--resume=${sessionId}`);
  return args;
}

/** Text that arrived within one frame becomes one event. */
function joinDeltas(events) {
  const out = [];
  for (const event of events) {
    const delta = event.type === 'stream_event' && event.event && event.event.delta;
    const last = out[out.length - 1];
    const before = last && last.type === 'stream_event' && last.event && last.event.delta;
    const key = delta && (delta.type === 'text_delta' ? 'text' : delta.type === 'thinking_delta' ? 'thinking' : null);
    if (key && before && before.type === delta.type) {
      out[out.length - 1] = { ...last, event: { ...last.event, delta: { ...before, [key]: before[key] + delta[key] } } };
    } else out.push(event);
  }
  return out;
}

async function start(opts) {
  const id = text(opts.id, 100);
  const prompt = typeof opts.prompt === 'string' ? opts.prompt : '';
  if (!id || chats.has(id) || !prompt.trim()) return { error: 'There is nothing to send.' };
  const { found } = cli.binaryFound();
  if (!found) {
    return failed('A part of Meccha is missing', 'Security software may have removed it. Install Meccha again. Your chats stay.');
  }
  if (!cli.isDir(opts.cwd)) {
    return failed('This folder is no longer there', `${text(opts.cwd, 1000)} was moved, renamed or deleted, or its drive is not connected. Open the folder where it is now and start a new chat there.`);
  }
  if (!provider.isConfigured()) {
    return failed('No model is connected yet', 'Meccha needs a model: one on this computer, or one from an online service. Connect it in Settings, then send your message again.', 'settings.open');
  }
  const args = chatArgs(opts);
  if (args.join(' ').length > MAX_ARGS) return { error: 'These actions are too long to allow in one go. Change the permissions, or ask for them in Terminal.' };
  let proc;
  try {
    proc = spawn(cli.binaryToStart(), args, { cwd: opts.cwd, env: cli.childEnv(), stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, detached: process.platform !== 'win32' });
  } catch (err) {
    return { error: errorText(err) };
  }
  const chat = { proc, stopping: false, timer: null };
  chats.set(id, chat);

  // Deltas are batched into one IPC message per frame: at 100+ tokens a
  // second the window gets all of them without an IPC call per token.
  // Anything that is not a stream delta goes out at once.
  let pending = [];
  let flushTimer = null;
  const flush = () => {
    clearTimeout(flushTimer);
    flushTimer = null;
    if (!pending.length) return;
    const events = joinDeltas(pending);
    pending = [];
    send('chat:event', { id, events });
  };
  cli.eachLine(proc.stdout, (line) => {
    if (!line.trim() || chat.stopping) return;
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      flush();
      send('chat:stderr', { id, line });
      return;
    }
    pending.push(event);
    if (event.type !== 'stream_event') flush();
    else if (!flushTimer) flushTimer = setTimeout(flush, FRAME);
  });
  cli.eachLine(proc.stderr, (line) => {
    if (line.trim() && !chat.stopping) send('chat:stderr', { id, line: line.trimEnd() });
  });
  let over = false;
  const done = (code, signal, error) => {
    if (over) return;
    over = true;
    clearTimeout(chat.timer);
    flush();
    chats.delete(id);
    if (chat.stopping && process.platform !== 'win32' && proc.pid) {
      // What the CLI did not end itself of its own group.
      try { process.kill(-proc.pid, 'SIGKILL'); } catch {}
    }
    send('chat:done', { id, code, signal, stopped: chat.stopping, error });
  };
  proc.on('error', (err) => done(null, null, errorText(err)));
  proc.on('close', (code, signal) => done(code, signal));
  // What a command left running may keep the pipes open: the reply is over
  // when the CLI is.
  proc.on('exit', (code, signal) => setTimeout(() => done(code, signal), 1500));
  proc.stdin.on('error', () => {});
  proc.stdin.end(prompt, 'utf8');
  return { ok: true };
}

const failed = (title, detail, action) => ({ error: `${title}. ${detail}`, failure: { title, detail, action } });

/**
 * End a reply. The CLI is told in a way that lets it stop the commands it
 * started and save what was said: a signal, or, on Windows, which has none,
 * by closing the pipe it writes to (it watches for that). Whatever is left
 * after a while is killed with everything it started.
 */
function stop(id) {
  const chat = chats.get(id);
  if (!chat || chat.stopping) return;
  chat.stopping = true;
  const { proc } = chat;
  if (process.platform === 'win32') proc.stdout.destroy();
  else {
    try { proc.kill('SIGTERM'); } catch {}
  }
  chat.timer = setTimeout(() => killTree(proc), GRACE);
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

function killTree(proc) {
  if (!proc.pid || proc.exitCode !== null || proc.signalCode !== null) return;
  if (process.platform !== 'win32') {
    killGroups(proc.pid);
    return;
  }
  const taskkill = `${process.env.SystemRoot || 'C:\\Windows'}\\System32\\taskkill.exe`;
  spawn(taskkill, ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' }).on('error', () => {
    try { proc.kill(); } catch {}
  });
}

// However this process ends, if it still can: what runs is ended with it. After
// a crash the CLI finds nobody reading its output and stops by itself.
process.on('exit', () => {
  // On Windows the CLI watches the same pipe, and ends its commands with it.
  if (process.platform === 'win32') return;
  for (const { proc } of chats.values()) killTree(proc);
});

function stopAll() {
  for (const id of chats.keys()) stop(id);
}

/** Resolves when no reply runs any more, or after `ms`; then what is left is killed. */
async function settled(ms = GRACE) {
  const end = Date.now() + ms;
  while (chats.size && Date.now() < end) await new Promise((r) => setTimeout(r, 50));
  for (const { proc } of chats.values()) killTree(proc);
}

const working = () => [...chats.values()].filter((c) => !c.stopping).length;

function installChat() {
  handle('chat:send', start);
  handle('chat:abort', ({ id }) => {
    stop(id);
    return true;
  });
  handle('chat:running', () => [...chats.keys()]);
}

module.exports = { installChat, stopAll, settled, working, running: () => chats.size, chatArgs, joinDeltas, descendants, killTree };
