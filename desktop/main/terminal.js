'use strict';

// Terminal view: the real CLI in a real PTY.

const { randomUUID } = require('node:crypto');
const cli = require('./cli.js');
const { handle, send, errorText } = require('./ipc.js');

let pty = null;
let ptyError = null;
try {
  pty = require('node-pty');
} catch (err) {
  ptyError = errorText(err);
}

const terminals = new Map(); // id -> { proc }
const size = (value, least, fallback) => Math.min(1000, Math.max(least, Math.floor(Number(value)) || fallback));

async function create({ cwd, cols, rows, permissionMode }) {
  await cli.whenReady();
  if (!pty) return { error: ptyError || 'node-pty is not available' };
  if (cwd && !cli.isDir(cwd)) return { error: `The folder ${String(cwd).slice(0, 1000)} is no longer there.` };
  const binary = cli.binaryToStart();
  const args = cli.MODES.has(permissionMode) ? ['--permission-mode', permissionMode] : [];
  try {
    const proc = pty.spawn(binary, args, {
      name: 'xterm-256color',
      cols: size(cols, 20, 100),
      rows: size(rows, 5, 30),
      cwd: cli.existingDir(cwd),
      env: cli.childEnv({ terminal: true }),
    });
    const id = randomUUID();
    terminals.set(id, { proc });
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
      send('term:exit', { id, exitCode, signal });
    });
    return { id, binary, mode: cli.MODES.has(permissionMode) ? permissionMode : null, args };
  } catch (err) {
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
