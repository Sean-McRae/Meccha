'use strict';

// The window's memory (folders, chats, preferences) in one file,
// desktop-state.json. The window sends the chats that changed, already
// written out as JSON; the file is put together here and written beside the
// old one, so neither a long chat history nor a crash costs anything.

const { app } = require('electron');
const path = require('node:path');
const fs = require('node:fs');

const { playtestDir, realModel } = require('./flags.js');
const { handle, handleSync, errorText } = require('./ipc.js');

const GAP = 1500; // between two writes, at least

const stateFile = () => path.join(app.getPath('userData'), 'desktop-state.json');
const prefsFile = () => path.join(app.getPath('userData'), 'desktop-prefs.json');

let base = null; // everything but the chats, as JSON
let chats = new Map(); // chat id -> its JSON
let loaded = null; // the file as it was read, until the first save takes it apart
let folders = [];
let aside = ''; // where a file went that could not be read
let blocked = ''; // why nothing may be written: it would replace chats that nobody has read

function readState() {
  let raw;
  try {
    raw = fs.readFileSync(stateFile(), 'utf8');
    const state = JSON.parse(raw);
    if (state && typeof state === 'object' && !Array.isArray(state)) return { raw, state };
  } catch (err) {
    if (err.code === 'ENOENT') return null;
  }
  // Never write over chats that could not be read: put them aside.
  const to = stateFile().replace(/\.json$/, `.unreadable-${Date.now()}.json`);
  try {
    fs.renameSync(stateFile(), to);
    aside = to;
  } catch (err) {
    blocked = `The chats in ${stateFile()} could not be read, so nothing is written over them. ${errorText(err)}`;
  }
  return null;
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

let writing = null;
let again = false;
let lastEnd = 0;
let timer = null;
let failure = null;
let saves = 0; // writes made at once: a slow one begun before is out of date

async function writeFile() {
  const before = saves;
  const file = stateFile();
  const temp = `${file}.tmp`;
  await fs.promises.mkdir(path.dirname(file), { recursive: true });
  const out = await fs.promises.open(temp, 'w');
  try {
    for (const piece of pieces()) await out.write(piece);
  } finally {
    await out.close();
  }
  if (before === saves) fs.renameSync(temp, file);
}

function writeSoon() {
  if (blocked) return;
  if (writing) {
    again = true;
    return;
  }
  if (timer) return;
  timer = setTimeout(() => {
    timer = null;
    writing = writeFile()
      .then(() => { failure = null; }, (err) => { failure = err.code === 'ENOSPC' ? 'The disk is full.' : String(err.message || err); })
      .finally(() => {
        writing = null;
        lastEnd = Date.now();
        if (again) {
          again = false;
          writeSoon();
        }
      });
  }, Math.max(0, lastEnd + GAP - Date.now()));
}

/** Write what is not on disk yet, now: the window or the app is about to go. */
function flushNow() {
  if (blocked) return false;
  if (base === null || (!timer && !writing && !again)) return true;
  clearTimeout(timer);
  timer = null;
  again = false;
  try {
    const file = stateFile();
    const temp = `${file}.last.tmp`;
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const out = fs.openSync(temp, 'w');
    try {
      for (const piece of pieces()) fs.writeSync(out, piece);
    } finally {
      fs.closeSync(out);
    }
    fs.renameSync(temp, file);
    saves += 1;
    return true;
  } catch (err) {
    failure = errorText(err);
    return false;
  }
}

/** Take a change in: { ok, missing, error? }. */
function save(update) {
  if (!update || typeof update.base !== 'string' || !Array.isArray(update.ids)) return { ok: false, error: 'Nothing to save.' };
  const missing = apply(update);
  writeSoon();
  const error = blocked || failure;
  return error ? { ok: false, error, missing } : { ok: true, missing };
}

function installStore() {
  const off = playtestDir && realModel;
  handle('store:load', () => {
    if (off) return null;
    if (base !== null) return [...pieces()].join(''); // the page starts again
    loaded = loaded || readState();
    // Folders and chats are gone from view, but not how the person likes the window.
    if (!loaded) return aside || blocked ? JSON.stringify({ version: 2, prefs: readPrefs() }) : null;
    folders = foldersOf(loaded.state);
    const { raw } = loaded;
    loaded.raw = null;
    return raw || JSON.stringify(loaded.state);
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
      const result = save(update);
      return { ...result, ok: flushNow() && result.ok };
    },
    { ok: false, missing: [] }
  );
}

module.exports = { installStore, readState, readPrefs, flushNow, folders: () => folders, save, pieces };
