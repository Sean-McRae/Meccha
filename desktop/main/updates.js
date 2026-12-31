'use strict';

// Updates: check the GitHub release, download, install. The bundled CLI
// follows the same release (cli.js).

const { app, shell } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawn } = require('node:child_process');

const { version } = require('../package.json');
const updater = require('../updater.js');
const { run, findFile, makeExecutable, syncCli } = require('./cli.js');
const { agreeToStop, closeWithoutAsking } = require('./window.js');
const { handle, send, errorText } = require('./ipc.js');
const { flushNow } = require('./store.js');

let stopChildren = async () => {};

let releaseCache = null;
let pendingDownload = null;

async function check() {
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
    return { ...opts, updateAvailable: false, versionIsNewer: false, error: errorText(err) };
  }
}

async function download({ assetName }) {
  const parsed = releaseCache && releaseCache.parsed;
  if (!parsed || !parsed.asset) return { ok: false, error: 'Check for updates first.' };
  const asset = parsed.asset;
  if (assetName && assetName !== asset.name) return { ok: false, error: 'That file does not fit this system.' };
  const dir = path.join(app.getPath('userData'), 'updates');
  try {
    fs.mkdirSync(dir, { recursive: true });
    const dest = path.join(dir, asset.name);
    let lastSent = 0;
    const size = await updater.download(
      asset.url,
      dest,
      (received, total) => {
        const now = Date.now();
        if (now - lastSent < 80) return;
        lastSent = now;
        const known = total || asset.size || 0;
        send('update:progress', {
          received,
          total: known,
          percent: known > 0 ? Math.min(100, Math.round((received * 100) / known)) : null,
        });
      },
      { expectedBytes: asset.size || 0, sha256: asset.sha256 }
    );
    pendingDownload = { path: dest, asset, version: parsed.latest };
    return { ok: true, path: dest, name: asset.name, version: parsed.latest, bytes: size.bytes };
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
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
      fs.writeFileSync(scriptFile, updater.windowsInstallerScript(path.basename(file)), 'ascii');
    } catch (err) {
      resolve({ started: false, error: errorText(err) });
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
      child = spawn(comspec, ['/d', '/c', `.\\${path.basename(scriptFile)}`], {
        cwd: path.dirname(scriptFile),
        detached: true,
        stdio: 'ignore',
        windowsHide: true,
      });
    } catch (err) {
      Promise.resolve(shell.openPath(file))
        .then((why) => finish(why ? { started: false, error: why } : { started: true, via: 'shell' }))
        .catch((e) => finish({ started: false, error: errorText(e) }));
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
        .catch((e) => finish({ started: false, error: errorText(e) }));
    });
  });
}

// Waits (a minute at most) until this process is gone, then becomes the new one.
const AFTER = 'i=0; while kill -0 "$0" 2>/dev/null && [ $i -lt 300 ]; do sleep 0.2; i=$((i+1)); done; exec "$@"';

/**
 * Leave, and have the new version start once this one is gone. So the lock
 * that keeps a second window from writing over these chats is never given up:
 * it ends with this process, whether or not the new version starts.
 */
async function changeOver(program, args = []) {
  fs.accessSync(program, fs.constants.X_OK);
  await new Promise((resolve, reject) => {
    const child = spawn('/bin/sh', ['-c', AFTER, String(process.pid), program, ...args], { detached: true, stdio: 'ignore' });
    child.once('error', reject);
    child.once('spawn', () => {
      child.unref();
      resolve();
    });
  });
  setTimeout(() => app.quit(), 500);
  return { ok: true, quitting: true };
}

async function installDownload({ path: file, asset, version: nextVersion }) {
  if (!flushNow()) return { ok: false, error: 'Your chats could not be saved, so the update was not started. Make room on the disk or start Meccha again, then try once more.' };
  if (!(await updater.matches(file, asset.sha256))) {
    pendingDownload = null;
    return { ok: false, error: 'The downloaded update was changed since. Check for updates again to download it anew.' };
  }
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
    await stopChildren();
    const launched = await launchWindowsInstaller(file);
    if (!launched.started) {
      return { ok: false, error: launched.error || `Could not start ${name}. Open ${file} to update.` };
    }
    // The lock stays here until the end: the installer starts the new version
    // only when it is done.
    setTimeout(() => app.quit(), 500);
    return { ok: true, quitting: true };
  }
  await stopChildren();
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
    return changeOver('/usr/bin/open', ['-n', currentApp]);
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
    return changeOver(target);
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
    return changeOver(exec);
  }
  return { ok: false, error: `Downloaded ${name} to ${file}. Open it to update.` };
}

async function install() {
  if (!pendingDownload || !fs.existsSync(pendingDownload.path)) return { ok: false, error: 'Nothing is downloaded yet.' };
  if (!app.isPackaged) {
    return {
      ok: false,
      error: `The update is downloaded to ${pendingDownload.path}. In-app install needs the installed app, not a source checkout.`,
    };
  }
  if (!(await agreeToStop('update'))) return { ok: false, cancelled: true, error: 'The update waits until you restart.' };
  try {
    const result = await installDownload(pendingDownload);
    if (result.quitting) closeWithoutAsking();
    return result;
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
}

/** `stop`: ends every process the app started, and resolves when they are gone. */
function installUpdates({ stop }) {
  stopChildren = stop;
  handle('update:check', check);
  handle('update:download', download);
  handle('update:install', install);
}

module.exports = { installUpdates, AFTER };
