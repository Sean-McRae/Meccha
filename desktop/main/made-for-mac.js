'use strict';

// What the built app says of itself to macOS, which shows it when it asks the
// person. Without these words macOS ends the app at its first use of a
// microphone or a camera. The playtest checks it, and so does a release, which has none:
//
//   node main/made-for-mac.js dist/mac/Meccha.app

const { execFileSync } = require('node:child_process');
const path = require('node:path');

const read = (file) => JSON.parse(execFileSync('plutil', ['-convert', 'json', '-o', '-', file], { encoding: 'utf8' }));

/** check(name, ok, what it says) for every word the app has to bring. */
function madeForMac(bundle, check, plist = read) {
  const said = plist(path.join(bundle, 'Contents', 'Info.plist'));
  // The packed app has no build section of its own to compare with.
  const wanted = require('../package.json').build?.mac.extendInfo || { NSMicrophoneUsageDescription: 'Meccha ', NSAudioCaptureUsageDescription: 'Meccha ', NSCameraUsageDescription: 'Meccha ' };
  for (const [name, words] of Object.entries(wanted)) check(`the app has its ${name}`, String(said[name]).startsWith(words), said[name]);
}

module.exports = { madeForMac };

if (require.main === module) {
  let failed = 0;
  madeForMac(process.argv[2], (name, ok, said) => {
    console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}: ${said}`);
    if (!ok) failed += 1;
  });
  process.exit(failed ? 1 : 0);
}
