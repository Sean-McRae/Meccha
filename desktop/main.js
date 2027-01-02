'use strict';

// Electron main process for the Meccha desktop client.
//
// Nothing of the CLI is reimplemented here: every open chat is one live
// session of the real `meccha` binary (`meccha live`, docs/LIVE.md), with
// the same sessions, config and permissions. The app is a window around the
// CLI, not a second product.
// Each part of the bridge (preload.js) has its own file under main/.

const { app, clipboard, powerMonitor } = require('electron');
const os = require('node:os');

const { version } = require('./package.json');
const { playtestDir } = require('./main/flags.js');

const playtest = playtestDir ? require('./main/playtest.js') : null;
// Before anything asks where files go.
if (playtest) playtest.prepare();

// Linux: the voices of the system are asked for only with this.
if (process.platform === 'linux') app.commandLine.appendSwitch('enable-speech-dispatcher');

const cli = require('./main/cli.js');
const chat = require('./main/chat.js');
const voice = require('./main/voice.js');
const { handle, handleSync, send } = require('./main/ipc.js');
const { createWindow, installWindow, focusWindow } = require('./main/window.js');
const { installSign, followWindow, signGone } = require('./main/sign.js');
const { installMenu } = require('./main/menu.js');
const { installStore, readPrefs, flushNow } = require('./main/store.js');
const { installFiles } = require('./main/files.js');
const { allowMedia, installMade } = require('./main/made.js');
const { installProvider } = require('./main/provider.js');
const { installSessions } = require('./main/sessions.js');
const { installKept } = require('./main/kept.js');
const { installSecurity } = require('./main/security.js');
const { installDrafts } = require('./main/drafts.js');
const { installTerminal } = require('./main/terminal.js');
const { installNotifications } = require('./main/notify.js');
const { installUpdates } = require('./main/updates.js');
const { displayName } = require('./main/person.js');
const { sandboxWorks } = require('./main/sandbox.js');

function stopChildren() {
  signGone();
  voice.stopAll();
  chat.stopAll();
}

function installApp() {
  handleSync('app:initial', () => ({ platform: process.platform, prefs: readPrefs() }), { platform: process.platform, prefs: {} });
  handle('app:info', async () => {
    const { found, path: binary } = cli.binaryFound();
    let userName = '';
    try {
      userName = displayName(os.userInfo().username);
    } catch {}
    return {
      appVersion: version,
      cliVersion: found ? cli.cliVersionKnown() : null,
      platform: process.platform,
      arch: process.arch,
      binary,
      binaryFound: found,
      home: os.homedir(),
      cwd: process.cwd(),
      isPackaged: app.isPackaged,
      sandbox: await sandboxWorks(),
      accessibility: app.accessibilitySupportEnabled,
      userName,
      userData: app.getPath('userData'),
    };
  });
  // The window is there to be used. Only now is the CLI started for the first
  // time: until the virus scanner has read a new program, Windows holds up
  // whoever starts it, and that would be this process.
  handle('app:drawn', () => {
    cli.syncAtStart();
    cli.sayVersion();
    return true;
  });
  // The playtest leaves the person's clipboard alone.
  const board = playtest ? playtest.clipboard : clipboard;
  handle('app:clipboardWrite', ({ value }) => {
    board.writeText(String(value == null ? '' : value));
    return true;
  });
  handle('app:clipboardRead', () => board.readText());
}

allowMedia();

async function start() {
  if (process.platform === 'win32') app.setAppUserModelId('com.meccha.desktop');
  if (playtest) await playtest.servers();
  installApp();
  installWindow();
  installMenu();
  installStore();
  installFiles({ board: playtest ? playtest.clipboard : clipboard });
  installMade();
  installProvider({ changed: () => chat.refresh() });
  installSessions();
  installKept();
  installSecurity();
  installDrafts();
  installTerminal();
  installNotifications();
  chat.installChat();
  voice.installVoice();
  installSign({ focusWindow });
  installUpdates({
    stop: async () => {
      stopChildren();
      await chat.settled();
    },
  });
  const win = createWindow({ prefs: readPrefs(), running: chat.working, onGone: stopChildren });
  followWindow(win);
  powerMonitor.on('resume', () => send('app:wake'));
  // A screen reader was started or closed.
  app.on('accessibility-support-changed', (_event, enabled) => send('app:accessibility', enabled));
  if (playtest) win.webContents.once('did-finish-load', () => playtest.run(win));
}

if (!playtest && !app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on('second-instance', focusWindow);
  app.on('activate', focusWindow);
  app.on('window-all-closed', () => app.quit());
  // Replies that were still running get a moment to save their session.
  let settled = false;
  app.on('will-quit', (event) => {
    flushNow();
    chat.end();
    if (settled || !chat.running()) return;
    event.preventDefault();
    chat.stopAll();
    chat.settled(3000).then(() => {
      settled = true;
      app.quit();
    });
  });
  app.whenReady().then(start).catch((err) => {
    console.error(err);
    app.exit(1);
  });
}
