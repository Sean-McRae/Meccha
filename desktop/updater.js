'use strict';

// Update checks and downloads for the desktop app.
//
// The app reads the same "latest release" endpoint as `meccha update`
// (MECCHA_UPDATE_URL can point it at a mirror, a fork or a test server),
// picks the installer for this platform from the release assets, and streams
// it to a temp file with progress. Installing the file is the main process's
// job (see main.js: installDownload).

const https = require('node:https');
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const { URL } = require('node:url');

const REPO = 'Sean-McRae/Meccha';

/** Compare two version strings ("v0.21.0", "0.21.0-rc1"); >0 when a is newer. */
function compareVersions(a, b) {
  const norm = (value) =>
    String(value || '')
      .replace(/^v/i, '')
      .split(/[.+-]/)
      .slice(0, 3)
      .map((part) => parseInt(part, 10) || 0);
  const left = norm(a);
  const right = norm(b);
  for (let i = 0; i < 3; i += 1) {
    if (left[i] !== right[i]) return left[i] > right[i] ? 1 : -1;
  }
  return 0;
}

function releaseApiUrl() {
  return process.env.MECCHA_UPDATE_URL || `https://api.github.com/repos/${REPO}/releases/latest`;
}

function archAliases(arch) {
  if (arch === 'x64') return ['x64', 'x86_64'];
  if (arch === 'arm64') return ['arm64', 'aarch64'];
  if (arch === 'ia32') return ['ia32', 'x86', 'i386'];
  return [arch];
}

/**
 * Choose the asset that fits this machine, most preferred first.
 * Returns { name, url, size, kind } or null.
 */
function pickAsset(assets, { platform, arch, preferAppImage }) {
  if (!Array.isArray(assets)) return null;
  const known = assets.filter((a) => a && typeof a.name === 'string' && (a.url || a.browser_download_url));
  const byName = (name) => known.find((a) => a.name === name);
  const candidates = [];
  const arches = archAliases(arch || 'x64');

  const add = (kind, osTag, exts) => {
    for (const ext of exts) {
      for (const a of [arch || 'x64', ...arches]) {
        candidates.push(`Meccha-*-${osTag}-${a}.${ext}`);
      }
    }
  };

  if (platform === 'win32') {
    add('nsis', 'win', ['exe', 'zip']);
  } else if (platform === 'darwin') {
    // Apple silicon can run the Intel build, so try it last.
    if (!arches.includes('x64')) arches.push('x64', 'x86_64');
    add('zip', 'mac', ['zip', 'dmg']);
  } else if (platform === 'linux') {
    if (preferAppImage) add('appimage', 'linux', ['AppImage', 'tar.gz']);
    else add('targz', 'linux', ['tar.gz', 'AppImage']);
  }

  for (const pattern of candidates) {
    const re = new RegExp(`^${pattern.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '[^-]+')}$`);
    // The version can contain dots and digits only; match any single token.
    const hit = known.find((a) => re.test(a.name));
    if (hit) {
      return {
        name: hit.name,
        url: hit.browser_download_url || hit.url,
        size: hit.size || 0,
        kind: hit.name.endsWith('.AppImage')
          ? 'appimage'
          : hit.name.endsWith('.tar.gz')
            ? 'targz'
            : hit.name.endsWith('.dmg')
              ? 'dmg'
              : hit.name.endsWith('.zip')
                ? 'zip'
                : hit.name.endsWith('.exe')
                  ? 'nsis'
                  : 'file',
      };
    }
  }
  return null;
}

/** Whether a downloaded file looks like a Windows executable (PE, not HTML or a stub). */
function isWindowsInstaller(file) {
  try {
    const stat = fs.statSync(file);
    if (!stat.isFile() || stat.size < 100_000) return false;
    const fd = fs.openSync(file, 'r');
    const head = Buffer.alloc(2);
    fs.readSync(fd, head, 0, 2, 0);
    fs.closeSync(fd);
    return head[0] === 0x4d && head[1] === 0x5a;
  } catch {
    return false;
  }
}

/** The cmd.exe script that runs the installer silently, then starts the new version. */
function windowsInstallerScript(file) {
  // --updated tells the installer to wait for the old app to exit and to keep
  // shortcuts. --force-run makes the silent one-click installer start the app
  // again when it is done. Without it the app stays closed until opened by hand.
  return [
    '@echo off',
    'ping -n 2 127.0.0.1 >nul',
    `start "" /wait "${String(file)}" /S --updated --force-run`,
  ].join('\r\n') + '\r\n';
}

/**
 * Choose the CLI archive for this machine (the same release that carries the
 * desktop installer). The desktop app keeps its bundled CLI in sync with
 * this build, so Terminal always runs the latest released `meccha`.
 * Returns { name, url, size, kind } or null.
 */
function pickCliAsset(assets, { platform, arch }) {
  if (!Array.isArray(assets)) return null;
  const known = assets.filter((a) => a && typeof a.name === 'string' && (a.url || a.browser_download_url));
  const targets = [];
  const a = arch || 'x64';
  if (platform === 'win32') {
    if (a === 'x64') targets.push('x86_64-pc-windows-msvc');
  } else if (platform === 'darwin') {
    if (a === 'arm64' || a === 'aarch64') targets.push('aarch64-apple-darwin');
    targets.push('x86_64-apple-darwin');
  } else if (platform === 'linux') {
    if (a === 'arm64' || a === 'aarch64') {
      targets.push('aarch64-unknown-linux-gnu');
    } else {
      targets.push('x86_64-unknown-linux-gnu', 'x86_64-unknown-linux-musl');
    }
  }
  for (const target of targets) {
    for (const ext of ['tar.gz', 'zip']) {
      const suffix = `-${target}.${ext}`;
      const hit = known.find((asset) => asset.name.startsWith('meccha-') && asset.name.endsWith(suffix));
      if (hit) {
        return {
          name: hit.name,
          url: hit.browser_download_url || hit.url,
          size: hit.size || 0,
          kind: ext === 'zip' ? 'zip' : 'targz',
        };
      }
    }
  }
  return null;
}

/** Turn a GitHub "latest release" body into the app's update description. */
function parseLatest(release, { current, platform, arch, preferAppImage }) {
  const latest = String((release && (release.tag_name || release.name)) || '').replace(/^v/i, '');
  if (!latest || !/^\d+\.\d+\.\d+/.test(latest)) {
    throw new Error('The update server did not return a release version.');
  }
  const asset = pickAsset((release && release.assets) || [], { platform, arch, preferAppImage });
  const compare = compareVersions(latest, current);
  return {
    current,
    latest,
    updateAvailable: compare > 0 && !!asset,
    versionIsNewer: compare > 0,
    asset,
    notes: String((release && release.body) || '').slice(0, 4000),
    htmlUrl: String((release && release.html_url) || `https://github.com/${REPO}/releases/tag/v${latest}`),
    publishedAt: String((release && release.published_at) || ''),
    error: null,
  };
}

function request(url, { token, timeoutMs = 20000, redirects = 0, accept = null } = {}) {
  return new Promise((resolve, reject) => {
    let parsed;
    try {
      parsed = new URL(url);
    } catch {
      reject(new Error(`Bad update URL: ${url}`));
      return;
    }
    const transport = parsed.protocol === 'http:' ? http : https;
    const headers = {
      'User-Agent': 'Meccha-Desktop',
      Accept: accept || 'application/vnd.github+json, */*;q=0.8',
    };
    if (token && parsed.hostname === 'api.github.com') headers.Authorization = `Bearer ${token}`;
    const req = transport.get(parsed, { headers }, (res) => {
      const status = res.statusCode || 0;
      if (status >= 300 && status < 400 && res.headers.location) {
        res.resume();
        if (redirects > 6) {
          reject(new Error('Too many redirects from the update server.'));
          return;
        }
        const next = new URL(res.headers.location, parsed).toString();
        request(next, { token, timeoutMs, accept, redirects: redirects + 1 }).then(resolve, reject);
        return;
      }
      if (status < 200 || status >= 300) {
        res.resume();
        let message = `The update server answered ${status}.`;
        if (status === 403 || status === 429) message = 'GitHub rate limit reached. Try again later.';
        if (status === 404) message = 'No release was found.';
        const error = new Error(message);
        error.status = status;
        reject(error);
        return;
      }
      resolve(res);
    });
    req.setTimeout(timeoutMs, () => {
      req.destroy(new Error('The update server took too long to answer.'));
    });
    req.on('error', (err) => reject(err));
  });
}

/** Fetch the latest release JSON from GitHub (or MECCHA_UPDATE_URL). */
async function fetchLatest() {
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';
  const res = await request(releaseApiUrl(), { token, timeoutMs: 15000 });
  const chunks = [];
  for await (const chunk of res) chunks.push(chunk);
  const text = Buffer.concat(chunks).toString('utf8');
  try {
    return JSON.parse(text);
  } catch {
    throw new Error('The update server returned an answer that is not JSON.');
  }
}

/** Stream a URL to a file. onProgress(received, total) is called as data arrives. */
function download(url, dest, onProgress, { expectedBytes = 0 } = {}) {
  return new Promise((resolve, reject) => {
    // GitHub's API asset URL (releases/assets/<id>) returns JSON metadata unless
    // the request asks for application/octet-stream. Ask for the bytes, and
    // check the length so an error page can never pass as an installer.
    request(url, { timeoutMs: 60000, accept: 'application/octet-stream' }).then((res) => {
      const total = Number(res.headers['content-length'] || 0);
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      const out = fs.createWriteStream(dest);
      let received = 0;
      let failed = false;
      const fail = (err) => {
        if (failed) return;
        failed = true;
        res.destroy();
        out.destroy();
        try {
          fs.rmSync(dest, { force: true });
        } catch {}
        reject(err);
      };
      res.on('data', (chunk) => {
        received += chunk.length;
        if (typeof onProgress === 'function') {
          try {
            onProgress(received, total);
          } catch {}
        }
      });
      res.on('error', fail);
      out.on('error', fail);
      out.on('finish', () => {
        if (failed) return;
        if (total > 0 && received !== total) {
          fail(new Error(`The download stopped early (${received} of ${total} bytes).`));
          return;
        }
        if (expectedBytes > 0 && received !== expectedBytes) {
          fail(new Error(`The download was not the expected file (${received} of ${expectedBytes} bytes).`));
          return;
        }
        resolve({ bytes: received, total });
      });
      res.pipe(out);
    }, reject);
  });
}

module.exports = {
  REPO,
  compareVersions,
  releaseApiUrl,
  pickAsset,
  isWindowsInstaller,
  windowsInstallerScript,
  pickCliAsset,
  parseLatest,
  fetchLatest,
  download,
};
