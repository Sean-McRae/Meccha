'use strict';

// Electron main process for the Meccha desktop client.
//
// Nothing of the CLI is reimplemented here: the Terminal view runs the real
// `meccha` binary inside a real PTY (node-pty), so every interactive feature
// works unchanged, and the Chat view runs the same binary with
// `-p --output-format stream-json` against the same sessions, config and
// permissions. The app is a window around the CLI, not a second product.

const { app, BrowserWindow, ipcMain, dialog, Menu, shell, clipboard } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawn } = require('node:child_process');
const readline = require('node:readline');

const { version } = require('./package.json');

let pty = null;
let ptyError = null;
try {
  pty = require('node-pty');
} catch (err) {
  ptyError = String((err && err.message) || err);
}

const exeName = () => (process.platform === 'win32' ? 'meccha.exe' : 'meccha');

function resolveMeccha() {
  if (process.env.MECCHA_BIN && fs.existsSync(process.env.MECCHA_BIN)) return process.env.MECCHA_BIN;
  if (app.isPackaged) {
    const bundled = path.join(process.resourcesPath, 'bin', exeName());
    if (fs.existsSync(bundled)) return bundled;
  }
  const dev = path.join(__dirname, 'vendor', exeName());
  if (fs.existsSync(dev)) return dev;
  // Development: the `meccha` on PATH (for example ~/.cargo/bin/meccha).
  return exeName();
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

// ── Windows ────────────────────────────────────────────────────────────────

let mainWindow = null;
const playtestDir = (() => {
  const arg = process.argv.find((a) => a.startsWith('--playtest='));
  if (arg) return arg.slice('--playtest='.length);
  if (process.env.MECCHA_DESKTOP_PLAYTEST) return process.env.MECCHA_DESKTOP_PLAYTEST;
  return null;
})();

function createWindow() {
  const { found, path: binary } = binaryFound();
  if (found) makeExecutable(binary);
  mainWindow = new BrowserWindow({
    width: 1320,
    height: 860,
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
  });
  Menu.setApplicationMenu(null);
  mainWindow.once('ready-to-show', () => mainWindow.show());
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
  mainWindow.webContents.once('did-finish-load', () => {
    if (playtestDir) runPlaytest(mainWindow, path.resolve(playtestDir)).catch((err) => {
      try {
        fs.mkdirSync(path.resolve(playtestDir), { recursive: true });
        fs.writeFileSync(path.join(path.resolve(playtestDir), 'report.json'), JSON.stringify({ checks: [{ name: 'playtest ran', ok: false, detail: String((err && err.stack) || err) }] }, null, 2));
      } catch {}
      app.exit(1);
    });
  });
  mainWindow.on('closed', () => {
    for (const t of terminals.values()) {
      try { t.proc.kill(); } catch {}
    }
    for (const c of chats.values()) {
      try { c.proc.kill(); } catch {}
    }
    mainWindow = null;
  });
}

// ── App info, folders, clipboard ───────────────────────────────────────────

ipcMain.handle('app:info', () => {
  const { found, path: binary } = binaryFound();
  return {
    appVersion: version,
    platform: process.platform,
    arch: process.arch,
    binary,
    binaryFound: found,
    home: os.homedir(),
    cwd: process.cwd(),
    pty: !!pty,
    ptyError,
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

// ── Terminal view: the real CLI in a real PTY ──────────────────────────────

const terminals = new Map(); // id -> { proc, wc }

ipcMain.handle('term:create', (event, opts) => {
  const { cwd, cols, rows } = opts || {};
  if (!pty) return { error: ptyError || 'node-pty is not available' };
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  try {
    const proc = pty.spawn(binary, [], {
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
    return { id, binary };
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

ipcMain.handle('chat:send', (event, opts) => {
  const { id, cwd, sessionId, prompt, permissionMode, model } = opts || {};
  if (!id || typeof prompt !== 'string' || !prompt.trim()) return { error: 'empty prompt' };
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  const args = ['-p', '--output-format', 'stream-json', '--include-partial-messages', '--no-color'];
  if (permissionMode) args.push('--permission-mode', String(permissionMode));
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
  readline.createInterface({ input: proc.stdout }).on('line', (line) => {
    if (!line.trim()) return;
    try {
      send('chat:event', { event: JSON.parse(line) });
    } catch {
      send('chat:stderr', { line });
    }
  });
  readline.createInterface({ input: proc.stderr }).on('line', (line) => {
    if (line.trim()) send('chat:stderr', { line });
  });
  proc.on('error', (err) => send('chat:stderr', { line: String((err && err.message) || err) }));
  proc.on('close', (code, signal) => {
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

app.whenReady().then(() => {
  createWindow();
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
  try {
    const info = await js(`window.meccha.info()`);
    check('meccha binary found', info.binaryFound, info.binary);
    check('pty available', info.pty, info.ptyError || '');
    await wait(1200);
    await shot('01-chat-empty.png');

    await js(`window.__mecchaTest.ensureWorkspace(${JSON.stringify(process.cwd())})`);
    await wait(300);

    // Terminal view: the real CLI, driven with real keys.
    await js(`window.__mecchaTest.switchView('terminal')`);
    const started = await waitFor(`window.__mecchaTest.terminalText().length > 20`, 20000);
    await wait(1500);
    // A fresh folder shows the CLI's trust screen; take the Trust option.
    let termNow = await js(`window.__mecchaTest.terminalText()`);
    if (termNow.includes('Trust this folder')) {
      await js(`window.__mecchaTest.typeTerminal('t')`);
      await wait(700);
      termNow = await js(`window.__mecchaTest.terminalText()`);
      if (termNow.includes('Trust this folder')) await js(`window.__mecchaTest.typeTerminal('\\r')`);
      await wait(1500);
      termNow = await js(`window.__mecchaTest.terminalText()`);
      if (termNow.includes('Trust this folder')) await js(`window.__mecchaTest.typeTerminal('\\r')`);
      await wait(1800);
    }
    await shot('02-terminal-welcome.png');
    await js(`window.__mecchaTest.typeTerminal('!echo DESKTOP-PLAYTEST-OK\\r')`);
    const termRan = await waitFor(`window.__mecchaTest.terminalText().includes('DESKTOP-PLAYTEST-OK')`, 20000);
    const termTail = await js(`window.__mecchaTest.terminalText().slice(-1200)`);
    await shot('03-terminal-command.png');
    check('terminal starts the real CLI', started, termTail.slice(0, 160));
    check('terminal runs a shell line', termRan, termTail.slice(-200));

    // Chat view: a real turn, then a second turn that must resume the session.
    await js(`window.__mecchaTest.switchView('chat')`);
    await wait(300);
    await js(`window.__mecchaTest.setPermissionMode('dontAsk')`);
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
    const replyAll = await js(`window.__mecchaTest.replyText()`);
    await wait(600);
    await shot('05-chat-second-turn.png');
    const session = await js(`window.__mecchaTest.currentSessionId()`);
    check('chat resumes the same session', replyAll.includes('DESKTOP-CHAT-OK') && replyAll.includes('DESKTOP-SECOND-OK') && !!session, `${replyAll.slice(-300)} session=${session}`);
    const chatCount = await js(`window.__mecchaTest.chatCount()`);
    check('one chat, two turns', chatCount === 1, String(chatCount));

    // Every view switch still works after real traffic.
    await js(`window.__mecchaTest.switchView('terminal')`);
    await wait(400);
    const back = await waitFor(`window.__mecchaTest.terminalText().length > 20`, 5000);
    check('terminal survives a round trip', back);
    await shot('06-terminal-after-chat.png');
  } catch (err) {
    check('playtest ran', false, String((err && err.stack) || err));
  }
  fs.writeFileSync(path.join(dir, 'report.json'), JSON.stringify({ checks, at: new Date().toISOString(), platform: process.platform }, null, 2));
  app.exit(checks.some((c) => !c.ok) ? 1 : 0);
}
