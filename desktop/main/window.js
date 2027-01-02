'use strict';

// The one window: its size and place, its title bar, its colours before the
// page has painted, what the page may not do, and asking before it closes
// while replies are running.

const { app, BrowserWindow, dialog, Menu, clipboard, nativeTheme, screen, session, shell } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const { pathToFileURL } = require('node:url');

const { playtestDir, realModel } = require('./flags.js');
const { PAGE, isPage, setWindow, getWindow, handle, send, text } = require('./ipc.js');

const MIN_WIDTH = 720;
const MIN_HEIGHT = 520;
const TITLE_BAR = 46; // --topbar
// --bg and --text-2 of renderer/styles/tokens.css, for what the system paints:
// the window before the page is there, and the window buttons.
const COLORS = {
  light: { background: '#fcfcfb', symbols: '#535b5a' },
  dark: { background: '#1c1e1f', symbols: '#adb4b3' },
};
const ZOOMS = [0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
const CAPTION = 138; // what the three buttons take, --caption

const mac = process.platform === 'darwin';
let dark = false;
let zoom = 1;
let closing = false; // the person said yes, or an update restarts the app
let running = () => 0;
let show = () => {};

// ── Size and place ─────────────────────────────────────────────────────────

const windowFile = () => path.join(app.getPath('userData'), 'window.json');

function loadWindowState() {
  try {
    const saved = JSON.parse(fs.readFileSync(windowFile(), 'utf8'));
    if (!saved || typeof saved.width !== 'number' || typeof saved.height !== 'number') return null;
    if (ZOOMS.includes(saved.zoom)) zoom = saved.zoom;
    const size = { width: Math.max(MIN_WIDTH, saved.width), height: Math.max(MIN_HEIGHT, saved.height), maximized: !!saved.maximized };
    if (typeof saved.x !== 'number' || typeof saved.y !== 'number') return size;
    const at = { x: saved.x, y: saved.y, width: size.width, height: size.height };
    const area = screen.getDisplayMatching(at).workArea;
    const visible = at.x < area.x + area.width - 80 && at.x + at.width > area.x + 80 && at.y < area.y + area.height - 80 && at.y + at.height > area.y + 40;
    return visible ? { ...size, x: at.x, y: at.y } : size;
  } catch {
    return null;
  }
}

let saveTimer = null;

function saveWindowState() {
  clearTimeout(saveTimer);
  saveTimer = null;
  const win = getWindow();
  if (!win || win.isMinimized() || win.isFullScreen()) return;
  try {
    const maximized = win.isMaximized();
    const bounds = maximized ? win.getNormalBounds() : win.getBounds();
    fs.mkdirSync(path.dirname(windowFile()), { recursive: true });
    fs.writeFileSync(windowFile(), JSON.stringify({ ...bounds, maximized, zoom }));
  } catch {}
}

function saveWindowStateSoon() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(saveWindowState, 500);
}

// ── Colours and zoom ───────────────────────────────────────────────────────

const overlay = () => {
  const { background, symbols } = COLORS[dark ? 'dark' : 'light'];
  return { color: background, symbolColor: symbols, height: Math.round(TITLE_BAR * zoom) };
};

function paint(win) {
  win.setBackgroundColor(COLORS[dark ? 'dark' : 'light'].background);
  if (!mac) win.setTitleBarOverlay(overlay());
}

const trafficLights = () => ({ x: 16, y: Math.round((TITLE_BAR * zoom - 14) / 2) });

let captionKey = null;

// The page is zoomed, the system's buttons are not: they need more of the
// page's pixels when it is small.
async function fitCaption(win) {
  const wc = win.webContents;
  if (mac) {
    win.setWindowButtonPosition(trafficLights());
    return;
  }
  win.setTitleBarOverlay(overlay());
  const old = captionKey;
  captionKey = null;
  try {
    if (old) await wc.removeInsertedCSS(old);
    if (zoom !== 1) captionKey = await wc.insertCSS(`:root[data-platform]:not([data-fullscreen]) { --caption: ${Math.ceil(CAPTION / zoom)}px }`);
  } catch {}
}

/** 1: larger, -1: smaller, 0: as it was made. */
function zoomBy(step) {
  const win = getWindow();
  if (!win) return;
  const at = Math.max(0, ZOOMS.indexOf(zoom));
  zoom = step === 0 ? 1 : ZOOMS[Math.min(ZOOMS.length - 1, Math.max(0, at + step))];
  win.webContents.setZoomFactor(zoom);
  fitCaption(win);
  saveWindowStateSoon();
}

function installKeys(win) {
  if (mac) return; // the menu has them
  win.webContents.on('before-input-event', (event, input) => {
    if (input.type !== 'keyDown') return;
    let act = null;
    if (input.key === 'F11' && !input.control && !input.alt && !input.meta) act = () => win.setFullScreen(!win.isFullScreen());
    else if (input.control && !input.alt && !input.meta) {
      if (input.key === '+' || input.key === '=') act = () => zoomBy(1);
      else if (input.key === '-' || input.key === '_') act = () => zoomBy(-1);
      else if (input.key === '0' && !input.shift) act = () => zoomBy(0);
    }
    if (!act) return;
    event.preventDefault();
    act();
  });
}

// ── What the page may not do ───────────────────────────────────────────────

const outside = []; // what the playtest would have opened

function openOutside(url) {
  let parsed;
  try {
    parsed = new URL(String(url));
  } catch {
    return false;
  }
  if (!['http:', 'https:', 'mailto:'].includes(parsed.protocol)) return false;
  if (playtestDir) outside.push(parsed.href);
  else shell.openExternal(parsed.href).catch(() => {});
  return true;
}

function lockDown(win) {
  const wc = win.webContents;
  wc.setWindowOpenHandler(({ url }) => {
    openOutside(url);
    return { action: 'deny' };
  });
  // A PDF is shown by Chromium's own viewer, in a frame of its own: the file
  // at the address made for it (made.js), and in that the viewer.
  const ofPdf = (url) => /^(?:meccha-media:\/\/file\/|chrome-extension:\/\/mhjfbmdgcfjbbpaeojofohoefgiehjai\/)/.test(url);
  const stay = (event) => {
    if (event.isMainFrame === false && ofPdf(event.url)) return;
    if (event.isMainFrame !== false && isPage(event.url)) return; // a reload
    event.preventDefault();
    if (event.isMainFrame !== false && /^https?:/i.test(event.url)) openOutside(event.url);
  };
  wc.on('will-navigate', stay);
  wc.on('will-frame-navigate', stay);
  wc.on('will-redirect', stay);
  wc.on('will-attach-webview', (event) => event.preventDefault());
  // The microphone belongs to the CLI, notifications to the main process.
  const allowed = (permission) => permission === 'clipboard-sanitized-write';
  session.defaultSession.setPermissionRequestHandler((_wc, permission, answer) => answer(allowed(permission)));
  session.defaultSession.setPermissionCheckHandler((_wc, permission) => allowed(permission));
  session.defaultSession.setDevicePermissionHandler(() => false);
}

function installContextMenu(win) {
  // Right-click menu for text fields, links and selected page text. Electron
  // gives no menu on Windows/Linux (see menu.js), so without this there is no
  // right-click copy or paste either.
  win.webContents.on('context-menu', (_event, params) => {
    const template = [];
    if (params.isEditable) {
      const flags = params.editFlags || {};
      template.push(
        { role: 'cut', enabled: flags.canCut !== false },
        { role: 'copy', enabled: flags.canCopy !== false },
        { label: 'Paste', enabled: flags.canPaste !== false, click: () => win.webContents.paste() },
        { type: 'separator' },
        { role: 'selectAll' }
      );
    } else {
      if (/^(https?|mailto):/i.test(params.linkURL || '')) {
        template.push({ label: 'Open link', click: () => openOutside(params.linkURL) }, { label: 'Copy link', click: () => clipboard.writeText(params.linkURL) });
      }
      if (params.selectionText && params.selectionText.trim()) template.push({ role: 'copy' });
    }
    if (template.length) Menu.buildFromTemplate(template).popup({ window: win });
  });
}

// ── Closing, crashes ───────────────────────────────────────────────────────

/** Ask before running replies end. True: go on. */
async function agreeToStop(verb) {
  const win = getWindow();
  const count = running();
  if (!win || !count || playtestDir) return true;
  const { response } = await dialog.showMessageBox(win, {
    type: 'question',
    buttons: ['Keep working', `Stop and ${verb}`],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
    message: count === 1 ? 'Meccha is still working in one chat' : `Meccha is still working in ${count} chats`,
    detail: 'What is done so far is kept, and each chat can go on from there later.',
  });
  return response === 1;
}

function installClosing(win) {
  let asking = false;
  win.on('close', async (event) => {
    saveWindowState();
    if (closing || playtestDir || !running()) return;
    event.preventDefault();
    if (asking) return;
    asking = true;
    const yes = await agreeToStop('close').catch(() => true);
    asking = false;
    if (!yes) return;
    closing = true;
    app.quit();
  });
}

/** The next close asks nothing (an update is about to start the app again). */
const closeWithoutAsking = () => { closing = true; };

function installRecovery(win, { onGone }) {
  let gone = [];
  win.webContents.on('render-process-gone', (_event, details) => {
    onGone();
    if (details.reason === 'clean-exit' || closing) return;
    console.error(`The page stopped: ${details.reason} (${details.exitCode})`);
    const now = Date.now();
    gone = gone.filter((at) => now - at < 60000).concat(now);
    if (gone.length <= 2) {
      win.webContents.reload();
      return;
    }
    dialog.showErrorBox('Meccha has to close', 'The window stopped several times in a row. Open Meccha again. If it happens again, report it on GitHub.');
    closing = true;
    app.quit();
  });
  // A reload starts the page anew: nobody listens to the old replies. Only once
  // it has happened: a navigation that starts may still be refused (lockDown).
  win.webContents.on('did-navigate', () => onGone());
}

// ── The window ─────────────────────────────────────────────────────────────

const stateNow = (win) => ({ fullscreen: win.isFullScreen(), maximized: win.isMaximized(), focused: win.isFocused(), away: win.isMinimized() || !win.isVisible(), zoom });

function focusWindow() {
  const win = getWindow();
  if (!win) return;
  if (win.isMinimized()) win.restore();
  if (!win.isVisible()) win.show();
  win.focus();
}

/** hooks: { prefs, running, onGone } */
function createWindow(hooks) {
  running = hooks.running;
  const theme = ['light', 'dark'].includes(hooks.prefs.theme) ? hooks.prefs.theme : 'system';
  nativeTheme.themeSource = theme;
  dark = nativeTheme.shouldUseDarkColors;
  const saved = loadWindowState();
  const win = new BrowserWindow({
    width: saved ? saved.width : 1320,
    height: saved ? saved.height : 860,
    ...(saved && saved.x !== undefined ? { x: saved.x, y: saved.y } : {}),
    minWidth: MIN_WIDTH,
    minHeight: MIN_HEIGHT,
    backgroundColor: COLORS[dark ? 'dark' : 'light'].background,
    title: 'Meccha',
    ...(mac ? { titleBarStyle: 'hiddenInset', trafficLightPosition: trafficLights() } : { titleBarStyle: 'hidden', titleBarOverlay: overlay() }),
    autoHideMenuBar: true,
    show: false,
    webPreferences: {
      preload: path.join(__dirname, '..', 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      webviewTag: false,
      spellcheck: false,
      backgroundThrottling: false,
    },
  });
  setWindow(win);
  if (!mac) win.setMenuBarVisibility(false);

  // Shown once the page has built itself (its first title), so it does not
  // appear empty; soon after its first paint at the latest.
  let shown = false;
  show = () => {
    if (shown || win.isDestroyed()) return;
    shown = true;
    if (saved && saved.maximized) win.maximize();
    // The playtest works beside whatever the person at the computer does.
    if (playtestDir) win.showInactive();
    else win.show();
    send('window:state', stateNow(win));
  };
  win.once('ready-to-show', () => setTimeout(show, 1500));
  win.webContents.on('did-fail-load', show);

  for (const name of ['resize', 'move']) win.on(name, saveWindowStateSoon);
  for (const name of ['focus', 'blur', 'maximize', 'unmaximize', 'enter-full-screen', 'leave-full-screen', 'minimize', 'restore', 'hide', 'show']) {
    win.on(name, () => send('window:state', stateNow(win)));
  }
  win.webContents.on('did-finish-load', () => {
    win.webContents.setZoomFactor(zoom);
    captionKey = null;
    fitCaption(win);
  });
  // The system shuts down: no questions.
  win.on('query-session-end', () => {
    saveWindowState();
    closing = true;
  });
  win.on('closed', () => {
    setWindow(null);
    hooks.onGone();
  });
  lockDown(win);
  installKeys(win);
  installContextMenu(win);
  installClosing(win);
  installRecovery(win, hooks);

  // Not loadFile(): it does not write out a % in the folder's name.
  win.loadURL(`${pathToFileURL(PAGE).href}${playtestDir && realModel ? '?playtest=1' : ''}`).catch(() => {});
  return win;
}

function installWindow() {
  handle('app:setTitle', ({ value }) => {
    const win = getWindow();
    win.setTitle(text(value, 300) || 'Meccha');
    show();
    send('window:state', stateNow(win));
    return true;
  });
  handle('window:theme', ({ theme, dark: wanted }) => {
    const win = getWindow();
    if (['system', 'light', 'dark'].includes(theme) && nativeTheme.themeSource !== theme) nativeTheme.themeSource = theme;
    dark = typeof wanted === 'boolean' ? wanted : nativeTheme.shouldUseDarkColors;
    if (win) paint(win);
    return true;
  });
  handle('app:openExternal', ({ value }) => openOutside(text(value, 8000)));
}

module.exports = { COLORS, TITLE_BAR, createWindow, installWindow, focusWindow, zoomBy, agreeToStop, closeWithoutAsking, outside };
