'use strict';

// Calls from the window. Only the app's own page, in its own window, may
// make them; what comes in is checked before anything uses it.

const { ipcMain } = require('electron');
const path = require('node:path');
const { fileURLToPath } = require('node:url');

const PAGE = path.join(__dirname, '..', 'renderer', 'index.html');

/** Whether a URL is the app's own page (with or without a query). */
const isPage = (url, page = PAGE) => {
  // As paths: the same file has several addresses, with ~ or [ written out or not.
  let file;
  try {
    file = path.normalize(fileURLToPath(String(url)));
  } catch {
    return false;
  }
  return process.platform === 'win32' ? file.toLowerCase() === path.normalize(page).toLowerCase() : file === path.normalize(page);
};

let window = null;
const setWindow = (win) => { window = win; };
const getWindow = () => (window && !window.isDestroyed() ? window : null);

function trusted(event) {
  const win = getWindow();
  const frame = event.senderFrame;
  return !!win && event.sender === win.webContents && !!frame && !frame.parent && isPage(frame.url);
}

/** handle('chat:send', async (payload, event) => …): payload is always an object. */
function handle(channel, fn) {
  ipcMain.handle(channel, (event, payload) => {
    if (!trusted(event)) throw new Error(`${channel} is not open to this page`);
    return fn(payload && typeof payload === 'object' ? payload : { value: payload }, event);
  });
}

/** A call the page waits for (only what must be known before the first paint, or saved while closing). */
function handleSync(channel, fn, refused = null) {
  ipcMain.on(channel, (event, payload) => {
    event.returnValue = trusted(event) ? fn(payload) : refused;
  });
}

function send(channel, payload) {
  const win = getWindow();
  if (win && !win.webContents.isDestroyed()) win.webContents.send(channel, payload);
}

const text = (value, max = 1e6) => (typeof value === 'string' ? value.slice(0, max) : '');
const errorText = (err) => String((err && err.message) || err);

module.exports = { PAGE, isPage, setWindow, getWindow, handle, handleSync, send, text, errorText };
