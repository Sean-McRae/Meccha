'use strict';

// Electron main process for the Meccha desktop client.
//
// Nothing of the CLI is reimplemented here: the Terminal view runs the real
// `meccha` binary inside a real PTY (node-pty), so every interactive feature
// works unchanged, and the Chat view runs the same binary with
// `-p --output-format stream-json` against the same sessions, config and
// permissions. The app is a window around the CLI, not a second product.

const { app, BrowserWindow, ipcMain, dialog, Menu, shell, clipboard, screen } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const http = require('node:http');
const { spawn, spawnSync } = require('node:child_process');
const readline = require('node:readline');

const { version } = require('./package.json');
const updater = require('./updater.js');

// A promise the commands wait for before starting a CLI process: on a
// packaged app it keeps the bundled CLI in sync with the latest release.
let cliReady = Promise.resolve();
let cliSyncing = null;
let cliVersionNow = null;

let pty = null;
let ptyError = null;
try {
  pty = require('node-pty');
} catch (err) {
  ptyError = String((err && err.message) || err);
}

const MODES = new Set(['default', 'acceptEdits', 'sandbox', 'plan', 'bypassPermissions', 'dontAsk']);
const exeName = () => (process.platform === 'win32' ? 'meccha.exe' : 'meccha');

function bundledCliPath() {
  if (!app.isPackaged) return null;
  return path.join(process.resourcesPath, 'bin', exeName());
}

function resolveMeccha() {
  if (process.env.MECCHA_BIN && fs.existsSync(process.env.MECCHA_BIN)) return process.env.MECCHA_BIN;
  const bundled = bundledCliPath();
  if (bundled && fs.existsSync(bundled)) return bundled;
  const dev = path.join(__dirname, 'vendor', exeName());
  if (fs.existsSync(dev)) return dev;
  // Development: the `meccha` on PATH (for example ~/.cargo/bin/meccha).
  return exeName();
}

function parseCliVersion(text) {
  const cleaned = String(text || '')
    .trim()
    .replace(/^meccha\s+/i, '');
  const first = cleaned.split(/\s+/)[0] || '';
  return first.replace(/^v/i, '') || null;
}

function binaryFound() {
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) return { path: binary, found: fs.existsSync(binary) };
  const dirs = (process.env.PATH || '').split(path.delimiter);
  for (const dir of dirs) {
    const candidate = path.join(dir, binary);
    if (fs.existsSync(candidate)) return { path: candidate, found: true };
  }
  return { path: binary, found: false };
}

function makeExecutable(file) {
  if (process.platform !== 'win32') {
    try {
      fs.chmodSync(file, 0o755);
    } catch {}
  }
}

function childEnv() {
  const env = { ...process.env, MECCHA_DESKTOP: '1', NO_COLOR: '1' };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.ELECTRON_NO_ATTACH_CONSOLE;
  return env;
}

function existingDir(dir) {
  try {
    if (dir && fs.existsSync(dir) && fs.statSync(dir).isDirectory()) return dir;
  } catch {}
  return os.homedir();
}

function run(cmd, args, opts = {}) {
  const result = spawnSync(cmd, args, { encoding: 'utf8', windowsHide: true, ...opts });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const text = `${result.stderr || ''}${result.stdout || ''}`.trim();
    throw new Error(text || `${cmd} exited with ${result.status}`);
  }
  return result.stdout || '';
}

// ── Windows ────────────────────────────────────────────────────────────────

let mainWindow = null;
let fakeUpdateServer = null;
const playtestDir = (() => {
  const arg = process.argv.find((a) => a.startsWith('--playtest='));
  if (arg) return arg.slice('--playtest='.length);
  if (process.env.MECCHA_DESKTOP_PLAYTEST) return process.env.MECCHA_DESKTOP_PLAYTEST;
  return null;
})();

function buildMenu() {
  // macOS needs an Edit menu for Cmd+C/Cmd+V in text fields. On Windows and
  // Linux the menu is removed so Ctrl+C reaches the terminal as an interrupt.
  if (process.platform !== 'darwin') {
    Menu.setApplicationMenu(null);
    return;
  }
  Menu.setApplicationMenu(
    Menu.buildFromTemplate([
      {
        label: 'Meccha',
        submenu: [{ role: 'about' }, { type: 'separator' }, { role: 'hide' }, { role: 'hideOthers' }, { role: 'unhide' }, { type: 'separator' }, { role: 'quit' }],
      },
      {
        label: 'Edit',
        submenu: [{ role: 'undo' }, { role: 'redo' }, { type: 'separator' }, { role: 'cut' }, { role: 'copy' }, { role: 'paste' }, { role: 'selectAll' }],
      },
      {
        label: 'View',
        submenu: [{ role: 'reload' }, { role: 'toggleDevTools' }, { type: 'separator' }, { role: 'resetZoom' }, { role: 'zoomIn' }, { role: 'zoomOut' }, { type: 'separator' }, { role: 'togglefullscreen' }],
      },
      { label: 'Window', submenu: [{ role: 'minimize' }, { role: 'zoom' }, { role: 'close' }] },
    ])
  );
}

function installContextMenu(win) {
  // Right-click menu for text fields and selected page text. Electron gives
  // no menu on Windows/Linux (see buildMenu), so without this there is no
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
    } else if (params.selectionText && params.selectionText.trim()) {
      template.push({ role: 'copy' });
    }
    if (!template.length) return;
    Menu.buildFromTemplate(template).popup({ window: win });
  });
}

function windowFile() {
  return path.join(app.getPath('userData'), 'window.json');
}

function loadWindowState() {
  if (playtestDir) return null;
  try {
    const saved = JSON.parse(fs.readFileSync(windowFile(), 'utf8'));
    if (!saved || typeof saved.width !== 'number' || typeof saved.height !== 'number') return null;
    if (saved.width < 980 || saved.height < 620) return null;
    if (typeof saved.x === 'number' && typeof saved.y === 'number') {
      const area = screen.getDisplayMatching({ x: saved.x, y: saved.y, width: saved.width, height: saved.height }).workArea;
      const visible = saved.x < area.x + area.width - 80 && saved.x + saved.width > area.x + 80 && saved.y < area.y + area.height - 80 && saved.y + saved.height > area.y + 40;
      if (!visible) return { width: saved.width, height: saved.height, maximized: !!saved.maximized };
    }
    return saved;
  } catch {
    return null;
  }
}

function saveWindowState(win) {
  if (playtestDir) return;
  try {
    if (!win || win.isDestroyed() || win.isMinimized()) return;
    const maximized = win.isMaximized();
    const bounds = maximized ? win.getNormalBounds() : win.getBounds();
    fs.mkdirSync(path.dirname(windowFile()), { recursive: true });
    fs.writeFileSync(windowFile(), JSON.stringify({ ...bounds, maximized }));
  } catch {}
}

function createWindow() {
  const { found, path: binary } = binaryFound();
  if (found) makeExecutable(binary);
  const saved = loadWindowState();
  const options = {
    width: saved ? saved.width : 1320,
    height: saved ? saved.height : 860,
    minWidth: 980,
    minHeight: 620,
    backgroundColor: '#0b0d12',
    title: 'Meccha',
    autoHideMenuBar: true,
    show: false,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      spellcheck: false,
      backgroundThrottling: false,
    },
  };
  if (saved && typeof saved.x === 'number' && typeof saved.y === 'number') {
    options.x = saved.x;
    options.y = saved.y;
  }
  mainWindow = new BrowserWindow(options);
  mainWindow.setMenuBarVisibility(false);
  if (saved && saved.maximized) mainWindow.maximize();
  mainWindow.once('ready-to-show', () => mainWindow.show());
  mainWindow.on('resize', () => saveWindowState(mainWindow));
  mainWindow.on('move', () => saveWindowState(mainWindow));
  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  mainWindow.webContents.on('will-navigate', (event, url) => {
    if (!url.startsWith('file://')) {
      event.preventDefault();
      if (/^https?:\/\//i.test(url)) shell.openExternal(url);
    }
  });
  mainWindow.loadFile(path.join(__dirname, 'renderer', 'index.html'), playtestDir ? { query: { playtest: '1' } } : undefined);
  installContextMenu(mainWindow);
  mainWindow.webContents.once('did-finish-load', () => {
    if (playtestDir) runPlaytest(mainWindow, path.resolve(playtestDir)).catch((err) => {
      try {
        fs.mkdirSync(path.resolve(playtestDir), { recursive: true });
        fs.writeFileSync(
          path.join(path.resolve(playtestDir), 'report.json'),
          JSON.stringify({ checks: [{ name: 'playtest ran', ok: false, detail: String((err && err.stack) || err) }] }, null, 2)
        );
      } catch {}
      app.exit(1);
    });
  });
  mainWindow.on('closed', () => {
    stopAllChildren();
    mainWindow = null;
  });
}

// ── CLI helpers ────────────────────────────────────────────────────────────

function runCli(args, timeoutMs = 20000) {
  return new Promise((resolve) => {
    const binary = resolveMeccha();
    if (path.isAbsolute(binary)) makeExecutable(binary);
    let proc;
    try {
      proc = spawn(binary, args, { env: childEnv(), stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
    } catch (err) {
      resolve({ ok: false, error: String((err && err.message) || err), stdout: '', stderr: '' });
      return;
    }
    let out = '';
    let errOut = '';
    let done = false;
    const finish = (result) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve(result);
    };
    const timer = setTimeout(() => {
      try { proc.kill(); } catch {}
      finish({ ok: false, error: 'meccha took too long to answer.', stdout: out, stderr: errOut });
    }, timeoutMs);
    proc.stdout.on('data', (chunk) => { out += chunk; });
    proc.stderr.on('data', (chunk) => { errOut += chunk; });
    proc.on('error', (err) => finish({ ok: false, error: String((err && err.message) || err), stdout: out, stderr: errOut }));
    proc.on('close', (code) => {
      const lastLine = errOut.trim().split('\n').filter(Boolean).pop() || '';
      finish({ ok: code === 0, code, stdout: out, stderr: errOut, error: code === 0 ? null : lastLine || `meccha exited with code ${code}` });
    });
  });
}

// ── App info, folders, clipboard, titles, dialogs ──────────────────────────

ipcMain.handle('app:info', async () => {
  const { found, path: binary } = binaryFound();
  let cliVersion = cliVersionNow;
  if (found && !cliVersion) {
    const res = await runCli(['--version'], 8000);
    if (res.ok) cliVersion = parseCliVersion(res.stdout);
  }
  return {
    appVersion: version,
    cliVersion,
    platform: process.platform,
    arch: process.arch,
    binary,
    binaryFound: found,
    home: os.homedir(),
    cwd: process.cwd(),
    pty: !!pty,
    ptyError,
    isPackaged: app.isPackaged,
    supportsInstall: app.isPackaged && (process.platform === 'win32' || process.platform === 'darwin' || !!process.env.APPIMAGE || process.platform === 'linux'),
    userData: app.getPath('userData'),
  };
});

ipcMain.handle('dialog:pickFolder', async () => {
  if (!mainWindow) return null;
  const picked = await dialog.showOpenDialog(mainWindow, {
    title: 'Open a folder',
    properties: ['openDirectory', 'createDirectory'],
  });
  if (picked.canceled || !picked.filePaths.length) return null;
  return picked.filePaths[0];
});

ipcMain.handle('dialog:confirm', async (_event, { message, detail, confirmLabel, cancelLabel } = {}) => {
  if (!mainWindow) return false;
  const result = await dialog.showMessageBox(mainWindow, {
    type: 'question',
    buttons: [String(cancelLabel || 'Cancel'), String(confirmLabel || 'OK')],
    defaultId: 1,
    cancelId: 0,
    message: String(message || 'Are you sure?'),
    detail: detail ? String(detail) : undefined,
    noLink: true,
  });
  return result.response === 1;
});

ipcMain.handle('app:openExternal', (_event, url) => {
  if (typeof url !== 'string' || !/^https?:\/\//i.test(url)) return false;
  shell.openExternal(url);
  return true;
});

ipcMain.handle('app:clipboardWrite', (_event, text) => {
  clipboard.writeText(String(text == null ? '' : text));
  return true;
});

ipcMain.handle('app:clipboardRead', () => clipboard.readText());

ipcMain.handle('app:setTitle', (_event, title) => {
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.setTitle(String(title || 'Meccha'));
  return true;
});

ipcMain.handle('app:showItem', (_event, target) => {
  if (typeof target === 'string' && fs.existsSync(target)) shell.showItemInFolder(target);
  return true;
});

// ── Saved desktop state (workspaces, chats, settings) ──────────────────────

function stateFile() {
  return path.join(app.getPath('userData'), 'desktop-state.json');
}

ipcMain.handle('store:load', () => {
  if (playtestDir) return null;
  try {
    return JSON.parse(fs.readFileSync(stateFile(), 'utf8'));
  } catch {
    return null;
  }
});

ipcMain.handle('store:save', (_event, state) => {
  if (playtestDir) return true;
  try {
    const file = stateFile();
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const temp = `${file}.tmp`;
    fs.writeFileSync(temp, JSON.stringify(state));
    fs.renameSync(temp, file);
    return true;
  } catch {
    return false;
  }
});

// ── Sessions and trust: the CLI is the source of truth ─────────────────────

ipcMain.handle('sessions:list', async (_event, { cwd } = {}) => {
  await cliReady.catch(() => {});
  const res = await runCli(['sessions', 'list', '--json', '--cwd', existingDir(cwd)], 15000);
  if (!res.ok) return { ok: false, sessions: [], error: res.error };
  try {
    const data = JSON.parse(res.stdout);
    return { ok: true, sessions: Array.isArray(data) ? data : [] };
  } catch {
    return { ok: false, sessions: [], error: 'Could not read the session list.' };
  }
});

ipcMain.handle('sessions:show', async (_event, { id, cwd } = {}) => {
  await cliReady.catch(() => {});
  if (!id || typeof id !== 'string') return { ok: false, error: 'No session id.' };
  const res = await runCli(['sessions', 'show', String(id), '--json', '--cwd', existingDir(cwd)], 20000);
  if (!res.ok) return { ok: false, error: res.error };
  try {
    return { ok: true, session: JSON.parse(res.stdout) };
  } catch {
    return { ok: false, error: 'Could not read the session.' };
  }
});

ipcMain.handle('folder:trust', async (_event, { cwd } = {}) => {
  await cliReady.catch(() => {});
  const dir = existingDir(cwd);
  const res = await runCli(['trust', '--cwd', dir], 15000);
  return { ok: res.ok, output: (res.stdout || res.stderr || '').trim(), error: res.ok ? null : res.error };
});

// ── Terminal view: the real CLI in a real PTY ──────────────────────────────

const terminals = new Map(); // id -> { proc, wc }
const voices = new Map(); // voice request id -> { proc, wc }
const voiceDownloads = new Set(); // running `meccha voice --download` processes

function stopAllChildren() {
  for (const t of terminals.values()) {
    try { t.proc.kill(); } catch {}
  }
  for (const c of chats.values()) {
    try { c.proc.kill(); } catch {}
  }
  for (const v of voices.values()) {
    try { v.proc.kill(); } catch {}
  }
  for (const proc of voiceDownloads) {
    try { proc.kill(); } catch {}
  }
}

ipcMain.handle('term:create', async (event, opts) => {
  await cliReady.catch(() => {});
  const { cwd, cols, rows, permissionMode } = opts || {};
  if (!pty) return { error: ptyError || 'node-pty is not available' };
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  const args = MODES.has(permissionMode) ? ['--permission-mode', permissionMode] : [];
  try {
    const proc = pty.spawn(binary, args, {
      name: 'xterm-256color',
      cols: Math.max(20, Number(cols) || 100),
      rows: Math.max(5, Number(rows) || 30),
      cwd: existingDir(cwd),
      env: { ...childEnv(), TERM: 'xterm-256color', COLORTERM: 'truecolor' },
    });
    const id = `t${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
    const wc = event.sender;
    terminals.set(id, { proc, wc });
    proc.onData((data) => {
      if (!wc.isDestroyed()) wc.send('term:data', { id, data });
    });
    proc.onExit(({ exitCode, signal }) => {
      terminals.delete(id);
      if (!wc.isDestroyed()) wc.send('term:exit', { id, exitCode, signal });
    });
    return { id, binary, mode: MODES.has(permissionMode) ? permissionMode : null, args };
  } catch (err) {
    return { error: String((err && err.message) || err), binary };
  }
});

ipcMain.handle('term:write', (_event, { id, data }) => {
  const t = terminals.get(id);
  if (t) {
    try { t.proc.write(String(data)); } catch {}
  }
  return true;
});

ipcMain.handle('term:resize', (_event, { id, cols, rows }) => {
  const t = terminals.get(id);
  if (t) {
    try { t.proc.resize(Math.max(20, Number(cols) || 20), Math.max(5, Number(rows) || 5)); } catch {}
  }
  return true;
});

ipcMain.handle('term:kill', (_event, { id }) => {
  const t = terminals.get(id);
  if (t) {
    try { t.proc.kill(); } catch {}
  }
  return true;
});

// ── Chat view: the same engine through -p --output-format stream-json ──────

const chats = new Map(); // request id -> { proc, wc }

ipcMain.handle('chat:send', async (event, opts) => {
  await cliReady.catch(() => {});
  const { id, cwd, sessionId, prompt, permissionMode, model } = opts || {};
  if (!id || typeof prompt !== 'string' || !prompt.trim()) return { error: 'empty prompt' };
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  const args = ['-p', '--output-format', 'stream-json', '--include-partial-messages', '--no-color'];
  if (MODES.has(permissionMode)) args.push('--permission-mode', String(permissionMode));
  if (model) args.push('--model', String(model));
  if (cwd) args.push('--cwd', existingDir(cwd));
  if (sessionId) args.push('-r', String(sessionId));
  args.push(prompt);
  let proc;
  try {
    proc = spawn(binary, args, {
      cwd: existingDir(cwd),
      env: childEnv(),
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
  } catch (err) {
    return { error: String((err && err.message) || err) };
  }
  const wc = event.sender;
  chats.set(id, { proc, wc });
  const send = (channel, payload) => {
    if (!wc.isDestroyed()) wc.send(channel, { id, ...payload });
  };
  // Deltas are batched into one IPC message per frame: at 100+ tokens a
  // second the renderer gets all of them without an IPC call per token.
  // Anything that is not a stream delta goes out at once.
  const pending = [];
  let flushTimer = null;
  const flush = () => {
    if (flushTimer) {
      clearTimeout(flushTimer);
      flushTimer = null;
    }
    if (!pending.length) return;
    const events = pending.splice(0);
    if (!wc.isDestroyed()) wc.send('chat:event', { id, events });
  };
  const pushEvent = (event) => {
    pending.push(event);
    if (event.type !== 'stream_event') {
      flush();
      return;
    }
    if (!flushTimer) flushTimer = setTimeout(flush, 16);
  };
  readline.createInterface({ input: proc.stdout }).on('line', (line) => {
    if (!line.trim()) return;
    try {
      pushEvent(JSON.parse(line));
    } catch {
      flush();
      send('chat:stderr', { line });
    }
  });
  readline.createInterface({ input: proc.stderr }).on('line', (line) => {
    if (line.trim()) send('chat:stderr', { line });
  });
  proc.on('error', (err) => {
    flush();
    send('chat:stderr', { line: String((err && err.message) || err) });
  });
  proc.on('close', (code, signal) => {
    flush();
    chats.delete(id);
    send('chat:done', { code, signal });
  });
  return { ok: true, binary };
});

ipcMain.handle('chat:abort', (_event, { id }) => {
  const c = chats.get(id);
  if (c) {
    try { c.proc.kill(); } catch {}
  }
  return true;
});

// ── Voice: the CLI's microphone and model, for Chat and scripts ────────────

function lastJsonLine(text) {
  const lines = String(text || '')
    .trim()
    .split(/\r?\n/)
    .filter(Boolean);
  const line = lines[lines.length - 1] || '';
  if (!line) return null;
  try {
    return JSON.parse(line);
  } catch {
    return null;
  }
}

ipcMain.handle('voice:status', async () => {
  await cliReady.catch(() => {});
  const res = await runCli(['voice', '--status', '--json'], 15000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && typeof parsed === 'object') return parsed;
  return {
    ready: false,
    state: 'unavailable',
    on: false,
    error: { message: res.error || (res.stderr || '').trim() || 'Voice is not available.', fix: '' },
  };
});

ipcMain.handle('voice:download', async (event) => {
  await cliReady.catch(() => {});
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  return new Promise((resolve) => {
    let proc;
    try {
      proc = spawn(binary, ['voice', '--download', '--json', '--enable'], {
        env: childEnv(),
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      });
    } catch (err) {
      resolve({ ok: false, error: String((err && err.message) || err) });
      return;
    }
    const wc = event.sender;
    voiceDownloads.add(proc);
    let settled = false;
    let failure = null;
    let errOut = '';
    const finish = (result) => {
      if (settled) return;
      settled = true;
      voiceDownloads.delete(proc);
      resolve(result);
    };
    readline.createInterface({ input: proc.stdout }).on('line', (line) => {
      if (!line.trim()) return;
      let ev;
      try {
        ev = JSON.parse(line);
      } catch {
        return;
      }
      if (ev.type === 'error') failure = [ev.message, ev.fix].filter(Boolean).join(' · ') || 'The download failed.';
      if (!wc.isDestroyed()) wc.send('voice:progress', ev);
    });
    readline.createInterface({ input: proc.stderr }).on('line', (line) => {
      errOut += `${line}\n`;
    });
    proc.on('error', (err) => finish({ ok: false, error: String((err && err.message) || err) }));
    proc.on('close', (code) => {
      if (code === 0 && !failure) finish({ ok: true });
      else finish({ ok: false, error: failure || errOut.trim() || `meccha voice exited with code ${code}` });
    });
  });
});

ipcMain.handle('voice:start', async (event, opts = {}) => {
  await cliReady.catch(() => {});
  const { id, silence, language, microphone } = opts || {};
  if (!id || typeof id !== 'string') return { error: 'No voice request id.' };
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  const args = ['voice', '--json', '--enable'];
  if (typeof silence === 'number' && Number.isFinite(silence)) args.push('--silence', String(silence));
  if (language) args.push('--language', String(language));
  if (microphone) args.push('--microphone', String(microphone));
  let proc;
  try {
    proc = spawn(binary, args, {
      env: childEnv(),
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
  } catch (err) {
    return { error: String((err && err.message) || err) };
  }
  const wc = event.sender;
  voices.set(id, { proc, wc });
  const send = (payload) => {
    if (!wc.isDestroyed()) wc.send('voice:event', { id, ...payload });
  };
  readline.createInterface({ input: proc.stdout }).on('line', (line) => {
    if (!line.trim()) return;
    try {
      const ev = JSON.parse(line);
      if (ev && ev.type) send({ event: ev });
    } catch {}
  });
  readline.createInterface({ input: proc.stderr }).on('line', (line) => {
    if (line.trim()) send({ event: { type: 'stderr', message: line } });
  });
  proc.stdin.on('error', () => {});
  proc.on('error', (err) => {
    send({ event: { type: 'error', message: String((err && err.message) || err), fix: '', text: '' } });
  });
  proc.on('close', (code, signal) => {
    voices.delete(id);
    if (!wc.isDestroyed()) wc.send('voice:done', { id, code, signal });
  });
  return { ok: true, id };
});

ipcMain.handle('voice:stop', (_event, { id } = {}) => {
  const v = voices.get(id);
  if (v) {
    try {
      v.proc.stdin.write('stop\n');
    } catch {}
  }
  return true;
});

ipcMain.handle('voice:cancel', (_event, { id } = {}) => {
  const v = voices.get(id);
  if (v) {
    try {
      v.proc.stdin.write('cancel\n');
    } catch {}
  }
  return true;
});

ipcMain.handle('voice:setMicrophone', async (_event, { id } = {}) => {
  await cliReady.catch(() => {});
  const value = id == null || id === '' ? 'default' : String(id);
  const res = await runCli(['voice', '--set-microphone', value, '--json'], 30000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && parsed.type === 'error') {
    return { ok: false, error: [parsed.message, parsed.fix].filter(Boolean).join(' · ') || 'The microphone could not be saved.' };
  }
  if (parsed && parsed.ok === true) return { ok: true };
  if (res.ok) return { ok: true };
  return { ok: false, error: res.error || 'The microphone could not be saved.' };
});

// ── Updates: check GitHub releases, download, install ──────────────────────

let releaseCache = null;
let pendingDownload = null;

ipcMain.handle('update:check', async () => {
  const opts = {
    current: version,
    platform: process.platform,
    arch: process.arch,
    preferAppImage: !!process.env.APPIMAGE,
  };
  try {
    const latest = await updater.fetchLatest();
    const parsed = updater.parseLatest(latest, opts);
    if (parsed.versionIsNewer && !parsed.asset) {
      parsed.error = `v${parsed.latest} is out but it has no build for this system yet.`;
    }
    releaseCache = { parsed };
    // The bundled CLI follows the same release; start syncing it now so the
    // Terminal view is current even before the app is restarted.
    if (app.isPackaged && parsed && parsed.versionIsNewer) {
      syncCli(latest).catch(() => {});
    }
    return parsed;
  } catch (err) {
    releaseCache = null;
    return { ...opts, updateAvailable: false, versionIsNewer: false, error: String((err && err.message) || err) };
  }
});

ipcMain.handle('update:download', async (event, { assetName } = {}) => {
  const parsed = releaseCache && releaseCache.parsed;
  if (!parsed || !parsed.asset) return { ok: false, error: 'Check for updates first.' };
  const asset = parsed.asset;
  if (assetName && assetName !== asset.name) return { ok: false, error: 'That file does not fit this system.' };
  const dir = path.join(app.getPath('userData'), 'updates');
  try {
    fs.mkdirSync(dir, { recursive: true });
    const dest = path.join(dir, asset.name);
    const wc = event.sender;
    let lastSent = 0;
    const size = await updater.download(
      asset.url,
      dest,
      (received, total) => {
        const now = Date.now();
        if (now - lastSent < 80) return;
        lastSent = now;
        const known = total || asset.size || 0;
        if (!wc.isDestroyed()) {
          wc.send('update:progress', {
            received,
            total: known,
            percent: known > 0 ? Math.min(100, Math.round((received * 100) / known)) : null,
          });
        }
      },
      { expectedBytes: asset.size || 0 }
    );
    pendingDownload = { path: dest, asset, version: parsed.latest };
    return { ok: true, path: dest, name: asset.name, version: parsed.latest, bytes: size.bytes };
  } catch (err) {
    return { ok: false, error: String((err && err.message) || err) };
  }
});

function findFile(dir, name, depth = 0) {
  if (depth > 4) return null;
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return null;
  }
  for (const entry of entries) {
    if (entry.isFile() && entry.name === name) return path.join(dir, entry.name);
  }
  for (const entry of entries) {
    if (entry.isDirectory()) {
      const hit = findFile(path.join(dir, entry.name), name, depth + 1);
      if (hit) return hit;
    }
  }
  return null;
}

/**
 * Start the NSIS installer on Windows from a small .cmd file, one second after
 * this app starts quitting. The script is a file because Node escapes quotes
 * inside a cmd.exe argument with backslashes, which cmd does not understand:
 * an inline `start "" ...` script failed silently. Running the file lets the
 * installer finish and start the new version. `shell.openPath` is the fallback
 * if cmd.exe cannot start.
 */
function launchWindowsInstaller(file) {
  return new Promise((resolve) => {
    const comspec = process.env.ComSpec || 'cmd.exe';
    let scriptFile;
    try {
      scriptFile = path.join(path.dirname(file), 'install-update.cmd');
      fs.writeFileSync(scriptFile, updater.windowsInstallerScript(file), 'utf8');
    } catch (err) {
      resolve({ started: false, error: String((err && err.message) || err) });
      return;
    }
    let child;
    let settled = false;
    const finish = (result) => {
      if (settled) return;
      settled = true;
      resolve(result);
    };
    try {
      child = spawn(comspec, ['/d', '/c', scriptFile], {
        detached: true,
        stdio: 'ignore',
        windowsHide: true,
      });
    } catch (err) {
      Promise.resolve(shell.openPath(file))
        .then((why) => finish(why ? { started: false, error: why } : { started: true, via: 'shell' }))
        .catch((e) => finish({ started: false, error: String((e && e.message) || e) }));
      return;
    }
    child.once('spawn', () => {
      try {
        child.unref();
      } catch {}
      finish({ started: true, via: 'cmd' });
    });
    child.once('error', () => {
      Promise.resolve(shell.openPath(file))
        .then((why) => finish(why ? { started: false, error: why } : { started: true, via: 'shell' }))
        .catch((e) => finish({ started: false, error: String((e && e.message) || e) }));
    });
  });
}

async function installDownload({ path: file, asset, version: nextVersion }) {
  const name = String(asset.name || '');
  const lower = name.toLowerCase();
  if (process.platform === 'win32') {
    if (!lower.endsWith('.exe')) return { ok: false, error: `Downloaded ${name} to ${file}. Open it to update.` };
    if (!updater.isWindowsInstaller(file)) {
      return {
        ok: false,
        error: `The downloaded file is not a Windows installer. Delete ${file} and try again, or download the release from GitHub.`,
      };
    }
    stopAllChildren();
    const launched = await launchWindowsInstaller(file);
    if (!launched.started) {
      return { ok: false, error: launched.error || `Could not start ${name}. Open ${file} to update.` };
    }
    setTimeout(() => app.quit(), 500);
    return { ok: true, quitting: true };
  }
  stopAllChildren();
  if (process.platform === 'darwin') {
    if (!lower.endsWith('.zip')) return { ok: false, error: `Downloaded ${name} to ${file}. Open it to update.` };
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-app-'));
    run('/usr/bin/ditto', ['-x', '-k', file, work]);
    const apps = fs.readdirSync(work).filter((n) => n.endsWith('.app')).map((n) => path.join(work, n));
    if (!apps.length) return { ok: false, error: 'The update file did not contain an app.' };
    const currentApp = path.resolve(app.getPath('exe'), '../../..');
    if (!currentApp.endsWith('.app')) return { ok: false, error: `The new app is at ${apps[0]}.` };
    try {
      fs.accessSync(path.dirname(currentApp), fs.constants.W_OK);
    } catch {
      return { ok: false, error: `The new app is at ${apps[0]}. Move it to /Applications to replace the old one.` };
    }
    const backup = `${currentApp}.old`;
    fs.rmSync(backup, { recursive: true, force: true });
    fs.renameSync(currentApp, backup);
    try {
      run('/usr/bin/ditto', [apps[0], currentApp]);
    } catch (err) {
      try {
        fs.rmSync(currentApp, { recursive: true, force: true });
        fs.renameSync(backup, currentApp);
      } catch {}
      throw err;
    }
    fs.rmSync(backup, { recursive: true, force: true });
    const child = spawn('/usr/bin/open', ['-n', currentApp], { detached: true, stdio: 'ignore' });
    child.unref();
    setTimeout(() => app.quit(), 800);
    return { ok: true, quitting: true };
  }
  // Linux
  if (asset.kind === 'appimage' && process.env.APPIMAGE) {
    const target = process.env.APPIMAGE;
    const staged = path.join(path.dirname(target), `.${path.basename(target)}.new`);
    try {
      fs.copyFileSync(file, staged);
      fs.chmodSync(staged, 0o755);
      fs.renameSync(staged, target);
    } catch (err) {
      try { fs.rmSync(staged, { force: true }); } catch {}
      return { ok: false, error: `Could not replace ${target}: ${err.message}. The new version is at ${file}.` };
    }
    const child = spawn(target, [], { detached: true, stdio: 'ignore' });
    child.unref();
    setTimeout(() => app.quit(), 800);
    return { ok: true, quitting: true };
  }
  if (asset.kind === 'targz') {
    const target = path.join(app.getPath('userData'), 'versions', nextVersion);
    fs.rmSync(target, { recursive: true, force: true });
    fs.mkdirSync(target, { recursive: true });
    run('tar', ['-xzf', file, '-C', target]);
    const exec = findFile(target, 'meccha-desktop');
    if (!exec) return { ok: false, error: `The update archive was unpacked to ${target}, but no app was found in it.` };
    fs.chmodSync(exec, 0o755);
    makeExecutable(path.join(path.dirname(exec), 'resources', 'bin', 'meccha'));
    const child = spawn(exec, [], { detached: true, stdio: 'ignore' });
    child.unref();
    setTimeout(() => app.quit(), 800);
    return { ok: true, quitting: true };
  }
  return { ok: false, error: `Downloaded ${name} to ${file}. Open it to update.` };
}

ipcMain.handle('update:install', async () => {
  if (!pendingDownload || !fs.existsSync(pendingDownload.path)) return { ok: false, error: 'Nothing is downloaded yet.' };
  if (!app.isPackaged) {
    return {
      ok: false,
      error: `The update is downloaded to ${pendingDownload.path}. In-app install needs the installed app, not a source checkout.`,
    };
  }
  try {
    return await installDownload(pendingDownload);
  } catch (err) {
    return { ok: false, error: String((err && err.message) || err) };
  }
});

// ── Bundled CLI: keep the Terminal's meccha at the latest release ──────────

function extractArchive(file, dir) {
  fs.mkdirSync(dir, { recursive: true });
  try {
    run('tar', ['-xf', file, '-C', dir]);
    return true;
  } catch (err) {
    if (process.platform === 'win32' && file.toLowerCase().endsWith('.zip')) {
      const quote = (s) => `'${String(s).replace(/'/g, "''")}'`;
      run('powershell.exe', [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `Expand-Archive -LiteralPath ${quote(file)} -DestinationPath ${quote(dir)} -Force`,
      ]);
      return true;
    }
    throw err;
  }
}

async function syncBundledCli(release = null) {
  if (!app.isPackaged) return { ok: true, skipped: true, version: null };
  const target = bundledCliPath();
  if (!target || !fs.existsSync(target)) return { ok: false, error: 'The bundled meccha was not found.' };
  let current = await readCliVersion();
  try {
    const latestRelease = release || (await updater.fetchLatest());
    const latest = String((latestRelease && (latestRelease.tag_name || latestRelease.name)) || '').replace(/^v/i, '');
    if (!/^\d+\.\d+\.\d+/.test(latest)) return { ok: true, current: true, version: current };
    if (current && updater.compareVersions(current, latest) >= 0) return { ok: true, current: true, version: current };
    const asset = updater.pickCliAsset((latestRelease && latestRelease.assets) || [], {
      platform: process.platform,
      arch: process.arch,
    });
    if (!asset) return { ok: false, error: `Release v${latest} has no CLI build for this system.`, version: current };
    const dir = path.join(app.getPath('userData'), 'updates');
    fs.mkdirSync(dir, { recursive: true });
    const file = path.join(dir, asset.name);
    await updater.download(asset.url, file, null, { expectedBytes: asset.size || 0 });
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-cli-'));
    try {
      extractArchive(file, work);
      try { fs.rmSync(file, { force: true }); } catch {}
      const found = findFile(work, exeName());
      if (!found) return { ok: false, error: `The CLI archive ${asset.name} did not contain ${exeName()}.`, version: current };
      const staged = path.join(path.dirname(target), `.${exeName()}.new-${process.pid}`);
      fs.copyFileSync(found, staged);
      makeExecutable(staged);
      const probe = spawnSync(staged, ['--version'], { encoding: 'utf8', env: childEnv(), windowsHide: true });
      if (probe.error || probe.status !== 0) {
        try { fs.rmSync(staged, { force: true }); } catch {}
        return { ok: false, error: 'The downloaded CLI did not start.', version: current };
      }
      try {
        fs.renameSync(staged, target);
      } catch (err) {
        try {
          fs.copyFileSync(staged, target);
          fs.rmSync(staged, { force: true });
        } catch {
          try { fs.rmSync(staged, { force: true }); } catch {}
          return { ok: false, error: `Could not replace the bundled CLI: ${err.message}`, version: current };
        }
      }
      makeExecutable(target);
      current = parseCliVersion(probe.stdout) || latest;
      cliVersionNow = current;
      if (mainWindow && !mainWindow.isDestroyed()) {
        mainWindow.webContents.send('cli:updated', { cliVersion: current });
      }
      return { ok: true, updated: true, version: current };
    } finally {
      try { fs.rmSync(work, { recursive: true, force: true }); } catch {}
    }
  } catch (err) {
    return { ok: false, error: String((err && err.message) || err), version: current };
  }
}

async function readCliVersion() {
  const res = await runCli(['--version'], 8000);
  return res.ok ? parseCliVersion(res.stdout) : null;
}

function syncCli(release = null) {
  if (cliSyncing) return cliSyncing;
  cliSyncing = syncBundledCli(release).finally(() => {
    cliSyncing = null;
  });
  return cliSyncing;
}

// ── Playtest support: a fake release server, driven only by --playtest ─────

function startFakeUpdateServer() {
  const fakeVersion = '9.9.9';
  const names = [
    `Meccha-${fakeVersion}-linux-x64.tar.gz`,
    `Meccha-${fakeVersion}-linux-x86_64.AppImage`,
    `Meccha-${fakeVersion}-win-x64.exe`,
    `Meccha-${fakeVersion}-win-x64.zip`,
    `Meccha-${fakeVersion}-mac-x64.zip`,
    `Meccha-${fakeVersion}-mac-x64.dmg`,
    `Meccha-${fakeVersion}-mac-arm64.zip`,
  ];
  const payload = Buffer.alloc(256 * 1024, 7);
  let base = '';
  const server = http.createServer((req, res) => {
    if (req.url === '/releases/latest') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          tag_name: `v${fakeVersion}`,
          body: 'Playtest release',
          html_url: 'https://example.test/release',
          assets: names.map((name) => ({
            name,
            size: payload.length,
            url: `${base}/api/asset/${encodeURIComponent(name)}`,
            browser_download_url: `${base}/asset/${encodeURIComponent(name)}`,
          })),
        })
      );
      return;
    }
    if (req.url && req.url.startsWith('/api/asset/')) {
      // Like GitHub's API asset endpoint: JSON unless octet-stream is asked for.
      if (!String(req.headers.accept || '').includes('application/octet-stream')) {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ message: 'metadata only', url: `${base}${req.url}` }));
        return;
      }
      res.writeHead(302, { Location: `${base}/asset/${req.url.slice('/api/asset/'.length)}` });
      res.end();
      return;
    }
    if (req.url && req.url.startsWith('/asset/')) {
      res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Content-Length': String(payload.length) });
      res.end(payload);
      return;
    }
    res.writeHead(404);
    res.end('not found');
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      base = `http://127.0.0.1:${server.address().port}`;
      resolve({ server, url: `${base}/releases/latest` });
    });
  });
}

app.whenReady().then(async () => {
  if (playtestDir && !process.env.MECCHA_PLAYTEST_REAL_UPDATE) {
    const fake = await startFakeUpdateServer();
    fakeUpdateServer = fake.server;
    process.env.MECCHA_UPDATE_URL = fake.url;
  }
  buildMenu();
  createWindow();
  if (app.isPackaged) {
    cliReady = syncCli()
      .then((res) => {
        if (res && res.error) console.warn(`CLI sync failed: ${res.error}`);
        return res;
      })
      .catch(() => {});
  }
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on('window-all-closed', () => {
  app.quit();
});

// ── Playtest: drive the real window, take screenshots, write a report ──────

async function runPlaytest(win, dir) {
  fs.mkdirSync(dir, { recursive: true });
  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const js = (code) => win.webContents.executeJavaScript(code, true);
  const shot = async (name) => {
    const image = await win.webContents.capturePage();
    fs.writeFileSync(path.join(dir, name), image.toPNG());
  };
  const checks = [];
  const check = (name, ok, detail) => {
    checks.push({ name, ok: !!ok, detail: String(detail == null ? '' : detail) });
  };
  const waitFor = async (expr, timeoutMs, interval = 500) => {
    const end = Date.now() + timeoutMs;
    while (Date.now() < end) {
      try {
        if (await js(expr)) return true;
      } catch {}
      await wait(interval);
    }
    return false;
  };
  let trustTemp = null;
  try {
    const info = await js(`window.meccha.info()`);
    check('meccha binary found', info.binaryFound, info.binary);
    check('pty available', info.pty, info.ptyError || '');
    check('cli version reported', !!info.cliVersion, info.cliVersion || '');
    await wait(1200);
    await js(`window.__mecchaTest.ensureWorkspace(${JSON.stringify(process.cwd())})`);
    await wait(300);

    // Permissions: Bypass must be selectable, persisted, and applied.
    const modes = await js(`window.__mecchaTest.permissionOptions()`);
    check('bypass permission is offered', Array.isArray(modes) && modes.includes('bypassPermissions'), JSON.stringify(modes));
    await js(`window.__mecchaTest.setPermissionMode('bypassPermissions')`);
    await wait(300);
    const modeNow = await js(`window.__mecchaTest.permissionMode()`);
    check('bypass permission can be selected', modeNow === 'bypassPermissions', String(modeNow));

    // Clipboard: Ctrl+V pastes into the chat box, Ctrl+C copies the field
    // selection and selected page text.
    await js(`window.meccha.clipboardWrite('CLIPBOARD-PLAYTEST-TEXT')`);
    const pasted = await js(`(async () => {
      const input = document.getElementById('input');
      input.value = '';
      input.focus();
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'v', ctrlKey: true, bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 300));
      return input.value;
    })()`);
    check('paste into chat input works', String(pasted).includes('CLIPBOARD-PLAYTEST-TEXT'), String(pasted));
    const copiedField = await js(`(async () => {
      const input = document.getElementById('input');
      input.value = 'COPY-FIELD-TEXT';
      input.focus();
      input.setSelectionRange(0, input.value.length);
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'c', ctrlKey: true, bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 300));
      return window.meccha.clipboardRead();
    })()`);
    check('copy from chat input works', copiedField === 'COPY-FIELD-TEXT', String(copiedField));
    const copiedPage = await js(`(async () => {
      const input = document.getElementById('input');
      input.value = '';
      input.blur();
      const p = document.querySelector('#chat-empty p') || document.body;
      const range = document.createRange();
      range.selectNodeContents(p);
      const sel = window.getSelection();
      sel.removeAllRanges();
      sel.addRange(range);
      document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'c', ctrlKey: true, bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 300));
      const clip = await window.meccha.clipboardRead();
      sel.removeAllRanges();
      return clip;
    })()`);
    check('copy selected chat text works', String(copiedPage).includes('Meccha works on your computer'), String(copiedPage).slice(0, 80));
    await js(`window.meccha.clipboardWrite('')`);
    await shot('01-chat-empty-bypass.png');

    // Terminal view: the real CLI in bypass mode, driven with real keys.
    await js(`window.__mecchaTest.switchView('terminal')`);
    const started = await waitFor(`window.__mecchaTest.terminalText().length > 20`, 20000);
    await wait(1500);
    let termNow = await js(`window.__mecchaTest.terminalText()`);
    if (termNow.includes('Trust this folder')) {
      await js(`window.__mecchaTest.typeTerminal('t')`);
      await wait(700);
      termNow = await js(`window.__mecchaTest.terminalText()`);
      if (termNow.includes('Trust this folder')) await js(`window.__mecchaTest.typeTerminal('\\r')`);
      await wait(1800);
    }
    const termStart = await js(`window.__mecchaTest.terminalText()`);
    check('terminal starts in bypass mode', started && termStart.includes('bypass permissions'), termStart.slice(0, 200));
    await shot('02-terminal-bypass.png');
    await js(`window.__mecchaTest.typeTerminal('!echo DESKTOP-PLAYTEST-OK\\r')`);
    const termRan = await waitFor(`window.__mecchaTest.terminalText().includes('DESKTOP-PLAYTEST-OK')`, 20000);
    const termTail = await js(`window.__mecchaTest.terminalText().slice(-1200)`);
    await shot('03-terminal-command.png');
    check('terminal runs a shell line', termRan, termTail.slice(-200));

    // Chat view: two turns in one session, then a real tool call in bypass mode.
    await js(`window.__mecchaTest.switchView('chat')`);
    await wait(300);
    const first = await js(`window.__mecchaTest.sendChat('Reply with exactly: DESKTOP-CHAT-OK. No other words.')`);
    check('chat started', first && first.ok, JSON.stringify(first));
    const gotFirst = await waitFor(`window.__mecchaTest.replyText().includes('DESKTOP-CHAT-OK')`, 120000, 600);
    const replyFirst = await js(`window.__mecchaTest.replyText()`);
    await wait(600);
    await shot('04-chat-reply.png');
    check('chat replies with the real model', gotFirst && replyFirst.includes('DESKTOP-CHAT-OK'), replyFirst.slice(-300));
    const idleFirst = await waitFor(`window.__mecchaTest.idle()`, 5000);
    check('chat turn finishes cleanly', idleFirst);

    const second = await js(`window.__mecchaTest.sendChat('Reply with exactly: DESKTOP-SECOND-OK. No other words.')`);
    check('chat second turn started', second && second.ok, JSON.stringify(second));
    const gotSecond = await waitFor(`window.__mecchaTest.replyText().includes('DESKTOP-SECOND-OK')`, 120000, 600);
    await waitFor(`window.__mecchaTest.idle()`, 5000);
    const replyAll = await js(`window.__mecchaTest.replyText()`);
    const session = await js(`window.__mecchaTest.currentSessionId()`);
    check('chat resumes the same session', replyAll.includes('DESKTOP-CHAT-OK') && replyAll.includes('DESKTOP-SECOND-OK') && !!session, `${replyAll.slice(-160)} session=${session}`);

    const third = await js(
      `window.__mecchaTest.sendChat('Use the Bash tool to run exactly: echo BYPASS-DESKTOP-OK . Then reply with only that output.')`
    );
    check('bypass chat turn started', third && third.ok, JSON.stringify(third));
    const gotThird = await waitFor(
      `window.__mecchaTest.replyText().includes('BYPASS-DESKTOP-OK') && window.__mecchaTest.toolResultText().includes('BYPASS-DESKTOP-OK')`,
      120000,
      600
    );
    await waitFor(`window.__mecchaTest.idle()`, 5000);
    const replyThird = await js(`window.__mecchaTest.replyText()`);
    const toolsThird = await js(`window.__mecchaTest.toolResultText()`);
    await wait(600);
    await shot('05-chat-bypass-tool.png');
    check('bypass runs a real tool call without asking', gotThird, `reply=${replyThird.slice(-160)} tools=${toolsThird.slice(-160)}`);
    const chatCount = await js(`window.__mecchaTest.chatCount()`);
    check('one chat, three turns', chatCount === 1, String(chatCount));

    // CLI sessions appear in the sidebar and load their history into Chat.
    await js(`window.__mecchaTest.refreshSessions()`);
    const sessionsOk = await waitFor(`window.__mecchaTest.cliSessions().length > 0`, 10000, 400);
    const sessCount = await js(`window.__mecchaTest.cliSessions().length`);
    check('CLI sessions are listed', sessionsOk && sessCount > 0, String(sessCount));
    await js(`window.__mecchaTest.openCliSession(${JSON.stringify(session)})`);
    const loaded = await waitFor(`window.__mecchaTest.messageCount() > 0`, 20000, 400);
    await wait(500);
    await shot('06-session-history.png');
    check('CLI session history loads into chat', loaded, `${await js(`window.__mecchaTest.messageCount()`)} messages`);

    // An untrusted folder shows a Trust action that really trusts it.
    trustTemp = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-desktop-trust-'));
    // A folder with its own skill is "restricted" until the user trusts it.
    fs.mkdirSync(path.join(trustTemp, '.meccha', 'skills', 'demo'), { recursive: true });
    fs.writeFileSync(
      path.join(trustTemp, '.meccha', 'skills', 'demo', 'SKILL.md'),
      '---\nname: demo\ndescription: playtest skill\n---\nSay hello.\n'
    );
    await js(`window.__mecchaTest.ensureWorkspace(${JSON.stringify(trustTemp)})`);
    await js(`window.__mecchaTest.newChat()`);
    await js(`window.__mecchaTest.setPermissionMode('acceptEdits')`);
    const trustTurn = await js(`window.__mecchaTest.sendChat('Reply with exactly: TRUST-OK. No other words.')`);
    const gotTrust = await waitFor(`window.__mecchaTest.replyText().includes('TRUST-OK')`, 120000, 600);
    await waitFor(`window.__mecchaTest.idle()`, 5000);
    await wait(500);
    const bannerShown = await js(`window.__mecchaTest.untrusted()`);
    await shot('07-trust-banner.png');
    check('untrusted folder shows the trust action', trustTurn && trustTurn.ok && gotTrust && bannerShown, `reply=${gotTrust} banner=${bannerShown}`);
    await js(`window.__mecchaTest.trustFolder()`);
    const trusted = await waitFor(`!window.__mecchaTest.untrusted()`, 15000, 400);
    check('trust button trusts the folder', trusted);

    // Update flow against the playtest release server.
    await js(`window.__mecchaTest.ensureWorkspace(${JSON.stringify(process.cwd())})`);
    await js(`window.__mecchaTest.setPermissionMode('bypassPermissions')`);
    await js(`window.__mecchaTest.refreshUpdate()`);
    const updFound = await waitFor(`window.__mecchaTest.updateState().status === 'available'`, 15000, 300);
    const upd = await js(`window.__mecchaTest.updateState()`);
    check('update check finds the newer release', updFound && upd.latest === '9.9.9', JSON.stringify(upd));
    await js(`window.__mecchaTest.clickUpdate()`);
    const ready = await waitFor(`['ready', 'error'].includes(window.__mecchaTest.updateState().status)`, 30000, 300);
    const readyState = await js(`window.__mecchaTest.updateState()`);
    await wait(400);
    await shot('08-update-ready.png');
    check(
      'update downloads and is ready to install',
      ready && readyState.status === 'ready' && !!readyState.path && fs.existsSync(readyState.path),
      `${readyState.status} ${readyState.assetName || ''} ${readyState.path || ''} ${readyState.message || ''}`
    );
    check(
      'update file has the release bytes',
      !!readyState.path && fs.existsSync(readyState.path) && fs.statSync(readyState.path).size === 256 * 1024,
      readyState.path ? `${fs.statSync(readyState.path).size} bytes` : ''
    );

    // Voice status answers from the bundled CLI without opening a microphone.
    const voiceStatus = await js(`window.meccha.voiceStatus()`);
    check(
      'voice status answers',
      !!voiceStatus && (voiceStatus.ready === true || ['ready', 'needs_model', 'unavailable'].includes(voiceStatus.state)),
      JSON.stringify(voiceStatus)
    );

    // Every view switch still works after real traffic.
    await js(`window.__mecchaTest.switchView('terminal')`);
    await wait(400);
    const back = await waitFor(`window.__mecchaTest.terminalText().length > 20`, 5000);
    check('terminal survives a round trip', back);
    await shot('09-terminal-after-chat.png');
  } catch (err) {
    check('playtest ran', false, String((err && err.stack) || err));
  }
  try {
    if (trustTemp) runCli(['trust', '--revoke', '--cwd', trustTemp], 8000);
  } catch {}
  try {
    if (trustTemp) fs.rmSync(trustTemp, { recursive: true, force: true });
  } catch {}
  fs.writeFileSync(path.join(dir, 'report.json'), JSON.stringify({ checks, at: new Date().toISOString(), platform: process.platform }, null, 2));
  if (fakeUpdateServer) {
    try { fakeUpdateServer.close(); } catch {}
  }
  app.exit(checks.some((c) => !c.ok) ? 1 : 0);
}
