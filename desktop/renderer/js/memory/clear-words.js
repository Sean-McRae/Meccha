// What "Clear memory" says and asks for. No page here; scripts/memory.test.js
// checks it. The form of the answers is in docs/LIVE.md (`memory_clear`).

const PARTS = [['entries', 'entry', 'entries'], ['notes', 'note', 'notes'], ['brains', 'brain', 'brains'], ['skills', 'skill Meccha wrote', 'skills Meccha wrote']];
const number = (n) => Number(n || 0).toLocaleString('en-US');
const count = (n, one, many) => `${number(n)} ${n === 1 ? one : many}`;
const list = (words) => (words.length > 1 ? `${words.slice(0, -1).join(', ')} and ${words.at(-1)}` : words[0] || '');

/** "214 entries, 41 notes and 3 brains"; nothing at all is ''. */
export const amount = (part, { skills = true } = {}) => list(PARTS.filter(([key]) => part && part[key] > 0 && (skills || key !== 'skills')).map(([key, one, many]) => count(part[key], one, many)));

const both = (a, b) => Object.fromEntries(PARTS.map(([key]) => [key, ((a || {})[key] || 0) + ((b || {})[key] || 0)]));

/** What a choice { what: all|long|short|chat, skills } would take: null where the program could not count it. */
export function takes(there, { what, skills }) {
  const part = { all: there.short && both(there.long, there.short), long: there.long, short: there.short, chat: there.chat }[what];
  return part ? { ...part, skills: skills ? part.skills || 0 : 0 } : null;
}

export const lineOf = ({ what, skills }) => `/memory clear now ${what}${skills || !withSkills(what) ? '' : ' keep-skills'}`;
export const withSkills = (what) => what === 'all' || what === 'long';
export const buttonOf = (what) => ({ all: 'Clear everything', long: 'Clear long-term memory', short: 'Clear short-term memory', chat: 'Clear this chat’s memory' })[what];

/** How much a row stands for, in a line of its own. */
export function muchOf(there, what, skills = true) {
  const part = takes(there, { what, skills });
  if (!part) return 'How much there is could not be counted.';
  const words = amount(part);
  if (!words) return 'Nothing there now.';
  if (what === 'long' && there.folders > 1) return `${words}, from ${number(there.folders)} folders.`;
  if (what === 'short' && there.short.chats > 0) return `${words}, in ${count(there.short.chats, 'chat', 'chats')}.`;
  return `${words}.`;
}

/** What is said when it is done. */
export const goneOf = (gone) => (amount(gone) ? `Cleared: ${amount(gone)}` : 'There was nothing to clear');
