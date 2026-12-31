'use strict';

// Tests for the desktop updater's release parsing and asset choice.
// Run with: npm test   (node --test)

const test = require('node:test');
const assert = require('node:assert/strict');
const updater = require('../updater.js');

const ASSETS = [
  'meccha-0.20.0-x86_64-unknown-linux-gnu.tar.gz',
  'meccha-0.20.0-x86_64-unknown-linux-gnu.tar.gz.sha256',
  'Meccha-0.20.0-linux-x64.tar.gz',
  'Meccha-0.20.0-linux-x86_64.AppImage',
  'Meccha-0.20.0-mac-x64.dmg',
  'Meccha-0.20.0-mac-x64.zip',
  'Meccha-0.20.0-win-x64.exe',
  'Meccha-0.20.0-win-x64.zip',
].map((name) => ({ name, size: 100, url: `https://example.test/${name}` }));

test('compareVersions orders releases by number', () => {
  assert.equal(updater.compareVersions('0.21.0', '0.20.0'), 1);
  assert.equal(updater.compareVersions('v0.21.0', '0.21.0'), 0);
  assert.equal(updater.compareVersions('0.20.0', '0.21.0'), -1);
  assert.equal(updater.compareVersions('0.21.10', '0.21.2'), 1);
  assert.equal(updater.compareVersions('1.0.0', '0.99.99'), 1);
});

test('pickAsset chooses the right installer per platform', () => {
  const linuxTar = updater.pickAsset(ASSETS, { platform: 'linux', arch: 'x64', preferAppImage: false });
  assert.equal(linuxTar.name, 'Meccha-0.20.0-linux-x64.tar.gz');
  assert.equal(linuxTar.kind, 'targz');

  const linuxApp = updater.pickAsset(ASSETS, { platform: 'linux', arch: 'x64', preferAppImage: true });
  assert.equal(linuxApp.name, 'Meccha-0.20.0-linux-x86_64.AppImage');
  assert.equal(linuxApp.kind, 'appimage');

  const win = updater.pickAsset(ASSETS, { platform: 'win32', arch: 'x64' });
  assert.equal(win.name, 'Meccha-0.20.0-win-x64.exe');
  assert.equal(win.kind, 'nsis');

  const mac = updater.pickAsset(ASSETS, { platform: 'darwin', arch: 'x64' });
  assert.equal(mac.name, 'Meccha-0.20.0-mac-x64.zip');
  assert.equal(mac.kind, 'zip');

  // Apple silicon falls back to the Intel build (it runs under Rosetta).
  const macArm = updater.pickAsset(ASSETS, { platform: 'darwin', arch: 'arm64' });
  assert.equal(macArm.name, 'Meccha-0.20.0-mac-x64.zip');

  // Never pick a CLI archive as an installer.
  assert.equal(updater.pickAsset(ASSETS, { platform: 'freebsd', arch: 'x64' }), null);
});

test('pickCliAsset chooses the release CLI for this system', () => {
  const assets = [
    'meccha-0.20.0-x86_64-unknown-linux-gnu.tar.gz',
    'meccha-0.20.0-x86_64-unknown-linux-gnu.tar.gz.sha256',
    'meccha-0.20.0-x86_64-pc-windows-msvc.zip',
    'meccha-0.20.0-x86_64-pc-windows-msvc.zip.sha256',
    'meccha-0.20.0-aarch64-apple-darwin.tar.gz',
    'meccha-0.20.0-x86_64-apple-darwin.tar.gz',
    'Meccha-0.20.0-win-x64.exe',
  ].map((name) => ({ name, size: 42, url: `https://example.test/${name}` }));
  assert.equal(updater.pickCliAsset(assets, { platform: 'win32', arch: 'x64' }).name, 'meccha-0.20.0-x86_64-pc-windows-msvc.zip');
  assert.equal(updater.pickCliAsset(assets, { platform: 'linux', arch: 'x64' }).name, 'meccha-0.20.0-x86_64-unknown-linux-gnu.tar.gz');
  assert.equal(updater.pickCliAsset(assets, { platform: 'darwin', arch: 'arm64' }).name, 'meccha-0.20.0-aarch64-apple-darwin.tar.gz');
  assert.equal(updater.pickCliAsset(assets, { platform: 'darwin', arch: 'x64' }).name, 'meccha-0.20.0-x86_64-apple-darwin.tar.gz');
  assert.equal(updater.pickCliAsset(assets, { platform: 'freebsd', arch: 'x64' }), null);
  assert.equal(updater.pickCliAsset(assets, { platform: 'win32', arch: 'arm64' }), null);
});

test('the Windows installer check refuses HTML and accepts a PE file', () => {
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-updater-test-'));
  try {
    const html = path.join(dir, 'bad.exe');
    fs.writeFileSync(html, '<html>rate limited</html>'.repeat(10_000));
    assert.equal(updater.isWindowsInstaller(html), false);
    const small = path.join(dir, 'small.exe');
    fs.writeFileSync(small, Buffer.concat([Buffer.from('MZ'), Buffer.alloc(500)]));
    assert.equal(updater.isWindowsInstaller(small), false);
    const good = path.join(dir, 'good.exe');
    fs.writeFileSync(good, Buffer.concat([Buffer.from('MZ'), Buffer.alloc(150_000)]));
    assert.equal(updater.isWindowsInstaller(good), true);
    const script = updater.windowsInstallerScript('Meccha-0.23.0-win-x64.exe');
    assert.ok(script.includes('"%~dp0Meccha-0.23.0-win-x64.exe" /S --updated --force-run'), script);
    assert.ok(script.startsWith('@echo off'), script);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('pickAsset and pickCliAsset prefer the browser download URL over the API URL', () => {
  const assets = [
    { name: 'Meccha-0.20.0-win-x64.exe', size: 10, url: 'https://api.github.com/assets/1', browser_download_url: 'https://github.com/Sean-McRae/Meccha/releases/download/v0.20.0/Meccha-0.20.0-win-x64.exe' },
    { name: 'meccha-0.20.0-x86_64-pc-windows-msvc.zip', size: 5, url: 'https://api.github.com/assets/2', browser_download_url: 'https://github.com/Sean-McRae/Meccha/releases/download/v0.20.0/meccha-0.20.0-x86_64-pc-windows-msvc.zip' },
  ];
  assert.equal(updater.pickAsset(assets, { platform: 'win32', arch: 'x64' }).url, assets[0].browser_download_url);
  assert.equal(updater.pickCliAsset(assets, { platform: 'win32', arch: 'x64' }).url, assets[1].browser_download_url);
});

test('download asks for asset bytes and rejects a wrong-sized file', async () => {
  const http = require('node:http');
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const payload = Buffer.concat([Buffer.from('MZ'), Buffer.alloc(150_000, 3)]);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-download-test-'));
  const sha256 = require('node:crypto').createHash('sha256').update(payload).digest('hex');
  let requests = 0;
  const server = http.createServer((req, res) => {
    requests += 1;
    // Like GitHub's API asset endpoint: JSON unless octet-stream is asked for.
    const accepts = String(req.headers.accept || '');
    if (!accepts.includes('application/octet-stream')) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end('{"message":"metadata"}');
      return;
    }
    res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Content-Length': String(payload.length) });
    res.end(payload);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const url = `http://127.0.0.1:${server.address().port}/assets/1`;
  try {
    const dest = path.join(dir, 'installer.exe');
    const result = await updater.download(url, dest, null, { expectedBytes: payload.length, sha256 });
    assert.equal(result.bytes, payload.length);
    assert.equal(updater.isWindowsInstaller(dest), true);
    await assert.rejects(
      updater.download(url, path.join(dir, 'wrong.exe'), null, { expectedBytes: payload.length + 1, sha256 }),
      /not the expected file/
    );
    assert.equal(fs.existsSync(path.join(dir, 'wrong.exe')), false);
    await assert.rejects(updater.download(url, path.join(dir, 'wrong.exe'), null, { sha256: 'a'.repeat(64) }), /does not match its checksum/);
    assert.equal(fs.existsSync(path.join(dir, 'wrong.exe')), false);
    const asked = requests;
    for (const none of [undefined, '', 'sha256:abc']) await assert.rejects(updater.download(url, path.join(dir, 'wrong.exe'), null, { sha256: none }), /gives no checksum/);
    assert.equal(requests, asked, 'not even fetched');
    assert.equal(await updater.matches(dest, sha256), true);
    fs.appendFileSync(dest, 'x');
    assert.equal(await updater.matches(dest, sha256), false);
  } finally {
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('parseLatest reports an available update and its installer', () => {
  const parsed = updater.parseLatest(
    { tag_name: 'v0.21.0', body: 'Notes', html_url: 'https://example.test/rel', assets: ASSETS },
    { current: '0.20.0', platform: 'win32', arch: 'x64' }
  );
  assert.equal(parsed.latest, '0.21.0');
  assert.equal(parsed.updateAvailable, true);
  assert.equal(parsed.asset.name, 'Meccha-0.20.0-win-x64.exe');
  assert.equal(parsed.error, null);
});

test('parseLatest says no update when the release is not newer', () => {
  const same = updater.parseLatest(
    { tag_name: 'v0.20.0', assets: ASSETS },
    { current: '0.20.0', platform: 'linux', arch: 'x64', preferAppImage: false }
  );
  assert.equal(same.updateAvailable, false);
  assert.equal(same.versionIsNewer, false);

  const older = updater.parseLatest(
    { tag_name: 'v0.19.9', assets: ASSETS },
    { current: '0.20.0', platform: 'linux', arch: 'x64', preferAppImage: false }
  );
  assert.equal(older.updateAvailable, false);
});

test('parseLatest rejects a release with no version', () => {
  assert.throws(() => updater.parseLatest({ assets: [] }, { current: '0.20.0', platform: 'linux', arch: 'x64' }), /version/);
});

test('parseLatest offers the download when a newer release has no build for this platform', () => {
  const parsed = updater.parseLatest(
    { tag_name: 'v0.21.0', assets: [] },
    { current: '0.20.0', platform: 'linux', arch: 'x64', preferAppImage: false }
  );
  assert.equal(parsed.updateAvailable, false);
  assert.equal(parsed.versionIsNewer, true);
  assert.equal(parsed.asset, null);
});

test('a checksum comes from the release, and only names of ours are taken', () => {
  const digest = `sha256:${'AB'.repeat(32)}`;
  const pick = (name, extra = {}) => updater.pickAsset([{ name, size: 1, url: 'x', ...extra }], { platform: 'win32', arch: 'x64' });
  assert.equal(pick('Meccha-0.23.0-win-x64.exe', { digest }).sha256, 'ab'.repeat(32));
  assert.equal(pick('Meccha-0.23.0-win-x64.exe').sha256, '');
  assert.equal(pick('Meccha-0.23.0-win-x64.exe', { digest: 'md5:abc' }).sha256, '');
  assert.equal(updater.pickCliAsset([{ name: 'meccha-0.23.0-x86_64-pc-windows-msvc.zip', url: 'x', digest }], { platform: 'win32', arch: 'x64' }).sha256, 'ab'.repeat(32));
  for (const bad of ['0.23.0&calc', '0.23.0%PATH%', '../0.23.0', '0.23.0"', '0.23.0\\x', '0.23.0 x', '0.23.0^', '0..23.0']) {
    assert.equal(pick(`Meccha-${bad}-win-x64.exe`, { digest }), null, bad);
    assert.throws(() => updater.windowsInstallerScript(`Meccha-${bad}-win-x64.exe`), /does not know/, bad);
  }
  assert.throws(() => updater.parseLatest({ tag_name: 'v1.2.3/../../x', assets: [] }, { current: '0.1.0', platform: 'linux', arch: 'x64' }), /version/);
});

test('a download is not led from https to http', async () => {
  const https = require('node:https');
  const { EventEmitter } = require('node:events');
  const real = https.get;
  https.get = (_url, _opts, cb) => {
    setImmediate(() => cb({ statusCode: 302, headers: { location: 'http://127.0.0.1:1/x' }, resume() {} }));
    return Object.assign(new EventEmitter(), { setTimeout() {} });
  };
  try {
    await assert.rejects(updater.download('https://example.test/x', 'never', null, { sha256: 'a'.repeat(64) }), /not encrypted/);
  } finally {
    https.get = real;
  }
});

test('the update script runs whatever the person is called', { skip: process.platform !== 'win32' }, async () => {
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const { spawnSync } = require('node:child_process');
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-script-test-'));
  const name = 'Meccha-9.9.9-win-x64.exe';
  try {
    for (const user of ['Jürgen', '山田', 'A&B', '100% Me', 'x^y', "O'Neil (Work)", 'a!b']) {
      const dir = path.join(work, user, 'updates');
      fs.mkdirSync(dir, { recursive: true });
      // A program that takes the installer's place and leaves a file: whoami with its output kept.
      fs.copyFileSync(path.join(process.env.SystemRoot, 'System32', 'whoami.exe'), path.join(dir, name));
      const script = updater.windowsInstallerScript(name).replace('ping -n 2 127.0.0.1 >nul', 'rem').replace('start "" /wait', '').replace('/S --updated --force-run', '> ran.txt');
      fs.writeFileSync(path.join(dir, 'install-update.cmd'), script, 'ascii');
      spawnSync(process.env.ComSpec, ['/d', '/c', '.\\install-update.cmd'], { cwd: dir, windowsHide: true });
      assert.ok(fs.existsSync(path.join(dir, 'ran.txt')) && fs.statSync(path.join(dir, 'ran.txt')).size > 3, user);
    }
  } finally {
    fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
  }
});
