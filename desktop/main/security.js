'use strict';

// Trusted folders, the security log and the check-up, out of the Meccha
// program's own commands. Nothing here reads its files.

const os = require('node:os');
const path = require('node:path');

const cli = require('./cli.js');
const { refresh } = require('./chat.js');
const { handle, text } = require('./ipc.js');

const TRUSTED = /^\s*(\d{4}-\d{2}-\d{2} \d{2}:\d{2})\s+(\S.*?)\s*$/;

/** `meccha trust --list` prints a table: when, and the folder with ~ for home. */
function trustedFolders(printed, home = os.homedir()) {
  return String(printed).split(/\r?\n/).map((line) => TRUSTED.exec(line)).filter(Boolean)
    .map(([, at, shown]) => ({ at, folder: path.normalize(shown.replace(/^~(?=[\\/]|$)/, home)) }));
}

async function trusted() {
  const res = await cli.runCli(['trust', '--list', '--no-color'], 15000);
  return res.ok ? { ok: true, folders: trustedFolders(res.stdout) } : { ok: false, folders: [], error: res.error };
}

async function revoke({ dir }) {
  const list = await trusted();
  if (!list.ok) return { ok: false, error: list.error };
  const known = list.folders.find((f) => f.folder === dir);
  if (!known) return { ok: false, error: 'This folder is not trusted.' };
  // One that is gone cannot be named to the program: it wants a folder.
  if (!cli.isDir(known.folder)) return { ok: false, error: 'This folder is no longer there, so nothing in it can run. If it comes back, you can stop trusting it here.' };
  const res = await cli.runCli(['trust', known.folder, '--revoke', '--no-color'], 15000);
  if (res.ok) refresh(known.folder);
  return res.ok ? { ok: true } : { ok: false, error: res.error };
}

async function audit({ lines }) {
  const most = Math.min(Math.max(Math.floor(Number(lines)) || 30, 1), 2000);
  const [events, check] = await Promise.all([
    cli.cliJson(['audit', '--json', '-n', String(most)], 20000),
    cli.runCli(['audit', '--verify', '--no-color'], 60000),
  ]);
  if (!events.ok || !Array.isArray(events.data)) return { ok: false, events: [], whole: null, error: events.error || 'The log could not be read.' };
  const wanted = (event) => Object.fromEntries(['ts', 'kind', 'subject', 'target', 'detail'].map((name) => [name, text(event && event[name], 2000)]));
  // 1 says that it was changed; anything else that nobody could look.
  const whole = check.ok ? true : check.code === 1 ? false : null;
  return { ok: true, events: events.data.map(wanted).reverse(), whole, problem: whole === true ? '' : text(check.error || check.stdout, 1000) };
}

/** `full` also sends the model a short message and asks it to use a tool. */
async function checkUp({ cwd, full }) {
  const res = await cli.cliJson(['doctor', '--json', ...(full ? ['--full'] : []), '--cwd', cli.existingDir(cwd)], full ? 180000 : 60000);
  if (!res.ok) return { ok: false, error: res.timedOut ? 'The check took too long. A large model may still be loading.' : res.error };
  const d = res.data;
  return {
    ok: true,
    well: d.ok === true,
    version: d.version,
    server: { ok: d.model_list_ok === true, address: text(d.provider && d.provider.base_url, 500), ms: d.latency_ms, models: (d.models || []).length, error: text(d.model_error, 2000) },
    model: { name: text(d.model, 300), listed: !(d.models || []).length || d.models.some((m) => (m && m.id ? m.id : m) === d.model) },
    chat: { ok: d.chat_ok, reply: text(d.chat_reply, 500) },
    tools: { ok: d.tool_call_ok, reply: text(d.tool_reply, 500) },
    connectors: { ok: d.mcp_ok !== false, count: d.mcp_configured || 0, servers: (d.mcp_servers || []).map((s) => ({ name: text(s.name, 200), tools: s.tools || 0, error: text(s.error, 1000) })) },
    counts: { skills: d.skills || 0, helpers: d.agents || 0, commands: d.commands || 0, instructions: (d.memory_files || []).length },
    warnings: (d.warnings || []).map((w) => text(w, 2000)),
  };
}

function installSecurity() {
  handle('security:trusted', trusted);
  handle('security:revoke', revoke);
  handle('security:audit', audit);
  handle('checkup:run', checkUp);
}

module.exports = { installSecurity, trustedFolders };
