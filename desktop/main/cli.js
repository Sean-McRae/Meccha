'use strict';

// The `meccha` binary: where it is, how it is started, and keeping the one
// that came with the app at the latest release.

const { app } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { execFile, spawn, spawnSync } = require('node:child_process');

const updater = require('../updater.js');
const { send } = require('./ipc.js');

const ROOT = path.join(__dirname, '..');
const MODES = new Set(['default', 'acceptEdits', 'sandbox', 'plan', 'bypassPermissions', 'dontAsk']);
const EFFORTS = new Set(['off', 'low', 'medium', 'high', 'max']);
const exeName = () => (process.platform === 'win32' ? 'meccha.exe' : 'meccha');

let syncing = null;
let versionNow = null;

/** The full path of a program on PATH, or null. Never one in the current folder. */
function onPath(name) {
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir || !path.isAbsolute(dir)) continue;
    const file = path.join(dir, name);
    try {
      if (fs.statSync(file).isFile()) return file;
    } catch {}
  }
  return null;
}

function bundledCliPath() {
  if (!app.isPackaged) return null;
  return path.join(process.resourcesPath, 'bin', exeName());
}

function resolveMeccha() {
  if (process.env.MECCHA_BIN && fs.existsSync(process.env.MECCHA_BIN)) return path.resolve(process.env.MECCHA_BIN);
  const bundled = bundledCliPath();
  if (bundled && fs.existsSync(bundled)) return bundled;
  const dev = path.join(ROOT, 'vendor', exeName());
  if (fs.existsSync(dev)) return dev;
  // Development: the `meccha` on PATH (for example ~/.cargo/bin/meccha).
  return onPath(exeName()) || exeName();
}

function binaryFound() {
  const binary = resolveMeccha();
  return { path: binary, found: path.isAbsolute(binary) && fs.existsSync(binary) };
}

function parseCliVersion(text) {
  const cleaned = String(text || '')
    .trim()
    .replace(/^meccha\s+/i, '');
  const first = cleaned.split(/\s+/)[0] || '';
  return first.replace(/^v/i, '') || null;
}

function makeExecutable(file) {
  if (process.platform !== 'win32') {
    try {
      fs.chmodSync(file, 0o755);
    } catch {}
  }
}

/** The environment of a CLI process. */
function childEnv() {
  const env = { ...process.env, MECCHA_DESKTOP: '1', NO_COLOR: '1' };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.ELECTRON_NO_ATTACH_CONSOLE;
  return env;
}

function isDir(dir) {
  try {
    return typeof dir === 'string' && !!dir && path.isAbsolute(dir) && fs.statSync(dir).isDirectory();
  } catch {
    return false;
  }
}

const existingDir = (dir) => (isDir(dir) ? dir : os.homedir());

/** The binary, ready to be started. */
function binaryToStart() {
  const binary = resolveMeccha();
  if (path.isAbsolute(binary)) makeExecutable(binary);
  return binary;
}

/** Run the CLI to its end: { ok, code, stdout, stderr, error }. `env`: on top of the usual one. */
function runCli(args, timeoutMs = 20000, env = {}) {
  return new Promise((resolve) => {
    let proc;
    try {
      proc = spawn(binaryToStart(), args, { env: { ...childEnv(), ...env }, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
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
      finish({ ok: false, timedOut: true, error: 'Meccha took too long to answer.', stdout: out, stderr: errOut });
    }, timeoutMs);
    proc.stdout.setEncoding('utf8');
    proc.stderr.setEncoding('utf8');
    proc.stdout.on('data', (chunk) => { out += chunk; });
    proc.stderr.on('data', (chunk) => { errOut += chunk; });
    proc.on('error', (err) => finish({ ok: false, error: String((err && err.message) || err), stdout: out, stderr: errOut }));
    proc.on('close', (code) => {
      finish({ ok: code === 0, code, stdout: out, stderr: errOut, error: code === 0 ? null : firstError(errOut) || `Meccha stopped unexpectedly (code ${code}).` });
    });
  });
}

/** `✗ Session '…' was not found` on stderr, without its mark; what to type about it stays behind. */
function firstError(stderr) {
  const lines = String(stderr || '').split('\n').map((l) => l.trim()).filter(Boolean);
  const marked = lines.find((l) => l.startsWith('✗'));
  return (marked ? marked.slice(1) : lines[lines.length - 1] || '').trim();
}

/** Run the CLI for JSON: { ok, data } or { ok: false, error }. */
async function cliJson(args, timeoutMs, env) {
  const res = await runCli(args, timeoutMs, env);
  try {
    // `doctor` says what is wrong in its JSON and exits with 1.
    return { ok: true, data: JSON.parse(res.stdout), code: res.code };
  } catch {
    return { ok: false, error: res.error || 'Meccha gave an answer this window does not understand.', code: res.code, timedOut: !!res.timedOut };
  }
}

async function cliVersion() {
  if (versionNow) return versionNow;
  const res = await runCli(['--version'], 8000);
  if (res.ok) versionNow = parseCliVersion(res.stdout);
  return versionNow;
}

/** The version if it is known by now. */
const cliVersionKnown = () => versionNow;

/** The version, told to the window once it is known. */
function sayVersion() {
  cliVersion().then((version) => version && send('cli:updated', { cliVersion: version }), () => {});
}

/** Split a stream of bytes into lines. Only at \n: JSON may hold other line separators as they are. */
function eachLine(stream, onLine) {
  let rest = '';
  stream.setEncoding('utf8');
  stream.on('data', (chunk) => {
    const lines = (rest + chunk).split('\n');
    rest = lines.pop();
    for (const line of lines) onLine(line);
  });
  stream.on('end', () => {
    if (rest) onLine(rest);
    rest = '';
  });
  stream.on('error', () => {});
}

// ── Bundled CLI: keep the Terminal's meccha at the latest release ──────────

function run(cmd, args, opts = {}) {
  const result = spawnSync(cmd, args, { encoding: 'utf8', windowsHide: true, ...opts });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const text = `${result.stderr || ''}${result.stdout || ''}`.trim();
    throw new Error(text || `${cmd} exited with ${result.status}`);
  }
  return result.stdout || '';
}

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

/** Run a program to its end without holding up the window. */
function runQuietly(cmd, args, opts = {}) {
  return new Promise((resolve, reject) => {
    execFile(cmd, args, { encoding: 'utf8', windowsHide: true, ...opts }, (err, stdout, stderr) => {
      if (err) reject(new Error(`${stderr || ''}${stdout || ''}`.trim() || err.message));
      else resolve(stdout || '');
    });
  });
}

async function extractArchive(file, dir) {
  fs.mkdirSync(dir, { recursive: true });
  try {
    await runQuietly('tar', ['-xf', file, '-C', dir]);
  } catch (err) {
    if (process.platform !== 'win32' || !file.toLowerCase().endsWith('.zip')) throw err;
    const quote = (s) => `'${String(s).replace(/'/g, "''")}'`;
    await runQuietly('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `Expand-Archive -LiteralPath ${quote(file)} -DestinationPath ${quote(dir)} -Force`]);
  }
}

/** Only trying tells: an AppImage is read-only, and Windows has rights that no flag shows. */
function canWriteIn(dir) {
  const file = path.join(dir, `.meccha-try-${process.pid}`);
  try {
    fs.writeFileSync(file, '');
    fs.rmSync(file, { force: true });
    return true;
  } catch {
    return false;
  }
}

/** Put `staged` in the place of `target`. The old one may be running: Windows lets it be renamed, not replaced. */
function takePlace(staged, target) {
  if (process.platform !== 'win32') {
    fs.renameSync(staged, target);
    return;
  }
  const old = path.join(path.dirname(target), `.${path.basename(target)}.old-${Date.now()}`);
  fs.renameSync(target, old);
  try {
    fs.renameSync(staged, target);
  } catch (err) {
    fs.renameSync(old, target);
    throw err;
  }
  try { fs.rmSync(old, { force: true }); } catch {}
}

/** What earlier syncs left because it was still running; put back if the app ended in the middle of a change. */
function removeOld(target) {
  const dir = path.dirname(target);
  const old = fs.readdirSync(dir).filter((name) => name.startsWith(`.${path.basename(target)}.old-`)).sort().pop();
  if (old && !fs.existsSync(target)) fs.renameSync(path.join(dir, old), target);
  for (const name of fs.readdirSync(dir)) {
    if (!name.startsWith(`.${path.basename(target)}.`)) continue;
    try { fs.rmSync(path.join(dir, name), { force: true }); } catch {}
  }
}

async function syncBundledCli(release = null) {
  if (!app.isPackaged) return { ok: true, skipped: true, version: null };
  const target = bundledCliPath();
  // Where it could not be put, nothing is fetched.
  if (!target || !canWriteIn(path.dirname(target))) return { ok: true, skipped: true, version: null };
  removeOld(target);
  if (!fs.existsSync(target)) return { ok: false, error: 'The bundled meccha was not found.' };
  const probed = await runCli(['--version'], 8000);
  let current = probed.ok ? parseCliVersion(probed.stdout) : null;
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
    // Not in a folder others can write to: it is checked first and unpacked after.
    const dir = path.join(app.getPath('userData'), 'updates');
    fs.mkdirSync(dir, { recursive: true });
    const file = path.join(dir, asset.name);
    await updater.download(asset.url, file, null, { expectedBytes: asset.size || 0, sha256: asset.sha256 });
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-cli-'));
    const staged = path.join(path.dirname(target), `.${exeName()}.new-${process.pid}`);
    try {
      await extractArchive(file, work);
      try { fs.rmSync(file, { force: true }); } catch {}
      const found = findFile(work, exeName());
      if (!found) return { ok: false, error: `The CLI archive ${asset.name} did not contain ${exeName()}.`, version: current };
      await fs.promises.copyFile(found, staged);
      makeExecutable(staged);
      let said;
      try {
        said = await runQuietly(staged, ['--version'], { env: childEnv(), timeout: 20000 });
      } catch {
        return { ok: false, error: 'The downloaded CLI did not start.', version: current };
      }
      try {
        takePlace(staged, target);
      } catch (err) {
        return { ok: false, error: `Could not replace the bundled CLI: ${err.message}`, version: current };
      }
      makeExecutable(target);
      current = parseCliVersion(said) || latest;
      versionNow = current;
      send('cli:updated', { cliVersion: current });
      return { ok: true, updated: true, version: current };
    } finally {
      try { fs.rmSync(staged, { force: true }); } catch {}
      try { fs.rmSync(work, { recursive: true, force: true }); } catch {}
    }
  } catch (err) {
    return { ok: false, error: String((err && err.message) || err), version: current };
  }
}

function syncCli(release = null) {
  if (syncing) return syncing;
  syncing = syncBundledCli(release).finally(() => {
    syncing = null;
  });
  return syncing;
}

/** After the start, beside everything else: chats start with the CLI that is there. */
function syncAtStart() {
  if (!app.isPackaged) return;
  syncCli().then((res) => {
    if (res && res.error) console.warn(`CLI sync failed: ${res.error}`);
  }, () => {});
}

module.exports = {
  MODES,
  EFFORTS,
  onPath,
  binaryFound,
  binaryToStart,
  childEnv,
  isDir,
  existingDir,
  runCli,
  cliJson,
  cliVersion,
  cliVersionKnown,
  sayVersion,
  firstError,
  eachLine,
  run,
  findFile,
  makeExecutable,
  syncCli,
  syncAtStart,
};
