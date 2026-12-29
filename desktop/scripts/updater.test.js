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
    const script = updater.windowsInstallerScript(good);
    assert.ok(script.includes(`"${good}" /S`), script);
  } finally {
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
