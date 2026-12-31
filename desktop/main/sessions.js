'use strict';

// Saved sessions and trusted folders: the CLI is the source of truth.

const fs = require('node:fs');
const path = require('node:path');

const cli = require('./cli.js');
const { refresh } = require('./chat.js');
const { configDir } = require('./paths.js');
const { handle, send } = require('./ipc.js');

const QUIET = 2000; // after the last change of a session file, before the window is told
const LATEST = 10000; // it is told after this long while one keeps changing

const realNames = new Map(); // a folder as the window has it -> as the system names it
const asked = new Set(); // folders the system was asked about and has not answered
const PATIENCE = 300; // for a drive that does not answer
const AT_ONCE = 2; // of the few threads that read files for the whole app, so many may hang there

/**
 * The program writes the real name of a folder; the window may have it by a
 * link or by a short name (C:\Users\ROBIN~1). Over when all are known, or
 * when it took too long: a late answer is there for the next reading.
 */
function learnNames(folders, patience = PATIENCE) {
  const left = [...new Set(Array.isArray(folders) ? folders : [])].filter((dir) => typeof dir === 'string' && path.isAbsolute(dir) && !asked.has(dir));
  const next = async () => {
    while (left.length && asked.size < AT_ONCE) {
      const dir = left.shift();
      asked.add(dir);
      await new Promise((done) => {
        fs.realpath.native(dir, (err, real) => {
          asked.delete(dir);
          if (!err) realNames.set(dir, real); // one that is gone keeps the name it had
          done();
        });
      });
    }
  };
  const all = Promise.all(Array.from({ length: AT_ONCE }, next));
  let timer;
  return Promise.race([all, new Promise((done) => { timer = setTimeout(done, patience); })]).finally(() => clearTimeout(timer));
}

/** The sessions of every folder; each says its folder (`cwd`). `folders`: those the window has; the answer names the real ones. */
async function list({ folders } = {}) {
  watch();
  const [res] = await Promise.all([cli.cliJson(['sessions', 'list', '--all', '--json'], 30000), learnNames(folders)]);
  if (!res.ok) return { ok: false, sessions: [], error: res.error };
  return { ok: true, sessions: Array.isArray(res.data) ? res.data : [], names: [...realNames] };
}

async function show({ id, cwd }) {
  if (typeof id !== 'string' || !/^[\w-]+$/.test(id)) return { ok: false, error: 'No session id.' };
  const args = ['sessions', 'show', id, '--json', '--cwd', cli.existingDir(cwd)];
  let res = await cli.cliJson([...args, '--whole'], 60000);
  // A program from before `--whole` does not know the word (2), and gives what the model goes on with.
  const whole = res.ok || res.code !== 2;
  if (!whole) res = await cli.cliJson(args, 60000);
  if (!res.ok) return { ok: false, error: res.error };
  return { ok: true, whole, session: withoutPictures(res.data) };
}

/** A picture of a saved session is a file the window can show. One that is only in the text of the session is most of its size, and stays here. */
function withoutPictures(session) {
  for (const message of (session && session.messages) || []) {
    if (message && Array.isArray(message.content)) message.content = message.content.filter((c) => !c || c.type !== 'image' || typeof c.path === 'string').map((c) => (c && c.type === 'image' ? { type: 'image', path: c.path, width: c.width, height: c.height } : c));
  }
  return session;
}

// ── What changes elsewhere ─────────────────────────────────────────────────

let watcher = null;
let timer = null;
let since = 0;
let soon = false;
const changed = new Set();

/** Tell the window when a session was written: by a terminal, a script, another window. */
function watch() {
  if (watcher) return;
  const projects = path.join(configDir(), 'projects');
  const first = !fs.existsSync(projects); // no session was ever saved: wait for the folder
  try {
    watcher = fs.watch(first ? configDir() : projects, { recursive: !first, persistent: false }, (_kind, name) => {
      const file = path.parse(String(name || ''));
      // A turn begins or ends (`.working`), or something was said.
      if (first ? file.base !== 'projects' : !['.jsonl', '.working'].includes(file.ext)) return;
      soon = soon || file.ext === '.working';
      if (first) {
        watcher.close();
        watcher = null;
        watch();
      }
      changed.add(file.name);
      const now = Date.now();
      since = since || now;
      clearTimeout(timer);
      timer = setTimeout(tell, Math.max(0, Math.min(soon ? 100 : QUIET, since + LATEST - now)));
    });
    watcher.on('error', () => {
      watcher.close();
      watcher = null; // tried again with the next reading
    });
  } catch {
    watcher = null; // Meccha was never used here
  }
}

function tell() {
  since = 0;
  soon = false;
  send('sessions:changed', { ids: [...changed] });
  changed.clear();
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

module.exports = { learnNames, installSessions, withoutPictures };
