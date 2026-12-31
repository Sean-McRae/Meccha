'use strict';

// The sign of voice mode: a small strip that stays above every program while
// the microphone may be open and Meccha's window is not in front. It never
// takes the focus. The page says what stands on it (js/talk-view.js), its
// buttons go back to the page.

const { BrowserWindow, ipcMain, screen } = require('electron');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { playtestDir } = require('./flags.js');
const { getWindow, handle, send, text } = require('./ipc.js');

const PAGE = path.join(__dirname, '..', 'renderer', 'sign.html');
const WIDTH = 440;
const HEIGHT = 76;
const EDGE = 24; // from the end of the screen
const ACTS = ['mute', 'unmute', 'press', 'release', 'hush', 'stop', 'show'];

let sign = null;
let ready = false;
let shows = null; // what stands on it; null: voice mode is off
let place = null; // where the person moved it

/** What the page may put on it. */
function wanted(given) {
  if (!given || given.on !== true) return null;
  const levels = Array.isArray(given.levels) ? given.levels.filter((l) => Number.isFinite(l)).slice(-100) : [];
  return {
    state: text(given.state, 20), title: text(given.title, 60), words: text(given.words, 300),
    muted: given.muted === true, holds: given.holds === true, speaks: given.speaks === true, dark: given.dark === true, calm: given.calm === true,
    voice: Number.isFinite(given.voice) ? given.voice : 0, levels,
  };
}

/** Whether it has to be there: the window itself shows the same. */
const needed = (now, win) => !!now && !!win && (win.isMinimized() || !win.isVisible() || !win.isFocused());

function create() {
  const area = screen.getDisplayNearestPoint(screen.getCursorScreenPoint()).workArea;
  const at = place || { x: Math.round(area.x + (area.width - WIDTH) / 2), y: area.y + area.height - HEIGHT - EDGE };
  ready = false;
  sign = new BrowserWindow({
    ...at, width: WIDTH, height: HEIGHT,
    show: false, frame: false, transparent: true, hasShadow: false, resizable: false, maximizable: false, minimizable: false, fullscreenable: false,
    skipTaskbar: true, focusable: false, alwaysOnTop: true, title: 'Meccha listens',
    webPreferences: { preload: path.join(__dirname, 'sign-preload.js'), contextIsolation: true, nodeIntegration: false, sandbox: true, webviewTag: false, spellcheck: false },
  });
  sign.setAlwaysOnTop(true, 'screen-saver');
  sign.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true, skipTransformProcessType: true });
  sign.on('moved', () => {
    if (sign) place = { x: sign.getBounds().x, y: sign.getBounds().y };
  });
  sign.on('closed', () => { sign = null; });
  const wc = sign.webContents;
  wc.setWindowOpenHandler(() => ({ action: 'deny' }));
  wc.on('will-navigate', (event) => event.preventDefault());
  wc.on('did-finish-load', () => {
    ready = true;
    draw();
  });
  sign.loadURL(pathToFileURL(PAGE).href).catch(() => {});
}

function draw() {
  const there = needed(shows, getWindow()) && !playtestDir;
  if (!there) {
    if (sign && !shows) sign.close();
    else if (sign) sign.hide();
    return;
  }
  if (!sign) create();
  if (!ready) return;
  sign.webContents.send('sign:shows', shows);
  if (!sign.isVisible()) sign.showInactive();
}

/** The page is gone, and nobody tells the sign any more. */
function signGone() {
  shows = null;
  draw();
}

/** `win` is the app's window. */
function followWindow(win) {
  for (const name of ['focus', 'blur', 'minimize', 'restore', 'hide', 'show']) win.on(name, draw);
  win.on('closed', signGone);
}

function installSign({ focusWindow }) {
  handle('talk:sign', (given) => {
    shows = wanted(given);
    draw();
    return true;
  });
  ipcMain.on('sign:act', (event, word) => {
    if (!sign || event.sender !== sign.webContents || !ACTS.includes(word)) return;
    if (word === 'show') focusWindow();
    send('talk:act', word);
  });
}

module.exports = { installSign, followWindow, signGone, wanted, needed };
