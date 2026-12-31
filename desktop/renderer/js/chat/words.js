// What agents at work on the same request write to each other, as the program
// tells it in its `word` lines (docs/LIVE.md). It stays with the reply it was
// said in. Nothing here touches the page.
//
//   withWord(chat, msg, event) → whether there is something new
//   wordsOf(chat)              → all of it, in the order it was said
//   wordsSum(words)            → how many between whom, in words
//   peopleOf(words)            → who wrote or was written to, in the order of their names
import { count } from '../activity.js';

const text = (v) => (typeof v === 'string' ? v : '');
const MAIN = 'main';

/** `key` is one for all the chat: the session itself has no id among its helpers. */
const person = (p) => ({ key: text(p && p.agent_id) || MAIN, id: text(p && p.agent_id), name: text(p && p.name) || MAIN, title: (p && p.agent_id ? text(p.what) || 'Helper' : 'Meccha') });

export function withWord(chat, msg, event) {
  if (!event.id) return false;
  if (event.unread_by) {
    const word = wordsOf(chat).find((w) => w.id === event.id);
    if (word) word.unread = [...(word.unread || []), person(event.unread_by)];
    return !!word;
  }
  if (!msg || !text(event.text).trim()) return false;
  const to = (Array.isArray(event.to) ? event.to : []).map(person);
  msg.words = [...(msg.words || []), { id: event.id, from: person(event.from), to, all: !!event.all, first: !!event.first, text: event.text, at: Date.now() }];
  return true;
}

export const wordsOf = (chat) => ((chat && chat.messages) || []).flatMap((m) => m.words || []);

export function peopleOf(words) {
  const all = new Map();
  for (const word of words) for (const p of [word.from, ...word.to]) if (!all.has(p.key)) all.set(p.key, p);
  const place = (p) => (p.key === MAIN ? 0 : Number(p.name.replace(/\D/g, '')) || Infinity);
  return [...all.values()].sort((a, b) => place(a) - place(b));
}

/** "14 messages between Meccha and 3 helpers" */
export function wordsSum(words) {
  const people = peopleOf(words);
  const helpers = people.filter((p) => p.id).length;
  return `${count(words.length, 'message')} between ${helpers < people.length ? 'Meccha and ' : ''}${count(helpers, 'helper')}`;
}

/** What one of them wrote or was written; all of it without a key. */
export const wordsWith = (words, key) => (key ? words.filter((w) => w.from.key === key || w.to.some((p) => p.key === key)) : words);

/** Whether `line` only says once more what stands among the words of a reply. */
export const isWordLine = (msg, line) => (msg.words || []).some((w) => line.endsWith(` ▸ ${w.text.trim()}`));
