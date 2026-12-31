'use strict';

// Telling the person something while the window is not in front: a system
// notification, and the taskbar or dock while replies are being written.

const { app, Notification } = require('electron');
const { playtestDir } = require('./flags.js');
const { getWindow, handle, send, text } = require('./ipc.js');
const { focusWindow } = require('./window.js');

const shown = new Map(); // chat id -> Notification; also keeps them from being collected
const told = []; // what the playtest would have shown

/** `test`: the person asked to see one, so also while the window is in front. */
function notify({ title, body, chatId, test }) {
  const win = getWindow();
  if (!win || (win.isFocused() && test !== true)) return { ok: true, shown: false };
  const content = { title: text(title, 200) || 'Meccha', body: text(body, 400) };
  if (playtestDir) {
    told.push({ ...content, chatId });
    return { ok: true, shown: true };
  }
  if (!Notification.isSupported()) return { ok: false, error: 'This system shows no notifications.' };
  const id = text(chatId, 200);
  const before = shown.get(id);
  if (before) before.close();
  const note = new Notification(content);
  const forget = () => {
    if (shown.get(id) === note) shown.delete(id);
  };
  note.on('click', () => {
    forget();
    focusWindow();
    send('app:notifyClick', { chatId: id });
  });
  note.on('failed', forget);
  shown.set(id, note);
  if (shown.size > 20) shown.delete(shown.keys().next().value);
  note.show();
  return { ok: true, shown: true };
}

function setBusy({ running }) {
  const win = getWindow();
  const count = Math.max(0, Math.floor(Number(running)) || 0);
  if (process.platform === 'darwin') {
    // The number alone: to draw a bar, macOS first asks its icon service for
    // our icon, and the whole app stands still until that answers.
    if (app.dock) app.dock.setBadge(count ? String(count) : '');
  } else if (win) {
    win.setProgressBar(count ? 2 : -1, { mode: count ? 'indeterminate' : 'none' });
  }
  return { ok: true };
}

function installNotifications() {
  handle('app:notify', notify);
  handle('app:setBusy', setBusy);
}

module.exports = { installNotifications, setBusy, told };
