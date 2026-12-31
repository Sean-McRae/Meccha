'use strict';

// Saved sessions and trusted folders: the CLI is the source of truth.

const cli = require('./cli.js');
const { refresh } = require('./chat.js');
const { handle } = require('./ipc.js');

async function list({ cwd }) {
  const res = await cli.cliJson(['sessions', 'list', '--json', '--cwd', cli.existingDir(cwd)], 15000);
  if (!res.ok) return { ok: false, sessions: [], error: res.error };
  return { ok: true, sessions: Array.isArray(res.data) ? res.data : [] };
}

async function show({ id, cwd }) {
  if (typeof id !== 'string' || !/^[\w-]+$/.test(id)) return { ok: false, error: 'No session id.' };
  const res = await cli.cliJson(['sessions', 'show', id, '--json', '--cwd', cli.existingDir(cwd)], 20000);
  return res.ok ? { ok: true, session: res.data } : { ok: false, error: res.error };
}

async function trust({ cwd }) {
  // Never the home folder in place of one that is gone.
  if (!cli.isDir(cwd)) return { ok: false, output: '', error: 'This folder is no longer there.' };
  const res = await cli.runCli(['trust', '--cwd', cwd], 15000);
  if (res.ok) refresh(cwd); // a session reads the folder's settings at its start
  return { ok: res.ok, output: (res.stdout || res.stderr || '').trim(), error: res.ok ? null : res.error };
}

function installSessions() {
  handle('sessions:list', list);
  handle('sessions:show', show);
  handle('folder:trust', trust);
}

module.exports = { installSessions };
