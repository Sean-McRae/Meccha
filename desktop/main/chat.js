'use strict';

// Chat view: the same engine through `-p --output-format stream-json`. One
// process per reply, as many at a time as there are chats at work.

const { spawn } = require('node:child_process');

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
  await cli.whenReady();
  const id = text(opts.id, 100);
  const prompt = typeof opts.prompt === 'string' ? opts.prompt : '';
  if (!id || chats.has(id) || !prompt.trim()) return { error: 'There is nothing to send.' };
  const { found } = cli.binaryFound();
  if (!found) {
    return failed('The Meccha program is missing', 'A part of the app is gone, perhaps removed by a virus scanner. Install Meccha again; your chats stay.');
  }
  if (!cli.isDir(opts.cwd)) {
    return failed('This folder is no longer there', `${text(opts.cwd, 1000)} was moved, renamed or deleted, or its drive is not connected. Open the folder where it is now and start a new chat there.`);
  }
  if (!provider.isConfigured()) {
    return failed('No model is connected yet', 'Meccha needs a model to talk to: one on this computer, or one from a provider. Connect it in Settings, then send your message again.', 'settings.open');
  }
  const args = chatArgs(opts);
  if (args.join(' ').length > MAX_ARGS) return { error: 'Too much was allowed at once. Allow fewer actions, or answer them in the terminal.' };
  let proc;
  try {
    proc = spawn(cli.binaryToStart(), args, { cwd: opts.cwd, env: cli.childEnv(), stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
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

function killTree(proc) {
  if (proc.exitCode !== null || proc.signalCode !== null) return;
  if (process.platform === 'win32') {
    const taskkill = `${process.env.SystemRoot || 'C:\\Windows'}\\System32\\taskkill.exe`;
    spawn(taskkill, ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' }).on('error', () => {
      try { proc.kill(); } catch {}
    });
  } else {
    try { proc.kill('SIGKILL'); } catch {}
  }
}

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

module.exports = { installChat, stopAll, settled, working, running: () => chats.size, chatArgs, joinDeltas };
