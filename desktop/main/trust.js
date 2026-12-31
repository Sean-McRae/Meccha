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

/**
 * That the CLI wrote this entry for the person: its seal, made with this
 * computer's key (src/security/trust.rs, TrustEntry). Before the CLI began to
 * keep what they agreed to there were none.
 */
function genuine(folder, entry) {
  if (!fs.existsSync(path.join(configDir(), 'agreed.json'))) return true;
  const key = Buffer.from(fs.readFileSync(path.join(configDir(), 'talk.key'), 'utf8').trim(), 'hex');
  const files = Object.entries(entry.files || {}).map(([file, hash]) => `${file}\0${hash}`);
  const text = [folder, entry.trustedAt, entry.controlHash, entry.scope, ...files].join('\n');
  const seal = crypto.createHmac('sha256', key).update(`meccha-trust-v1\0${text}`).digest('hex');
  return key.length === 32 && entry.seal === seal;
}

/** Trusted, and its settings are still those the person saw. */
function isTrusted(dir) {
  try {
    const real = fs.realpathSync.native(dir);
    const { folders } = JSON.parse(fs.readFileSync(path.join(configDir(), 'trust.json'), 'utf8'));
    const name = Object.keys(folders || {}).find((key) => sameKey(key) === sameKey(real));
    if (!name || !genuine(name, folders[name])) return false;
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
