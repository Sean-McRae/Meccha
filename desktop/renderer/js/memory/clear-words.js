// What "Clear memory" takes, says and asks for. No page here;
// scripts/memory.test.js checks it. The form of the answers is in docs/LIVE.md
// (`memory_clear`).
//
// The wish: { ticks: Set of kinds, brains: Set of ids or null for all of them,
// here: only the open folder, chat: only the short-term memory of this chat }.

export const KINDS = ['entries', 'notes', 'brains', 'skills', 'short'];
const LONG = ['entries', 'notes', 'brains', 'skills'];
const NAMES = {
  entries: ['entry', 'entries'], notes: ['note', 'notes'], brains: ['brain', 'brains'], skills: ['skill', 'skills'], short: ['short-term entry', 'short-term entries'],
};

export const number = (n) => Number(n || 0).toLocaleString('en-US');
const count = (kind, n) => `${number(n)} ${NAMES[kind][n === 1 ? 0 : 1]}`;
const list = (words) => (words.length > 1 ? `${words.slice(0, -1).join(', ')} and ${words.at(-1)}` : words[0] || '');

export const PARTS = { all: KINDS, long: LONG, short: ['short'], choose: [] };
export const wishOf = (part, { here = false } = {}) => ({ ticks: new Set(PARTS[part]), brains: null, here, chat: false });

const placeOf = (there, wish) => (wish.here ? there.here : there.all) || {};
/** The brains there are to choose from. */
export const brainsOf = (there, here) => (there.brains || []).filter((b) => !here || b.here);

/** How many of a kind there are, whatever is ticked. null: it could not be counted. */
export function has(there, kind, wish) {
  return ((kind === 'short' && wish.chat ? there.chat : placeOf(there, wish)) || {})[kind] ?? null;
}

/** Whether there is any of it. A chat that has noted nothing begins afresh all the same. */
export const some = (there, kind, wish) => has(there, kind, wish) !== 0 || (kind === 'short' && (wish.chat ? !!there.chat : placeOf(there, wish).chats > 0));

/** The number of a row, in words where it needs them. */
export function muchOf(there, kind, wish) {
  const n = has(there, kind, wish);
  if (n === null) return 'Not counted';
  if (kind === 'brains' && wish.brains && wish.ticks.has(kind)) return `${number(takes(there, kind, wish))} of ${number(n)}`;
  if (kind === 'short' && !n && !wish.chat && some(there, kind, wish)) return `${number(placeOf(there, wish).chats)} ${placeOf(there, wish).chats === 1 ? 'chat' : 'chats'}`;
  return number(n);
}

/** How many of a kind would go. */
export function takes(there, kind, wish) {
  if (!wish.ticks.has(kind)) return 0;
  return kind === 'brains' && wish.brains ? brainsOf(there, wish.here).filter((b) => wish.brains.has(b.id)).length : has(there, kind, wish);
}

/** Those of the ticked kinds of which there is something. */
const going = (there, wish) => KINDS.filter((kind) => wish.ticks.has(kind) && (kind === 'brains' ? takes(there, kind, wish) !== 0 : some(there, kind, wish)));
export const nothing = (there, wish) => !going(there, wish).length;

/** all, long or short, when the ticks say just that. */
function partOf(wish) {
  if (wish.brains) return null;
  return ['all', 'long', 'short'].find((part) => PARTS[part].length === wish.ticks.size && PARTS[part].every((kind) => wish.ticks.has(kind)) && !(part === 'all' && wish.chat)) || null;
}

export function buttonOf(there, wish) {
  const part = partOf(wish);
  if (part === 'short') return wish.chat ? 'Clear this chat’s memory' : 'Clear short-term memory';
  if (part) return `${part === 'all' ? 'Clear everything' : 'Clear long-term memory'}${wish.here ? ' in this folder' : ''}`;
  const kinds = there ? going(there, wish) : [];
  if (!kinds.length) return 'Clear';
  if (kinds.length === 1 && takes(there, kinds[0], wish) && kinds[0] !== 'short') return `Clear ${count(kinds[0], takes(there, kinds[0], wish))}`;
  return `Clear ${list(kinds.map((kind) => (kind === 'short' ? (kinds.length === 1 ? 'short-term memory' : 'short-term') : NAMES[kind][1])))}`;
}

export function lineOf(wish) {
  const words = partOf(wish) === 'all' ? ['all'] : KINDS.filter((kind) => wish.ticks.has(kind)).flatMap((kind) => (kind === 'brains' && wish.brains ? [...wish.brains].map((id) => `brain:${id}`) : kind === 'short' && wish.chat ? ['chat'] : [kind]));
  return `/memory clear now ${words.join(' ')}${wish.here ? ' here' : ''}`;
}

/** What is said when it is done. */
export function goneOf(gone) {
  const parts = KINDS.filter((kind) => gone && gone[kind] > 0).map((kind) => count(kind, gone[kind]));
  return parts.length ? `Cleared: ${list(parts)}` : 'There was nothing to clear';
}

/** Sentences and leftovers that concern what is ticked. */
export const concerns = (wish) => (one) => !one.what || wish.ticks.has(one.what);
