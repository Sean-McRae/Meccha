// The commands of the session on screen: every one it knows, the
// person's own and the skills. What is known is shown at once and read again
// behind it; Meccha says itself when a skill came or went.
import { state, currentChat, prefs, setPref } from '../state.js';
import { emit, on } from '../bus.js';
import * as engine from '../chat/engine.js';
import { commandList } from './lines.js';

const FRESH = 1500; // one list for the keys of one word
const known = new Map(); // folder → { list, at, loading }

const folderNow = () => (currentChat() || {}).workspace || state.activeWorkspace;

/** The person's own order of commands, the latest first. */
export const usedCommands = () => prefs().commandsUsed || [];
export const countUse = (name) => setPref('commandsUsed', [name, ...usedCommands().filter((n) => n !== name)].slice(0, 6));

/** The list as far as it is known, or null. */
export const knownCommands = (cwd = folderNow()) => (known.get(cwd) || {}).list || null;

export function setCommands(data, cwd = folderNow()) {
  known.set(cwd, { list: commandList(data), at: Date.now() });
  emit('commands', cwd);
}

/** → { ok, list, error }. Gives what it has at once and reads again behind it. */
export function loadCommands(cwd = folderNow()) {
  const had = known.get(cwd) || {};
  const have = () => Promise.resolve({ ok: true, list: had.list });
  if (had.list && Date.now() - had.at < FRESH) return have();
  if (!had.loading) {
    had.loading = (async () => {
      let res;
      try {
        res = await engine.get((currentChat() || {}).id || null, 'commands', { cwd });
      } catch (err) {
        res = { ok: false, error: String((err && err.message) || err) };
      }
      had.loading = null;
      if (res && res.ok) setCommands(res.data, cwd);
      const list = knownCommands(cwd);
      return list ? { ok: true, list } : { ok: false, list: [], error: (res && res.error) || '' };
    })();
    known.set(cwd, had);
  }
  return had.list ? have() : had.loading;
}

// A skill, a command or a plugin came or went, in this folder or in all of them.
on('abilities', (cwd) => {
  for (const [folder, had] of known) if (!cwd || folder === cwd) had.at = 0;
  const now = folderNow();
  if ((!cwd || cwd === now) && known.has(now)) loadCommands(now);
});
