'use strict';

// Whether the permission mode "Sandbox" can close commands off here: the same
// three ways as the CLI (src/tools/sandbox.rs), which has none for Windows.

const fs = require('node:fs');
const { execFile } = require('node:child_process');

const succeeds = (cmd, args) => new Promise((resolve) => {
  execFile(cmd, args, { timeout: 2000 }, (err) => resolve(!err));
});

async function find({ platform = process.platform, exists = fs.existsSync, read = (file) => fs.readFileSync(file, 'utf8'), runs = succeeds } = {}) {
  if (platform === 'win32') return false;
  if (platform === 'darwin') return exists('/usr/bin/sandbox-exec');
  if (platform !== 'linux') return false;
  let modules = null;
  try {
    modules = read('/sys/kernel/security/lsm').trim().split(',');
  } catch {}
  if (modules && modules.includes('landlock')) return true;
  // Often installed where the system does not let it work: so it is tried.
  if (await runs('bwrap', ['--ro-bind', '/', '/', '--dev', '/dev', '--', 'true'])) return true;
  return modules ? false : null;
}

let found = null;
/** true, false, or null when it cannot be known without trying it in earnest. */
const sandboxWorks = () => (found = found || find());

module.exports = { sandboxWorks, find };
