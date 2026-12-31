'use strict';

// Measured in the real page: what a yes would do is in sight before the
// answers, for every kind of ask with the longest texts (scenes/ask-sight.js).

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const blind = process.platform === 'linux' && !process.env.DISPLAY && 'no screen here';

test('what will happen is in sight before the answers, in every window', { skip: blind, timeout: 180000 }, () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-sight-'));
  const run = spawnSync(require('electron'), [...(process.platform === 'linux' ? ['--no-sandbox'] : []), path.join(__dirname, 'shots.js'), '--only=ask-in-sight', '--theme=light', `--out=${out}`], { encoding: 'utf8', env: { ...process.env, ELECTRON_RUN_AS_NODE: undefined } });
  fs.rmSync(out, { recursive: true, force: true });
  assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`);
});
