'use strict';

// A long message, written in the person's own editor: it lies in a file of its
// own there, and every time they save it, it comes back into the message box.

const { app, shell } = require('electron');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const { handle, send, errorText } = require('./ipc.js');
const incognito = require('./incognito.js');

const NAME = 'Message to Meccha.txt';
const MOST = 5 * 1024 * 1024;
const WEEK = 7 * 24 * 3600 * 1000;
const root = () => path.join(app.getPath('userData'), 'drafts');
const open = new Map(); // id -> { dir, file, text, watcher, timer }

/** What an editor saved: UTF-8 or UTF-16, with any line ends. null while it is being written. */
function readDraft(file) {
  try {
    if (fs.statSync(file).size > MOST) return null;
    const bytes = fs.readFileSync(file);
    const wide = bytes[0] === 0xff && bytes[1] === 0xfe;
    return bytes.toString(wide ? 'utf16le' : 'utf8').replace(/^\ufeff/, '').replace(/\r\n?/g, '\n').replace(/\n+$/, '');
  } catch {
    return null;
  }
}

function look(id) {
  const draft = open.get(id);
  const text = draft && readDraft(draft.file);
  if (text === null || text === undefined || text === draft.text) return;
  draft.text = text;
  send('draft:saved', { id, text });
}

async function edit({ text, incognito: chat }) {
  const id = randomUUID();
  const words = String(text == null ? '' : text);
  let file = '';
  try {
    const dir = path.join(chat ? await incognito.folderFor(chat, 'drafts') : root(), id);
    file = path.join(dir, NAME);
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    fs.writeFileSync(file, words, { mode: 0o600 });
    const draft = { dir, file, text: words.replace(/\n+$/, ''), timer: null };
    // The folder, not the file: many editors save by putting a new file in its place.
    draft.watcher = fs.watch(dir, () => {
      clearTimeout(draft.timer);
      draft.timer = setTimeout(look, 60, id);
    });
    draft.watcher.on('error', () => {});
    open.set(id, draft);
  } catch (err) {
    return { ok: false, error: `The message could not be put into a file: ${errorText(err)}` };
  }
  const failed = await shell.openPath(file);
  if (!failed) return { ok: true, id };
  done({ id });
  return { ok: false, error: failed };
}

/** Back in the window for good: what was saved last, and the file is gone. */
function done({ id }) {
  const draft = open.get(id);
  if (!draft) return { ok: true, text: null };
  open.delete(id);
  clearTimeout(draft.timer);
  draft.watcher.close();
  const text = readDraft(draft.file);
  try {
    fs.rmSync(draft.dir, { recursive: true, force: true });
  } catch {} // the editor holds it: gone with the old ones
  return { ok: true, text: text === null ? draft.text : text };
}

/** Files that were left open when the app was closed stay for a week. */
function clean(now = Date.now()) {
  let names = [];
  try {
    names = fs.readdirSync(root());
  } catch {}
  for (const name of names) {
    const dir = path.join(root(), name);
    try {
      if (now - fs.statSync(dir).mtimeMs > WEEK) fs.rmSync(dir, { recursive: true, force: true });
    } catch {}
  }
}

function installDrafts() {
  clean();
  handle('draft:edit', edit);
  handle('draft:done', done);
}

module.exports = { installDrafts, edit, done, clean, readDraft };
