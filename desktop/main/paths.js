'use strict';

const { app } = require('electron');
const path = require('node:path');

/** Where the CLI keeps its files (crates/browser/src/host.rs: config_dir). */
function configDir() {
  const custom = process.env.MECCHA_CONFIG_DIR;
  return custom && custom.trim() ? path.resolve(custom) : path.join(app.getPath('appData'), 'meccha');
}

module.exports = { configDir };
