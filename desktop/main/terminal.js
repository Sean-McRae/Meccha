'use strict';

// The drawer: the CLI's whole terminal interface in a real PTY, on the session
// of a chat or on one of its own.

const { randomUUID } = require('node:crypto');
const cli = require('./cli.js');
const live = require('./chat.js');
const { handle, send, errorText } = require('./ipc.js');

let pty = null;
let ptyError = null;
try {
  pty = require('node-pty');
} catch (err) {
  ptyError = errorText(err);
}

const terminals = new Map(); // id -> { proc, chat }
const size = (value, least, fallback) => Math.min(1000, Math.max(least, Math.floor(Number(value)) || fallback));

/** `chat` and `sessionId`: go on with that chat here. Its live process ends first: only one may write a session. */
async function create({ cwd, cols, rows, permissionMode, chat = null, sessionId = null, stop = false }) {
  if (!pty) return { error: ptyError || 'node-pty is not available' };
  if (cwd && !cli.isDir(cwd)) return { error: `The folder ${String(cwd).slice(0, 1000)} is no longer there.` };
  if (chat) {
    const given = await live.toTerminal(chat, { stop: stop === true });
    if (!given.ok) return given;
  }
  // Said also when no terminal came to be: the chat goes on in the window.
  const back = () => {
    if (chat) live.fromTerminal(chat);
  };
  const binary = cli.binaryToStart();
  const args = cli.MODES.has(permissionMode) ? ['--permission-mode', permissionMode] : [];
  if (chat && typeof sessionId === 'string' && /^[\w-]+$/.test(sessionId)) args.push(`--resume=${sessionId}`);
  try {
    const proc = pty.spawn(binary, args, {
      name: 'xterm-256color',
      cols: size(cols, 20, 100),
      rows: size(rows, 5, 30),
      cwd: cli.existingDir(cwd),
      env: cli.childEnv({ terminal: true }),
    });
    const id = randomUUID();
    terminals.set(id, { proc, chat });
    // A screen is drawn in many small pieces: they travel together.
    let pending = '';
    let timer = null;
    const flush = () => {
      clearTimeout(timer);
      timer = null;
      if (pending) send('term:data', { id, data: pending });
      pending = '';
    };
    proc.onData((data) => {
      pending += data;
      if (pending.length > 65536) flush();
      else if (!timer) timer = setTimeout(flush, 4);
    });
    proc.onExit(({ exitCode, signal }) => {
      flush();
      terminals.delete(id);
      back();
      send('term:exit', { id, chat, exitCode, signal });
    });
    return { id, binary, mode: cli.MODES.has(permissionMode) ? permissionMode : null, args };
  } catch (err) {
    back();
    if (chat) send('term:exit', { id: null, chat, exitCode: null, signal: null });
    return { error: errorText(err), binary };
  }
}

function withTerminal(fn) {
  return (payload) => {
    const t = terminals.get(payload.id);
    if (t) {
      try { fn(t.proc, payload); } catch {}
    }
    return true;
  };
}

function installTerminal() {
  handle('term:create', create);
  handle('term:write', withTerminal((proc, { data }) => proc.write(String(data))));
  handle('term:resize', withTerminal((proc, { cols, rows }) => proc.resize(size(cols, 20, 20), size(rows, 5, 5))));
  handle('term:kill', withTerminal((proc) => proc.kill()));
}

function stopAll() {
  for (const { proc } of terminals.values()) {
    try { proc.kill(); } catch {}
  }
}

module.exports = { installTerminal, stopAll, info: () => ({ pty: !!pty, ptyError }) };
