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

/** Trusted, and its settings are still those the person saw. */
function isTrusted(dir) {
  try {
    const real = fs.realpathSync.native(dir);
    const { folders } = JSON.parse(fs.readFileSync(path.join(configDir(), 'trust.json'), 'utf8'));
    const name = Object.keys(folders || {}).find((key) => sameKey(key) === sameKey(real));
    if (!name) return false;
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
