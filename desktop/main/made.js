'use strict';

// What Meccha made and where it lies: the files that came into being while it
// worked, the files a reply speaks of, and what is in one of them. Nothing is
// written down for it: the disk says when a file was made, and the chat says
// when Meccha worked, so it holds for chats from long ago too.

const { app, protocol } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { randomUUID } = require('node:crypto');
const { Readable } = require('node:stream');

const { isDir } = require('./cli.js');
const { handle, text } = require('./ipc.js');
const { blockedShare, filesIn, opensSafely } = require('./files.js');

// Where programs keep what is theirs. What a build puts out (dist, out, build)
// is looked through: that is where videos and pages come out.
const THEIRS = new Set(['node_modules', '.git', '.hg', '.svn', 'target', '.next', '.nuxt', '.cache', '.venv', 'venv', '__pycache__', '.pytest_cache', '.mypy_cache', '.ruff_cache', '.tox', '.gradle', '.idea', '.meccha', 'AppData', 'Library', '$RECYCLE.BIN', 'System Volume Information']);
const WALK_MS = 2500;
const MOST = 2000; // files told of at once
const CROWD = 40; // files in a new folder before the folder is told of instead
const AT_ONCE = 32;

// ── Where a name leads ───────────────────────────────────────────────────

/** Paths as the shell on Windows writes them: /c/Users, /mnt/c/Users, /tmp. */
function fromShell(given, platform = process.platform) {
  if (platform !== 'win32') return given;
  const drive = /^(?:\/mnt)?\/([a-z])(\/.*|$)/i.exec(given);
  if (drive) return `${drive[1].toUpperCase()}:${drive[2].replace(/\//g, '\\') || '\\'}`;
  return /^\/tmp(?=\/|$)/.test(given) ? path.join(os.tmpdir(), given.slice(4)) : given;
}

function placeOf(given, cwd) {
  const name = text(given, 1000);
  // eslint-disable-next-line no-control-regex
  if (!name || /[\u0000-\u001f]/.test(name)) return '';
  const home = app.getPath('home');
  const own = /^~(?=$|[\\/])/.test(name) ? path.join(home, name.slice(1)) : fromShell(name);
  return path.resolve(cwd || home, own);
}

async function statOf(file) {
  if (!file || blockedShare(file)) return null;
  return fs.promises.stat(file).catch(() => null);
}

/** When it came into being. Where the disk does not keep that, when it was last written. */
const bornAt = (stat) => (stat.birthtimeMs > 0 ? stat.birthtimeMs : stat.mtimeMs);
const told = (file, stat) => ({ path: file, kind: stat.isDirectory() ? 'folder' : 'file', size: stat.isDirectory() ? 0 : stat.size, at: stat.mtimeMs, born: bornAt(stat) });

async function inTurns(list, work) {
  const out = [];
  for (let i = 0; i < list.length; i += AT_ONCE) out.push(...(await Promise.all(list.slice(i, i + AT_ONCE).map(work))));
  return out;
}

// ── What came into being ─────────────────────────────────────────────────

const during = (spans, at) => spans.some(([from, to]) => at >= from && at <= to);

/**
 * The files below `root` that were made in one of `spans`, level by level. Only
 * a folder that changed since can hold one, so few files are looked at. A new
 * folder full of them is one row: nobody looks for a file of a package.
 */
async function newIn(root, spans, { ms = WALK_MS } = {}) {
  const first = Math.min(...spans.map(([from]) => from));
  const end = Date.now() + ms;
  const found = [];
  const crowds = new Map(); // the topmost new folder -> how many files in it
  let level = [{ dir: root, fresh: '' }];
  let whole = true;
  while (level.length) {
    const next = [];
    for (let i = 0; i < level.length; i += AT_ONCE) {
      if (Date.now() > end || found.length > MOST * 4) {
        whole = false;
        break;
      }
      await Promise.all(
        level.slice(i, i + AT_ONCE).map(async ({ dir, fresh }) => {
          const [stat, entries] = await Promise.all([fs.promises.stat(dir).catch(() => null), fs.promises.readdir(dir, { withFileTypes: true }).catch(() => [])]);
          if (!stat) return;
          const top = fresh || (dir !== root && during(spans, bornAt(stat)) ? dir : '');
          for (const entry of entries) if (entry.isDirectory() && !THEIRS.has(entry.name)) next.push({ dir: path.join(dir, entry.name), fresh: top });
          if (stat.mtimeMs < first) return;
          const files = entries.filter((entry) => entry.isFile()).slice(0, MOST * 2);
          for (const one of await inTurns(files, async (entry) => {
            const file = path.join(dir, entry.name);
            const its = await fs.promises.stat(file).catch(() => null);
            return its && during(spans, bornAt(its)) ? told(file, its) : null;
          })) {
            if (!one) continue;
            found.push({ ...one, top });
            if (top) crowds.set(top, (crowds.get(top) || 0) + 1);
          }
        })
      );
    }
    if (!whole) break;
    level = next;
  }
  const files = found.filter((f) => !(crowds.get(f.top) > CROWD)).map(({ top, ...file }) => file);
  for (const [dir, count] of crowds) {
    if (count <= CROWD) continue;
    const stat = await fs.promises.stat(dir).catch(() => null);
    if (stat) files.push({ ...told(dir, stat), count });
  }
  return { files, whole };
}

const spansOf = (given) =>
  (Array.isArray(given) ? given : [])
    .slice(-5000)
    .map((s) => (Array.isArray(s) ? [Number(s[0]), Number(s[1])] : []))
    .filter(([from, to]) => from > 0 && to >= from);

/**
 * { cwd, spans, named, kept }: `named` are paths the chat speaks of; those made
 * in a span are told of wherever they lie. `kept` are the ones its own steps
 * wrote: told of as long as they are there.
 */
async function madeFiles({ cwd, spans: given, named, kept }) {
  const spans = spansOf(given);
  const root = typeof cwd === 'string' && isDir(cwd) && !blockedShare(cwd) ? path.resolve(cwd) : '';
  const list = (value, most) => [...new Set((Array.isArray(value) ? value : []).slice(-most).map((name) => placeOf(name, root)).filter(Boolean))];
  const look = (names, keeps) => inTurns(names, async (file) => {
    const stat = await statOf(file);
    return stat && (keeps ? stat.isFile() : stat.isFile() && during(spans, bornAt(stat))) ? told(file, stat) : null;
  });
  const [walked, spoken, written] = await Promise.all([
    root && spans.length ? newIn(root, spans) : { files: [], whole: true },
    spans.length ? look(list(named, 3000), false) : [],
    look(list(kept, 3000), true),
  ]);
  const all = new Map();
  const key = (file) => (process.platform === 'linux' ? file : file.toLowerCase());
  for (const file of [...walked.files, ...spoken, ...written]) if (file && !all.has(key(file.path))) all.set(key(file.path), file);
  const files = [...all.values()].sort((a, b) => b.at - a.at);
  return { ok: true, files: files.slice(0, MOST), whole: walked.whole && files.length <= MOST };
}

// ── What a reply speaks of ───────────────────────────────────────────────

const slashes = (name) => name.replace(/\\/g, '/').replace(/^(?:\.\/)+/, '').toLowerCase();

/**
 * { cwd, names, known }: where each name leads, or null. First as it is
 * written; else the one file that ends so, among those the chat knows
 * (`known`), then in the folder: a reply often names a file without the folder
 * it worked in.
 */
async function findFiles({ cwd, names, known }) {
  const root = typeof cwd === 'string' && isDir(cwd) && !blockedShare(cwd) ? path.resolve(cwd) : '';
  const paths = (Array.isArray(known) ? known : []).filter((p) => typeof p === 'string' && path.isAbsolute(p)).slice(0, 5000);
  let all = null;
  const ending = async (name) => {
    const tail = `/${slashes(name).replace(/\/+$/, '')}`;
    if (tail.length < 4 || tail.includes('/../')) return '';
    const near = paths.filter((p) => slashes(p).endsWith(tail));
    if (near.length) return near[0]; // the newest stands first
    if (!root) return '';
    all = all || (await filesIn(root).catch(() => []));
    const here = all.filter((f) => `/${slashes(f.rel).replace(/\/$/, '')}`.endsWith(tail)).slice(0, 2);
    return here.length === 1 ? path.join(root, here[0].rel.replace(/\/$/, '')) : '';
  };
  const found = {};
  for (const name of [...new Set(Array.isArray(names) ? names : [])].slice(0, 400)) {
    if (typeof name !== 'string' || !name) continue;
    let file = placeOf(name, root);
    let stat = await statOf(file);
    if (!stat && !path.isAbsolute(fromShell(name)) && !name.startsWith('~')) {
      file = await ending(name);
      stat = await statOf(file);
    }
    found[name] = stat ? told(file, stat) : null;
  }
  return { ok: true, found };
}

// ── What is in one ───────────────────────────────────────────────────────

const IMAGE = /\.(png|jpe?g|gif|webp|bmp|avif|svg)$/i;
const MEDIA = { mp4: 'video/mp4', m4v: 'video/mp4', webm: 'video/webm', mov: 'video/mp4', ogv: 'video/ogg', mkv: 'video/x-matroska', mp3: 'audio/mpeg', wav: 'audio/wav', flac: 'audio/flac', ogg: 'audio/ogg', opus: 'audio/ogg', m4a: 'audio/mp4', aac: 'audio/aac' };
const TEXT_MOST = 400000; // bytes shown; the rest is for the person's own program

function asText(bytes) {
  if (bytes[0] === 0xff && bytes[1] === 0xfe) return bytes.toString('utf16le').slice(1);
  if (bytes.subarray(0, 8000).includes(0)) return null;
  const out = bytes.toString('utf8');
  // A picture or a program without a zero in its beginning is not text either.
  const odd = (out.slice(0, 4000).match(/\ufffd/g) || []).length;
  return odd > 20 ? null : out.replace(/^\ufeff/, '');
}

async function readMade({ path: given }) {
  const file = typeof given === 'string' && path.isAbsolute(given) ? path.normalize(given) : '';
  const stat = await statOf(file);
  if (!stat) return { ok: false, gone: true, error: `${path.basename(file) || 'This file'} is no longer there. It may have been moved, renamed or deleted.` };
  const facts = { ok: true, ...told(file, stat), opens: stat.isDirectory() || opensSafely(file) };
  if (!stat.isFile()) return { ...facts, show: 'none' };
  const ext = path.extname(file).slice(1).toLowerCase();
  if (IMAGE.test(file)) return { ...facts, show: 'image' };
  if (MEDIA[ext]) return { ...facts, show: MEDIA[ext].split('/')[0], url: mediaUrl(file, MEDIA[ext]) };
  if (ext === 'pdf') return { ...facts, show: 'pdf', url: mediaUrl(file, 'application/pdf') };
  let handleOf;
  try {
    handleOf = await fs.promises.open(file, 'r');
    const { buffer, bytesRead } = await handleOf.read(Buffer.alloc(Math.min(stat.size, TEXT_MOST)), 0, Math.min(stat.size, TEXT_MOST), 0);
    const words = stat.size ? asText(buffer.subarray(0, bytesRead)) : '';
    return words === null ? { ...facts, show: 'none' } : { ...facts, show: 'text', text: words, cut: stat.size > TEXT_MOST };
  } catch (err) {
    return { ok: false, error: err && (err.code === 'EACCES' || err.code === 'EPERM' || err.code === 'EBUSY') ? 'This file cannot be read: another program has it, or it is protected.' : 'This file could not be read.' };
  } finally {
    if (handleOf) await handleOf.close().catch(() => {});
  }
}

// ── Videos, sound and PDFs ─────────────────────────────────────────────────────
// The page may not read files. A film or a PDF it shows comes through an
// address made for that one file, in pieces, as the player asks for them.

const SCHEME = 'meccha-media';
const played = new Map(); // address -> { file, type }

function mediaUrl(file, type) {
  for (const [id, one] of played) if (one.file === file) return `${SCHEME}://file/${id}`;
  const id = randomUUID();
  played.set(id, { file, type });
  if (played.size > 60) played.delete(played.keys().next().value);
  return `${SCHEME}://file/${id}`;
}

/** 'bytes=5-' of 100 → [5, 99]; null where it asks for nothing that is there. */
function rangeOf(header, size) {
  const m = /^bytes=(\d*)-(\d*)$/.exec(header || '');
  if (!m || (!m[1] && !m[2])) return [0, size - 1];
  const from = m[1] ? Number(m[1]) : Math.max(0, size - Number(m[2]));
  const to = m[1] && m[2] ? Math.min(Number(m[2]), size - 1) : size - 1;
  return from <= to && from < size ? [from, to] : null;
}

async function serve(request) {
  const one = played.get(new URL(request.url).pathname.slice(1));
  const stat = one && (await statOf(one.file));
  if (!stat || !stat.isFile()) return new Response(null, { status: 404 });
  const asked = request.headers.get('range');
  const range = stat.size ? rangeOf(asked, stat.size) : null;
  if (!range) return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${stat.size}` } });
  const [start, end] = range;
  const headers = { 'Content-Type': one.type, 'Content-Length': String(end - start + 1), 'Accept-Ranges': 'bytes', 'Cache-Control': 'no-store' };
  if (asked) headers['Content-Range'] = `bytes ${start}-${end}/${stat.size}`;
  return new Response(Readable.toWeb(fs.createReadStream(one.file, { start, end })), { status: asked ? 206 : 200, headers });
}

/** Has to be said before the app is ready. */
const allowMedia = () => protocol.registerSchemesAsPrivileged([{ scheme: SCHEME, privileges: { standard: true, secure: true, stream: true } }]);

function installMade() {
  protocol.handle(SCHEME, serve);
  handle('files:made', madeFiles);
  handle('files:find', findFiles);
  handle('files:read', readMade);
}

module.exports = { allowMedia, installMade, madeFiles, findFiles, readMade, fromShell, rangeOf, newIn };
