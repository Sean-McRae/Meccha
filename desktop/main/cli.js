'use strict';

// The `meccha` binary: where it is, how it is started, and keeping the one
// that came with the app at the latest release.

const { app } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawn, spawnSync } = require('node:child_process');

const updater = require('../updater.js');
const { send } = require('./ipc.js');

const ROOT = path.join(__dirname, '..');
const MODES = new Set(['default', 'acceptEdits', 'sandbox', 'plan', 'bypassPermissions', 'dontAsk']);
const EFFORTS = new Set(['off', 'low', 'medium', 'high', 'max']);
const exeName = () => (process.platform === 'win32' ? 'meccha.exe' : 'meccha');

// Commands wait for this before starting a CLI process: on a packaged app it
// keeps the bundled CLI in sync with the latest release.
let ready = Promise.resolve();
let syncing = null;
let versionNow = null;

const whenReady = () => ready.catch(() => {});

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

/** The environment of a CLI process. `terminal`: a person looks at it, in color. */
function childEnv({ terminal = false } = {}) {
  const env = { ...process.env, MECCHA_DESKTOP: '1' };
  if (terminal) Object.assign(env, { TERM: 'xterm-256color', COLORTERM: 'truecolor' });
  else env.NO_COLOR = '1';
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
  await whenReady();
  const res = await runCli(args, timeoutMs, env);
  try {
    // `doctor` says what is wrong in its JSON and exits with 1.
    return { ok: true, data: JSON.parse(res.stdout), code: res.code };
  } catch {
    return { ok: false, error: res.error || 'Meccha gave an answer this window does not understand.', timedOut: !!res.timedOut };
  }
}

async function cliVersion() {
  if (versionNow) return versionNow;
  const res = await runCli(['--version'], 8000);
  if (res.ok) versionNow = parseCliVersion(res.stdout);
  return versionNow;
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
      versionNow = current;
      send('cli:updated', { cliVersion: current });
      return { ok: true, updated: true, version: current };
    } finally {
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

/** At startup: every CLI process waits until the bundled CLI is current. */
function syncAtStart() {
  if (!app.isPackaged) return;
  ready = syncCli()
    .then((res) => {
      if (res && res.error) console.warn(`CLI sync failed: ${res.error}`);
      return res;
    })
    .catch(() => {});
}

module.exports = {
  MODES,
  EFFORTS,
  whenReady,
  onPath,
  binaryFound,
  binaryToStart,
  childEnv,
  isDir,
  existingDir,
  runCli,
  cliJson,
  cliVersion,
  firstError,
  eachLine,
  run,
  findFile,
  makeExecutable,
  syncCli,
  syncAtStart,
};
