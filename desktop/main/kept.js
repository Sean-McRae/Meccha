'use strict';

// What Meccha keeps of a chat on the disk: the pictures it was shown, and the
// chat itself. The program deletes: it knows which pictures a report shows,
// and in which chats something works now. Nothing here deletes unasked.

const fs = require('node:fs');
const path = require('node:path');
const { app } = require('electron');

const cli = require('./cli.js');
const { closed } = require('./chat.js');
const { configDir } = require('./paths.js');
const { handle } = require('./ipc.js');

const LOOK = 60000;
const DELETE = 300000;

const isId = (id) => typeof id === 'string' && /^\w[\w-]*$/.test(id);
const NO_ID = { ok: false, error: 'This chat has no id.' };
const inFolder = (cwd) => ['--cwd', cli.existingDir(cwd)];

/** `old`: a program from before it could do this. */
const outcome = (res) => (res.ok ? { ok: true, ...res.data } : { ok: false, old: res.code === 2, error: res.error });

/** What the pictures of a chat take, or of all chats without an id. */
async function pictures({ id, cwd }) {
  if (id != null && !isId(id)) return NO_ID;
  return outcome(await cli.cliJson(['sessions', 'pictures', ...(id != null ? [id] : []), '--json', ...(id != null ? inFolder(cwd) : [])], LOOK));
}

/** Delete those of all chats. */
const clear = async () => outcome(await cli.cliJson(['sessions', 'pictures', '--delete', '--yes', '--json'], DELETE));

/** The files among these that were pasted into this app, which keeps them itself. */
function pastedHere(list) {
  const dir = path.join(app.getPath('userData'), 'pasted');
  return (Array.isArray(list) ? list : []).filter((file) => typeof file === 'string' && path.dirname(path.resolve(file)) === path.resolve(dir));
}

/**
 * Delete a chat for good. `chat`: its id in this window, where a program may
 * have it open. `told`: they were told that nobody can say whether another
 * window has it open, and want it all the same.
 */
async function deleteChat({ id, cwd, chat, pasted, told }) {
  if (!isId(id)) return NO_ID;
  if (typeof chat === 'string') await closed(chat);
  const done = outcome(await cli.cliJson(['sessions', 'delete', id, '--yes', ...(told === true ? ['--closed'] : []), '--json', ...inFolder(cwd)], DELETE));
  if (done.ok) for (const file of pastedHere(pasted)) await fs.promises.rm(file, { force: true }).catch(() => {});
  return done;
}

/** What all pictures take, and the room on their disk. */
async function room() {
  const [sum, disk] = await Promise.all([pictures({}), fs.promises.statfs(configDir()).catch(() => null)]);
  return sum.ok && disk ? { ...sum, free: disk.bavail * disk.bsize, size: disk.blocks * disk.bsize } : sum;
}

function installKept() {
  handle('kept:pictures', pictures);
  handle('kept:clear', clear);
  handle('kept:deleteChat', deleteChat);
  handle('kept:room', room);
}

module.exports = { installKept, pictures, clear, deleteChat, room };
