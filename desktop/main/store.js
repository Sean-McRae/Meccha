'use strict';

// The window's memory (folders, chats, preferences) in one file,
// desktop-state.json. The window sends the chats that changed, already
// written out as JSON; the file is put together here and written beside the
// old one, so neither a long chat history nor a crash costs anything.

const { app } = require('electron');
const path = require('node:path');
const fs = require('node:fs');

const { playtestDir, realModel } = require('./flags.js');
const { handle, handleSync, send, errorText } = require('./ipc.js');

const GAP = 1500; // between two writes, at least
const REST = 20; // and so many times as long as the last one took: the file has all chats

const stateFile = () => path.join(app.getPath('userData'), 'desktop-state.json');
const prefsFile = () => path.join(app.getPath('userData'), 'desktop-prefs.json');

let base = null; // everything but the chats, as JSON
let chats = new Map(); // chat id -> its JSON
let loaded = null; // the file as it was read, until the first save takes it apart
let early = null; // the file being read while the window is made, or its text that nobody has looked into yet
let folders = [];
let aside = ''; // where a file went that could not be read
let blocked = ''; // why nothing may be written: it would replace chats that nobody has read

const BUSY = new Set(['EBUSY', 'EPERM', 'EACCES']);
const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

/** Do it again for about a second while another program (a virus scanner, a backup) holds the file. */
function patiently(act, ms = 1000) {
  const end = Date.now() + ms;
  for (;;) {
    try {
      return act();
    } catch (err) {
      if (!BUSY.has(err.code) || Date.now() >= end) throw err;
      pause(50);
    }
  }
}

function readState() {
  let raw = typeof early === 'string' ? early : null;
  early = null;
  try {
    if (raw === null) raw = patiently(() => fs.readFileSync(stateFile(), 'utf8'));
  } catch (err) {
    if (err.code !== 'ENOENT') block(err);
    return null;
  }
  try {
    const state = JSON.parse(raw);
    if (state && typeof state === 'object' && !Array.isArray(state)) return { raw, state };
  } catch {}
  // Never write over chats that could not be read: put them aside.
  const to = stateFile().replace(/\.json$/, `.unreadable-${Date.now()}.json`);
  try {
    patiently(() => fs.renameSync(stateFile(), to));
    aside = to;
  } catch (err) {
    block(err);
  }
  return null;
}

function block(err) {
  blocked = `Another program keeps ${stateFile()} from being read, so nothing is written over it. Start Meccha again. ${errorText(err)}`;
}

const foldersOf = (state) => (Array.isArray(state.workspaces) ? state.workspaces.map((w) => w && w.path).filter((p) => typeof p === 'string') : []);

/** The preferences, before the window exists: its colours depend on them. */
function readPrefs() {
  try {
    return JSON.parse(fs.readFileSync(prefsFile(), 'utf8')) || {};
  } catch {}
  loaded = loaded || readState();
  return (loaded && loaded.state.prefs) || {};
}

function savePrefs(prefs) {
  const text = JSON.stringify(prefs || {});
  if (text === savePrefs.last) return;
  // At once: of two writes on their way the older one could end last.
  try {
    fs.writeFileSync(prefsFile(), text);
    savePrefs.last = text;
  } catch {}
}

function takeApart() {
  if (typeof early === 'string') loaded = loaded || readState();
  if (!loaded) return;
  const { chats: saved, ...rest } = loaded.state;
  loaded = null;
  if (base === null) base = JSON.stringify(rest);
  for (const [id, chat] of Object.entries(saved || {})) if (!chats.has(id)) chats.set(id, JSON.stringify(chat));
}

/**
 * update: { base, chats: { id: json }, ids } (ids: every chat there is, in
 * order). Answers with the ids of chats that were never sent.
 */
function apply(update) {
  takeApart();
  base = update.base;
  for (const [id, json] of Object.entries(update.chats || {})) if (typeof json === 'string') chats.set(id, json);
  const kept = new Map();
  for (const id of update.ids || []) if (chats.has(id)) kept.set(id, chats.get(id));
  chats = kept;
  const missing = (update.ids || []).filter((id) => !chats.has(id));
  try {
    const state = JSON.parse(base);
    folders = foldersOf(state);
    savePrefs(state.prefs);
  } catch {}
  return missing;
}

/** The file in pieces of about a megabyte. */
function* pieces() {
  const head = base.trimEnd().slice(0, -1);
  let part = `${head}${head.trim() === '{' ? '' : ','}"chats":{`;
  let first = true;
  for (const [id, json] of chats) {
    part += `${first ? '' : ','}${JSON.stringify(id)}:${json}`;
    first = false;
    if (part.length > 1e6) {
      yield part;
      part = '';
    }
  }
  yield `${part}}}`;
}

let version = 0; // counts the changes
let onDisk = 0; // the change the file on disk has
let writing = false;
let lastEnd = 0;
let took = 0;
let timer = null;
let failure = null; // why the last write failed, until one succeeds
let failures = 0;

const dirty = () => onDisk !== version;

function wrote(at) {
  onDisk = Math.max(onDisk, at);
  failures = 0;
  if (failure) send('store:state', { ok: true });
  failure = null;
}

function notWritten(err) {
  const why = `${err.code === 'ENOSPC' ? 'The disk is full.' : errorText(err)} Meccha keeps trying.`;
  failures += 1;
  if (why !== failure) send('store:state', { ok: false, error: why });
  failure = why;
}

async function writeFile() {
  const at = version;
  const file = stateFile();
  const temp = `${file}.tmp`;
  await fs.promises.mkdir(path.dirname(file), { recursive: true });
  const out = await fs.promises.open(temp, 'w');
  try {
    for (const piece of pieces()) await out.write(piece);
    // On the disk itself before it takes the old one's name: a power cut
    // would otherwise leave an empty file in its place.
    await out.sync();
  } finally {
    await out.close();
  }
  if (at > onDisk) fs.renameSync(temp, file); // else flushNow() was quicker
  return at;
}

/** Until it is on disk: after a failure again, with growing pauses. */
function writeSoon() {
  if (blocked || writing || timer || !dirty()) return;
  const gap = failures ? Math.min(30000, 500 * 2 ** failures) : Math.max(GAP, Math.min(10000, took * REST));
  timer = setTimeout(async () => {
    timer = null;
    writing = true;
    const from = Date.now();
    try {
      wrote(await writeFile());
    } catch (err) {
      notWritten(err);
    }
    writing = false;
    lastEnd = Date.now();
    took = lastEnd - from;
    writeSoon();
  }, Math.max(0, lastEnd + gap - Date.now()));
}

/** Write what is not on disk yet, now: the window or the app is about to go. */
function flushNow() {
  if (blocked) return false;
  if (base === null || !dirty()) return true;
  clearTimeout(timer);
  timer = null;
  try {
    const file = stateFile();
    const temp = `${file}.last.tmp`;
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const out = fs.openSync(temp, 'w');
    try {
      for (const piece of pieces()) fs.writeSync(out, piece);
      fs.fsyncSync(out);
    } finally {
      fs.closeSync(out);
    }
    patiently(() => fs.renameSync(temp, file));
    wrote(version);
    return true;
  } catch (err) {
    notWritten(err);
    writeSoon();
    return false;
  }
}

/** Take a change in: { ok, missing, error? }. */
function save(update) {
  if (!update || typeof update.base !== 'string' || !Array.isArray(update.ids)) return { ok: false, error: 'Nothing to save.' };
  const missing = apply(update);
  version += 1;
  writeSoon();
  const error = blocked || failure;
  return error ? { ok: false, error, missing } : { ok: true, missing };
}

function installStore() {
  const off = playtestDir && realModel;
  let given = false; // the text went to the page as it was read
  let reading = null;
  if (!off && !loaded) {
    reading = fs.promises.readFile(stateFile(), 'utf8').catch(() => null);
    early = reading;
    reading.then((raw) => { if (early === reading) early = raw; });
  }
  handle('store:load', async () => {
    if (off) return null;
    if (base !== null) return [...pieces()].join(''); // the page starts again
    // To its end, also when somebody else has looked into the file since: on
    // Windows nothing takes the place of a file that is still open.
    await reading;
    const raw = typeof early === 'string' ? early : null;
    if (raw && !loaded && !given) {
      given = true;
      // The page looks into it at the same time. When it is no good, it asks
      // once more and gets what follows here.
      setImmediate(() => {
        if (base === null && !loaded) loaded = readState();
        if (!loaded) return;
        folders = foldersOf(loaded.state);
        loaded.raw = null;
      });
      return raw;
    }
    loaded = loaded || readState();
    // Folders and chats are gone from view, but not how the person likes the window.
    if (!loaded) return aside || blocked ? JSON.stringify({ version: 2, prefs: readPrefs() }) : null;
    folders = foldersOf(loaded.state);
    return loaded.raw || JSON.stringify(loaded.state);
  });
  // Told once: a page that starts again has said it already.
  handle('store:aside', () => {
    const path = aside;
    aside = '';
    return path;
  });
  handle('store:save', (update) => (off ? { ok: true, missing: [] } : save(update)));
  handleSync(
    'store:saveNow',
    (update) => {
      if (off) return { ok: true, missing: [] };
      const { missing } = save(update);
      return flushNow() ? { ok: true, missing } : { ok: false, missing, error: blocked || failure };
    },
    { ok: false, missing: [] }
  );
}

module.exports = { installStore, readState, readPrefs, flushNow, folders: () => folders, save, pieces };
