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

// To list the sessions the program reads every one of them from its first line
// to its last, and there may be tens of thousands. So what it said is kept, and
// only the folders are read again in which something was written since.

const FEW = 4; // so many folders are read one by one; for more, all at once
const WHOLE = 15 * 60000; // now and then all are read, whatever was heard of them

let known = null; // { n, at, dirs: a folder under projects/ -> its sessions }
let readings = 0;
const written = new Set(); // the folders where something was written since
let unsure = true; // something may have been written that nobody heard of

const dirOf = (s) => String((s && s.path) || '').split(/[\\/]/).at(-2) || '';
const sameSession = (a, b) => Object.keys({ ...a, ...b }).every((name) => a[name] === b[name]);

/** Only what was written in: folder -> its sessions. Null when all have to be read. */
async function readWritten() {
  if (!known || !watcher || unsure || Date.now() - known.at > WHOLE) return null;
  const dirs = new Set(written);
  // One that worked may have ended without a word.
  for (const [dir, sessions] of known.dirs) if (sessions.some((s) => s.working)) dirs.add(dir);
  if (dirs.size > FEW || [...dirs].some((dir) => !known.dirs.has(dir))) return null;
  written.clear();
  const read = await Promise.all([...dirs].map(async (dir) => {
    const res = await cli.cliJson(['sessions', 'list', '--json', '--cwd', known.dirs.get(dir)[0].cwd], 30000);
    return res.ok && Array.isArray(res.data) && res.data.length && res.data.every((s) => dirOf(s) === dir) ? [dir, res.data] : null;
  }));
  return read.every(Boolean) ? new Map(read) : null;
}

/** { dirs } or { error }. */
async function readAll() {
  // What is written from now on is read the next time.
  written.clear();
  unsure = !watcher;
  const res = await cli.cliJson(['sessions', 'list', '--all', '--json'], 30000);
  if (res.ok) return { dirs: Map.groupBy(Array.isArray(res.data) ? res.data : [], dirOf) };
  unsure = true;
  return { error: res.error };
}

/** `since`: the reading the window has. When that is the last one, it gets what is other now. */
async function readList(since) {
  watch();
  const before = known;
  const few = await readWritten();
  const all = few ? null : await readAll();
  if (all && !all.dirs) return { ok: false, sessions: [], error: all.error };
  known = { n: (readings += 1), at: few ? before.at : Date.now(), dirs: few ? new Map([...before.dirs, ...few]) : all.dirs };
  if (!before || before.n !== since) return { ok: true, n: known.n, sessions: [...known.dirs.values()].flat() };
  const had = new Map([...(few ? few.keys() : before.dirs.keys())].flatMap((dir) => before.dirs.get(dir)).map((s) => [s.id, s]));
  const sessions = [];
  for (const s of [...(few || known.dirs).values()].flat()) {
    const was = had.get(s.id);
    if (!was || !sameSession(was, s)) sessions.push(s);
    had.delete(s.id);
  }
  return { ok: true, n: known.n, part: true, sessions, gone: [...had.keys()] };
}

let last = Promise.resolve();

/** The sessions of every folder; each says its folder (`cwd`). `folders`: those the window has; the answer names the real ones. */
async function list({ folders, since = null } = {}) {
  const mine = last.then(() => readList(since));
  last = mine.catch(() => {});
  const [res] = await Promise.all([mine, learnNames(folders)]);
  return res.ok ? { ...res, names: [...realNames] } : res;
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
  unsure = true;
  try {
    watcher = fs.watch(first ? configDir() : projects, { recursive: !first, persistent: false }, (_kind, name) => {
      if (!name) unsure = true; // more happened at once than the system could say
      const file = path.parse(String(name || ''));
      // What a helper writes lies deeper, and is in no list.
      if (!first && /[\\/]/.test(file.dir)) return;
      // A turn begins or ends (`.working`), or something was said.
      if (first ? file.base !== 'projects' : !['.jsonl', '.working'].includes(file.ext)) return;
      soon = soon || file.ext === '.working';
      if (first) {
        watcher.close();
        watcher = null;
        watch();
      }
      written.add(file.dir);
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

module.exports = {
  learnNames,
  list,
  installSessions,
  withoutPictures,
  /** For the tests. */
  unwatch: () => watcher && watcher.close(),
};
