'use strict';

// Incognito chats: nothing of them stays on this computer. The program keeps
// whatever it keeps in folders that one process of it owns (src/incognito.rs):
// `meccha __incognito` makes them, says where they are, and removes them when
// its input ends. Every incognito chat has such a process, from its first
// letter until it is closed. It is held by a pipe, so the folders also go when
// this app ends, in whatever way.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const cli = require('./cli.js');
const { text } = require('./ipc.js');

const WAIT = 20000;
const owners = new Map(); // chat -> { proc, made: promise of { env, temp } }
let standIn = null; // tests put their own here

const nameOf = (chat) => (typeof chat === 'string' && /^[\w-]{1,100}$/.test(chat) ? chat : '');

function start() {
  const { file, args } = standIn || { file: cli.binaryToStart(), args: ['__incognito'] };
  return spawn(file, args, { env: cli.childEnv(), stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true, detached: process.platform !== 'win32' });
}

/** The folders of this chat: { env, temp }. env: what its program is started with. Rejects when there are none: then nothing may be started. */
function folders(chat) {
  const name = nameOf(chat);
  if (!name) return Promise.reject(new Error('This chat has no name.'));
  const known = owners.get(name);
  if (known) return known.made;
  const proc = start();
  const owner = { proc };
  owner.made = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('Its own folder could not be made in time.')), WAIT);
    const over = () => {
      clearTimeout(timer);
      // Gone by itself: what it owned goes with it, and the next message asks for new ones.
      if (owners.get(name) === owner) owners.delete(name);
      reject(new Error('Its own folder could not be made.'));
    };
    proc.on('error', over);
    proc.on('exit', over);
    proc.stdin.on('error', () => {});
    cli.eachLine(proc.stdout, (line) => {
      let said = null;
      try {
        said = JSON.parse(line);
      } catch {}
      const env = said && said.env;
      const temp = env && (env.TMPDIR || env.TEMP);
      if (!env || !env.MECCHA_INCOGNITO || !env.MECCHA_CONFIG_DIR || !temp) return reject(new Error(text(said && said.error, 300) || 'Its own folder could not be made.'));
      clearTimeout(timer);
      return resolve({ env, temp });
    });
  });
  owner.made.catch(() => forget(name));
  owners.set(name, owner);
  return owner.made;
}

/** The chat is closed: its folders go. */
function forget(chat) {
  for (const name of [chat, `${chat}-aside`]) {
    const owner = owners.get(name);
    if (!owner) continue;
    owners.delete(name);
    owner.proc.stdin.end();
  }
}

/** A folder for a file that belongs to such a chat before it is sent: a pasted picture, a message in an editor. */
async function folderFor(chat, name) {
  const dir = path.join((await folders(chat)).temp, name);
  await fs.promises.mkdir(dir, { recursive: true, mode: 0o700 });
  return dir;
}

module.exports = { folders, forget, folderFor, known: (chat) => owners.has(nameOf(chat)), useStandIn: (program) => { standIn = program; } };
