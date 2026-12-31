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

/** That the CLI has begun its book of what the person agreed to. */
function begun() {
  const logs = path.join(configDir(), 'audit');
  if (!fs.existsSync(logs)) return false;
  return fs.readdirSync(logs).some((file) => file.endsWith('.jsonl') && fs.readFileSync(path.join(logs, file), 'utf8').includes('agreed-began'));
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
