'use strict';

// Files and folders for the window: choosing, finding, previewing, opening.

const { app, clipboard, dialog, nativeImage, shell } = require('electron');
const path = require('node:path');
const fs = require('node:fs');

const { isDir } = require('./cli.js');
const { git, gitInfo, findRepo } = require('./git.js');
const { parseRules, ignored } = require('./gitignore.js');
const { otherShare } = require('./shares.js');
const { best } = require('./fuzzy.js');
const { configDir } = require('./paths.js');
const incognito = require('./incognito.js');
const { folders } = require('./store.js');
const { getWindow, handle, text, errorText } = require('./ipc.js');

const IMAGES = { 'image/png': 'png', 'image/jpeg': 'jpg', 'image/gif': 'gif', 'image/webp': 'webp', 'image/bmp': 'bmp' };
const MAX_IMAGE = 50 * 1024 * 1024;

// ── Finding files ──────────────────────────────────────────────────────────

const SKIP = new Set(['node_modules', '.git', '.hg', '.svn', 'target', 'dist', 'build', 'out', '.next', '.nuxt', '.cache', '.venv', 'venv', '__pycache__', '.tox', '.gradle', '.idea', 'vendor', 'coverage', 'AppData', 'Library', '$RECYCLE.BIN']);
const MAX_FILES = 60000;
const WALK_MS = 1500;
const FRESH_MS = 15000;

function readRules(dir) {
  try {
    const file = path.join(dir, '.gitignore');
    const stat = fs.lstatSync(file);
    return stat.isFile() && stat.size < 1e6 ? parseRules(fs.readFileSync(file, 'utf8')) : [];
  } catch {
    return [];
  }
}

/** Without git: level by level, so what is near is found even where the time runs out. */
async function walk(root) {
  const files = [];
  const end = Date.now() + WALK_MS;
  const repo = findRepo(root);
  const top = repo ? repo.folder : root;
  const above = path.relative(top, path.resolve(root)).split(path.sep).filter(Boolean);
  const outer = above.map((_, depth) => ({ depth, rules: readRules(path.join(top, ...above.slice(0, depth))) })).filter((f) => f.rules.length);
  let level = [{ rel: '', rules: outer }];
  while (level.length && files.length < MAX_FILES && Date.now() < end) {
    const next = [];
    for (let i = 0; i < level.length && Date.now() < end && files.length < MAX_FILES; i += 32) {
      const lists = await Promise.all(
        level.slice(i, i + 32).map(async (folder) => {
          try {
            return [folder, await fs.promises.readdir(path.join(root, folder.rel), { withFileTypes: true })];
          } catch {
            return [folder, []];
          }
        })
      );
      for (const [{ rel, rules: inherited }, entries] of lists) {
        const names = [...above, ...rel.split('/').filter(Boolean)];
        const own = entries.some((e) => e.name === '.gitignore') ? readRules(path.join(root, rel)) : [];
        const rules = own.length ? [...inherited, { depth: names.length, rules: own }] : inherited;
        for (const entry of entries) {
          const folder = entry.isDirectory();
          if ((!folder && !entry.isFile()) || (folder && SKIP.has(entry.name)) || (rules.length && ignored(rules, [...names, entry.name], folder))) continue;
          const at = rel ? `${rel}/${entry.name}` : entry.name;
          if (folder) next.push({ rel: at, rules });
          else files.push(at);
        }
      }
    }
    level = next;
  }
  return files;
}

/** Files and the folders they lie in, as { rel, kind }. */
function withFolders(names) {
  const seen = new Set();
  const out = [];
  for (const rel of names) {
    for (let at = rel.lastIndexOf('/'); at > 0; at = rel.lastIndexOf('/', at - 1)) {
      const dir = rel.slice(0, at);
      if (seen.has(dir)) break;
      seen.add(dir);
      out.push({ rel: `${dir}/`, kind: 'folder' });
    }
    out.push({ rel, kind: 'file' });
  }
  return out;
}

async function listFiles(cwd) {
  const names = (out) => out.split('\0').filter(Boolean).slice(0, MAX_FILES);
  // Tracked files come from git's index at once; new ones need a look at the disk.
  const [tracked, fresh] = await Promise.all([git(cwd, ['ls-files', '-z', '--cached']), git(cwd, ['ls-files', '-z', '--others', '--exclude-standard'], 3000)]);
  if (tracked === null) return withFolders(await walk(cwd));
  return withFolders([...new Set([...names(tracked), ...names(fresh || '')])]);
}

const lists = new Map(); // folder -> { at, files, pending }

async function filesIn(cwd) {
  let list = lists.get(cwd);
  if (!list) {
    list = { at: 0, files: null, pending: null };
    lists.set(cwd, list);
    if (lists.size > 8) lists.delete(lists.keys().next().value);
  }
  if (!list.pending && Date.now() - list.at > FRESH_MS) {
    list.pending = listFiles(cwd)
      .then((files) => Object.assign(list, { files, at: Date.now() }))
      .catch(() => {})
      .finally(() => { list.pending = null; });
  }
  // An old list is good enough to answer with while a new one is read.
  if (!list.files) await list.pending;
  return list.files || [];
}

async function searchFiles({ cwd, query, limit }) {
  if (!isDir(cwd)) return { ok: false, error: 'This folder is no longer there.' };
  const files = best(await filesIn(cwd), text(query, 300).trim(), Math.min(200, Math.max(1, Number(limit) || 30)));
  return { ok: true, files: files.map(({ rel, kind }) => ({ rel, kind, path: path.join(cwd, rel) })) };
}

// ── Pictures ───────────────────────────────────────────────────────────────

async function saveImage({ bytes, type, incognito: chat }) {
  const ext = IMAGES[type];
  if (!ext) return { ok: false, error: 'This kind of picture cannot be pasted. Save it as PNG or JPEG and attach the file.' };
  let data = null;
  if (bytes instanceof ArrayBuffer) data = Buffer.from(bytes);
  else if (ArrayBuffer.isView(bytes)) data = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (!data || !data.length) return { ok: false, error: 'The clipboard held an empty picture.' };
  if (data.length > MAX_IMAGE) return { ok: false, error: 'This picture is larger than 50 MB. Attach the file instead.' };
  try {
    const dir = chat ? await incognito.folderFor(chat, 'pasted') : path.join(app.getPath('userData'), 'pasted');
    await fs.promises.mkdir(dir, { recursive: true });
    const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, '').replace('T', '-');
    const file = path.join(dir, `pasted-${stamp}-${Math.random().toString(36).slice(2, 6)}.${ext}`);
    await fs.promises.writeFile(file, data, { mode: 0o600 });
    return { ok: true, path: file, name: `Pasted image.${ext}` };
  } catch (err) {
    return { ok: false, error: `The picture could not be saved: ${errorText(err)}` };
  }
}

const thumbs = new Map(); // `path size mtime` -> dataUrl
const SYSTEM_WAIT = 2000;
let systemDraws = process.platform !== 'linux';

/**
 * The system's own thumbnail, or null. macOS and Windows ask another program
 * for it, and that may never answer: then the app draws them all itself.
 */
async function systemThumbnail(file, wanted) {
  if (!systemDraws) return null;
  let timer;
  const late = new Promise((resolve) => {
    timer = setTimeout(() => {
      systemDraws = false;
      resolve(null);
    }, SYSTEM_WAIT);
  });
  try {
    return await Promise.race([nativeImage.createThumbnailFromPath(file, { width: wanted, height: wanted }).catch(() => null), late]);
  } finally {
    clearTimeout(timer);
  }
}

async function thumbnail({ path: file, size }) {
  const wanted = Math.min(1024, Math.max(16, Math.round(Number(size)) || 96));
  try {
    if (typeof file !== 'string' || !path.isAbsolute(file) || blockedShare(file)) throw new Error('not a picture');
    const stat = await fs.promises.stat(file);
    const ext = path.extname(file).toLowerCase();
    if (!stat.isFile() || !/^\.(png|jpe?g|gif|webp|bmp|ico|svg|avif|heic|tiff?)$/.test(ext)) throw new Error('not a picture');
    const key = `${file} ${wanted} ${stat.mtimeMs}`;
    if (!thumbs.has(key)) {
      let url = '';
      if (['.svg', '.webp', '.gif', '.avif'].includes(ext) && stat.size < 2e6) {
        const mime = ext === '.svg' ? 'svg+xml' : ext.slice(1);
        url = `data:image/${mime};base64,${(await fs.promises.readFile(file)).toString('base64')}`;
      } else {
        // The system's own thumbnails are quickest, where there are any.
        let image = await systemThumbnail(file, wanted);
        if ((!image || image.isEmpty()) && stat.size < MAX_IMAGE) {
          image = nativeImage.createFromPath(file);
          const { width, height } = image.getSize();
          if (Math.max(width, height) > wanted) image = image.resize({ ...(width >= height ? { width: wanted } : { height: wanted }), quality: 'good' });
        }
        if (!image || image.isEmpty()) throw new Error('not a picture');
        url = image.toDataURL();
      }
      thumbs.set(key, url);
      if (thumbs.size > 200) thumbs.delete(thumbs.keys().next().value);
    }
    return { ok: true, dataUrl: thumbs.get(key) };
  } catch {
    return { ok: false, error: 'There is no preview for this file.' };
  }
}

const TYPES = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp', avif: 'image/avif', svg: 'image/svg+xml' };

async function readPicture(file) {
  const type = TYPES[path.extname(String(file)).slice(1).toLowerCase()];
  if (typeof file !== 'string' || !type || !path.isAbsolute(file) || blockedShare(file)) return null;
  const stat = await fs.promises.stat(file).catch(() => null);
  if (!stat || !stat.isFile() || !stat.size || stat.size > MAX_IMAGE) return null;
  return { type, bytes: await fs.promises.readFile(file) };
}

/** A picture as it is. Making it small and drawing it is work for the window's helper threads, not for this one. */
async function picture({ path: file }) {
  const read = await readPicture(file).catch(() => null);
  return read ? { ok: true, ...read } : { ok: false, error: 'This picture is no longer there.' };
}

/** The text Meccha got from a page: a file the program wrote for this window, and nothing else. */
async function webPage({ path: file }) {
  try {
    if (typeof file !== 'string' || !/^web_[\w-]+\.json$/.test(path.basename(file))) throw new Error('no page');
    const real = await fs.promises.realpath(file);
    const inside = path.relative(await fs.promises.realpath(configDir()), real);
    if (inside.startsWith('..') || path.isAbsolute(inside) || path.basename(path.dirname(real)) !== 'views') throw new Error('no page');
    const page = JSON.parse(await fs.promises.readFile(real, 'utf8'));
    return { ok: true, page: { parts: (Array.isArray(page.parts) ? page.parts : []).filter((p) => p && typeof p.text === 'string').map((p) => ({ text: p.text, taken: p.taken === true })) } };
  } catch {
    return { ok: false, error: 'The text of this page is no longer there.' };
  }
}

async function copyPicture({ path: file }, board = clipboard) {
  const read = await readPicture(file).catch(() => null);
  const image = read && nativeImage.createFromBuffer(read.bytes);
  if (!image || image.isEmpty()) return { ok: false, error: 'This kind of picture cannot be copied. Open the file instead.' };
  board.writeImage(image);
  return { ok: true };
}

// ── Opening ────────────────────────────────────────────────────────────────

// Opened in the program the person uses for them. Everything else, above all
// what would run (programs, scripts, shortcuts, documents with macros), is
// shown in its folder instead.
const DOCUMENTS = new Set(
  ('txt md markdown rst log csv tsv json jsonl yaml yml toml ini cfg conf xml css scss less sql diff patch tex srt vtt ' +
    'c h cc cpp hpp cs java kt go rs swift ts tsx jsx vue svelte scala dart zig ' +
    'pdf png jpg jpeg gif webp bmp svg ico tif tiff avif heic psd ai eps ' +
    'docx xlsx pptx odt ods odp rtf epub ics vcf ' +
    'mp3 wav flac ogg m4a mp4 mov webm mkv avi ' +
    'html htm glb gltf obj stl fbx blend zip').split(' ')
);

/** A network share asks its server for a sign-in as soon as it is touched: only those that belong to an open folder. */
function blockedShare(file) {
  return otherShare(file) && !folders().some((folder) => !otherShare(file, folder));
}

const opensSafely = (file) => DOCUMENTS.has(path.extname(file).slice(1).toLowerCase());

/** On a Mac some folders are programs, installers or plug-ins, and opening them runs them. All have an ending. */
const isBundle = (dir, platform = process.platform) => /\.app$/i.test(dir) || (platform === 'darwin' && /[^/]\.[^/.\s]+$/.test(dir));

function whereIs(given, cwd) {
  if (typeof given !== 'string' || !given) return '';
  const home = app.getPath('home');
  if (/^~(?=$|[\\/])/.test(given)) return path.join(home, given.slice(1));
  return path.resolve(isDir(cwd) ? cwd : home, given);
}

async function openFile({ path: given, cwd }) {
  const file = whereIs(given, cwd);
  if (!file || blockedShare(file)) return { ok: false, error: 'This file cannot be opened from here.' };
  let stat;
  let real;
  try {
    real = await fs.promises.realpath(file);
    stat = await fs.promises.stat(real);
  } catch {
    return { ok: false, error: `${path.basename(file)} is no longer there. It may have been moved, renamed or deleted.` };
  }
  if (stat.isDirectory() && !isBundle(real) && !isBundle(file)) {
    const failed = await shell.openPath(real);
    return failed ? { ok: false, error: failed } : { ok: true };
  }
  if (opensSafely(file) && opensSafely(real)) {
    const failed = await shell.openPath(real);
    if (!failed) return { ok: true };
  }
  shell.showItemInFolder(real);
  return { ok: true, shown: true };
}

// ── Dialogs ────────────────────────────────────────────────────────────────

async function pick(options) {
  const win = getWindow();
  if (!win) return [];
  const picked = await dialog.showOpenDialog(win, options);
  return picked.canceled ? [] : picked.filePaths;
}

async function saveText({ text: content, name }) {
  const win = getWindow();
  if (!win) return { ok: false, cancelled: true };
  // Characters no system lets into a file name.
  const clean = text(name, 200).replace(/[<>:"/\\|?*\u0000-\u001f]+/g, ' ').replace(/\s+/g, ' ').trim().replace(/^\.+|[. ]+$/g, '') || 'Chat.md';
  const picked = await dialog.showSaveDialog(win, {
    defaultPath: path.join(app.getPath('documents'), clean),
    filters: /\.md$/i.test(clean) ? [{ name: 'Markdown', extensions: ['md'] }, { name: 'All files', extensions: ['*'] }] : undefined,
  });
  if (picked.canceled || !picked.filePath) return { ok: false, cancelled: true };
  try {
    await fs.promises.writeFile(picked.filePath, String(content == null ? '' : content), 'utf8');
    return { ok: true, path: picked.filePath };
  } catch (err) {
    return { ok: false, error: `The file could not be saved: ${errorText(err)}` };
  }
}

function installFiles({ board = clipboard } = {}) {
  handle('dialog:pickFolder', async () => (await pick({ title: 'Open a folder', properties: ['openDirectory', 'createDirectory'] }))[0] || null);
  handle('dialog:pickFiles', () => pick({ title: 'Attach files', properties: ['openFile', 'multiSelections'] }));
  handle('files:saveImage', saveImage);
  handle('files:saveText', saveText);
  handle('files:search', searchFiles);
  handle('files:thumbnail', thumbnail);
  handle('files:picture', picture);
  handle('files:webPage', webPage);
  handle('files:copyPicture', (payload) => copyPicture(payload, board));
  handle('files:open', openFile);
  handle('app:showItem', ({ value }) => {
    if (typeof value === 'string' && path.isAbsolute(value) && !blockedShare(value) && fs.existsSync(value)) shell.showItemInFolder(path.normalize(value));
    return true;
  });
  handle('git:info', gitInfo);
}

module.exports = { installFiles, blockedShare, filesIn, searchFiles, thumbnail, picture, webPage, copyPicture, openFile, opensSafely, isBundle };
