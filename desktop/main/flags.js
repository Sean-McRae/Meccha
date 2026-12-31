'use strict';

// What this start was asked for on the command line.

const value = (name) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : null;
};

/** The folder the playtest writes its pictures and report to, or null. */
const playtestDir = value('playtest') || (process.argv.includes('--playtest') ? 'playtest-out' : null) || process.env.MECCHA_DESKTOP_PLAYTEST || null;

/** `--real-model`: the playtest talks to the configured model, not to its own small server. */
const realModel = process.argv.includes('--real-model');

/** `--part=talk|walk|measure|long`: one part of the playtest instead of all of it; `first`, the first start, `memory`, with a memory of its own, and `voice`, on a machine with a made-up microphone, are only run by their names. */
const playtestPart = value('part');

module.exports = { playtestDir, realModel, playtestPart };
