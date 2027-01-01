'use strict';

// Which folders the person trusted. The CLI decides and writes it down in
// trust.json (src/security/trust.rs); here it is only read, before anything
// of the folder's own could be started. A folder without files of Meccha's
// needs no trust in the CLI, but nobody vouched for it either: not trusted.

const path = require('node:path');
const fs = require('node:fs');
const crypto = require('node:crypto');

const { configDir } = require('./paths.js');

const SETTINGS = ['.meccha/settings.json', '.meccha/settings.local.json', '.meccha/mcp.json', '.mcp.json'];

const sameKey = (dir) => (process.platform === 'win32' ? dir.replace(/^\\\\\?\\(?:UNC\\)?/i, '').toLowerCase() : dir);

const logsIn = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir).filter((file) => file.endsWith('.jsonl')).map((file) => path.join(dir, file)) : []);

/** The first line of a file, which may go on for long after it. */
function firstLine(file) {
  const from = fs.openSync(file, 'r');
  try {
    const piece = Buffer.alloc(16384);
    const read = [];
    for (let size; (size = fs.readSync(from, piece)) > 0; ) {
      const end = piece.subarray(0, size).indexOf(10);
      read.push(Buffer.from(piece.subarray(0, end < 0 ? size : end)));
      if (end >= 0) break;
    }
    return Buffer.concat(read).toString('utf8');
  } finally {
    fs.closeSync(from);
  }
}

/** Whether a session says which CLI began it: only those that keep a book do. */
function versioned(log) {
  try {
    const { type, meta } = JSON.parse(firstLine(log));
    return type === 'meta' && !!meta.version;
  } catch {
    return false; // no session
  }
}

/** That the CLI has begun its book of what the person agreed to: its log tells of it, or a session since then is there. */
function begun() {
  if (logsIn(path.join(configDir(), 'audit')).some((log) => fs.readFileSync(log, 'utf8').includes('agreed-began'))) return true;
  const projects = path.join(configDir(), 'projects');
  return fs.existsSync(projects) && fs.readdirSync(projects, { withFileTypes: true }).some((dir) => dir.isDirectory() && logsIn(path.join(projects, dir.name)).some(versioned));
}

/**
 * That the person trusted this folder, and not something else that wrote it
 * down: the CLI's book of what they agreed to (src/security/agreed.rs) knows
 * the entry, under a seal made with this computer's key. Until a book was
 * begun all that is there is theirs; one that is gone knows nothing. Throws
 * where the book or the key cannot be read.
 */
function agreed(folder, entry) {
  const file = path.join(configDir(), 'agreed.json');
  if (!fs.existsSync(file)) return !begun();
  const { place, parts } = JSON.parse(fs.readFileSync(file, 'utf8'));
  if (sameKey(place) !== sameKey(fs.realpathSync.native(configDir()))) return false;
  const files = Object.entries(entry.files || {}).map(([name, hash]) => `${name}\0${hash}`);
  const text = [folder, entry.trustedAt, entry.controlHash, entry.scope, ...files].join('\n');
  const id = `trust:${crypto.createHash('sha256').update(text).digest('hex')}`;
  const mark = parts[id];
  if (!mark || mark.left) return false;
  const key = Buffer.from(fs.readFileSync(path.join(configDir(), 'talk.key'), 'utf8').trim(), 'hex');
  const seal = crypto.createHmac('sha256', key).update(`meccha-agreed-v1\0${place}\0${id}\0${mark.at}\0false`).digest('hex');
  return key.length === 32 && mark.seal === seal;
}

/** Trusted, and its settings are still those the person saw. */
function isTrusted(dir) {
  try {
    const real = fs.realpathSync.native(dir);
    const { folders } = JSON.parse(fs.readFileSync(path.join(configDir(), 'trust.json'), 'utf8'));
    const name = Object.keys(folders || {}).find((key) => sameKey(key) === sameKey(real));
    if (!name || !agreed(name, folders[name])) return false;
    const seen = folders[name].files || {};
    if (SETTINGS.some((file) => !(file in seen) && fs.existsSync(path.join(real, file)))) return false;
    return Object.entries(seen).every(([file, hash]) => {
      if (!/^[0-9a-f]{64}$/.test(hash)) return true; // a picture or a sound of a skill
      return crypto.createHash('sha256').update(fs.readFileSync(path.resolve(real, file))).digest('hex') === hash;
    });
  } catch {
    return false;
  }
}

module.exports = { isTrusted };
