// What agents at work on the same request write to each other. The program
// tells it in its `word` lines, live and read back from its files
// (docs/LIVE.md), and names an agent by its id; what it is called here comes
// from the helpers the chat lists, and from nowhere else. Nothing here touches
// the page.
//
//   withWord(chat, event) → whether there is something new
//   wordsOf(chat)         → all of it, in the order it was said
//   wordsIn(chat, msg)    → what was said while that reply was written
//   wordsSum(words)       → how many between whom, in words
//   whoIs(chat, key)      → { key, id, title }
//   takeWords(text, at)   → { words: the steps that read a message, rest }
//   nameWords(chat, msg)  → the steps of a reply say who wrote to whom
import { count } from '../activity.js';

const MAIN = 'main'; // the session itself has no id among its helpers
const text = (v) => (typeof v === 'string' ? v : '');
const keys = (ids) => (Array.isArray(ids) ? ids : []).map((id) => text(id) || MAIN);
const flat = (words) => text(words).replace(/\s+/g, ' ').trim();

export const wordsOf = (chat) => (chat && (chat.parent || chat).words) || [];

export function withWord(chat, event) {
  if (!event || !event.id) return false;
  const words = wordsOf(chat);
  const from = text(event.from) || MAIN;
  const had = words.find((w) => w.id === event.id && w.from === from);
  const unread = keys(event.unread_by);
  if (had) {
    const more = unread.filter((key) => !had.unread.includes(key));
    had.unread.push(...more);
    return more.length > 0;
  }
  if (!text(event.text).trim()) return false;
  const word = { id: event.id, key: `${from} ${event.id}`, from, to: keys(event.to), all: !!event.all, first: !!event.first, text: event.text, unread, at: Date.parse(event.at || '') || Date.now() };
  const place = words.findLastIndex((w) => w.at <= word.at) + 1;
  chat.words = words.toSpliced(place, 0, word);
  return true;
}

export function wordsIn(chat, msg) {
  const words = wordsOf(chat);
  if (!words.length || chat.parent || !msg.startedAt) return [];
  const replies = chat.messages.filter((m) => m.role === 'assistant' && m.startedAt);
  const at = replies.indexOf(msg);
  const from = at > 0 ? msg.startedAt : 0;
  const to = at < replies.length - 1 ? replies[at + 1].startedAt : Infinity;
  return words.filter((w) => w.at >= from && w.at < to);
}

// ── Who ──────────────────────────────────────────────────────────────────

const agentsOf = (chat) => (((chat && (chat.parent || chat)) || {}).live || {}).agents || [];
const numbered = (name) => text(name).replace(/^h(?=\d+$)/, 'helper ');

/** A helper is what it does; its number only where another one does the same. */
function titleOf(chat, agent) {
  if (!agent) return 'A helper';
  const { description: does, called } = agent;
  if (!does) return numbered(called) || 'A helper';
  return called && agentsOf(chat).some((a) => a !== agent && a.description === does) ? `${does} (${numbered(called)})` : does;
}

export function whoIs(chat, key) {
  if (key === MAIN) return { key, id: '', title: 'Meccha' };
  return { key, id: key, title: titleOf(chat, agentsOf(chat).find((a) => a.id === key)) };
}

/** Who wrote or was written to: Meccha first, then as the chat lists them. */
export function peopleOf(chat, words) {
  const all = new Set(words.flatMap((w) => [w.from, ...w.to]));
  const place = (key) => (key === MAIN ? -1 : agentsOf(chat).findIndex((a) => a.id === key));
  return [...all].sort((a, b) => place(a) - place(b)).map((key) => whoIs(chat, key));
}

/** "14 messages between Meccha and 3 helpers" */
export function wordsSum(words) {
  const all = new Set(words.flatMap((w) => [w.from, ...w.to]));
  const helpers = all.size - (all.has(MAIN) ? 1 : 0);
  return `${count(words.length, 'message')} between ${all.has(MAIN) ? 'Meccha and ' : ''}${count(helpers, 'helper')}`;
}

/** What one of them wrote or was written; all of it without a key. */
export const wordsWith = (words, key) => (key ? words.filter((w) => w.from === key || w.to.includes(key)) : words);

// ── In a session ─────────────────────────────────────────────────────────
// There the words that come in stand among what Meccha adds for the model, and
// those that go out are calls of a tool. The agents know each other as `h2`.

const LABEL = 'main|h\\d+';
const FROM = new RegExp(`^(${LABEL})(?: «([^»]*)»)?$`);
const NOTICE = new RegExp(`^(${LABEL})(?: «([^»]*)»)? ▸ `);
// A report may quote anything: what stands in one was not written to anybody.
const PIECE = /(?:^|\n\n)(?:<agent-report [\s\S]*?\n<\/agent-report>|<agent-word from="([^"]*)"([^>]*)>\n([\s\S]*?)\n<\/agent-word>)(?=\n\n|\s*$)/g;

export function takeWords(said, at) {
  const words = [];
  if (!text(said).includes('<agent-word')) return { words, rest: text(said) };
  const rest = said.replace(PIECE, (all, from, more, its) => {
    const [, name, what = ''] = FROM.exec(from || '') || [];
    if (!name) return all;
    words.push({ type: 'word', status: 'ok', name, what, text: its.replace(/<\\(\/?agent-word)/g, '<$1'), outside: /what a page said/.test(more), ...(at ? { at } : {}) });
    return '';
  });
  return { words, rest: rest.trim() };
}

/** Who wrote, when a line only says that somebody did; empty for any other line. */
export function writerIn(chat, line) {
  const [, name, what] = NOTICE.exec(line) || [];
  return name ? called(chat, name, what) : '';
}

const quoted = (title) => (title === 'Meccha' || /^(A )?helper\b/.test(title) ? title : `“${title}”`);
const list = (all) => (all.length > 1 ? `${all.slice(0, -1).join(', ')} and ${all.at(-1)}` : all[0] || '');

/** Whom the agents call so. A session that is opened again counts from h1 once more: then the work tells which. */
function called(chat, name, what = '') {
  if (name === MAIN) return 'Meccha';
  const same = agentsOf(chat).filter((a) => a.called === name);
  const agent = what ? same.find((a) => flat(a.description).replace(/["<>]/g, "'") === what) : same.at(-1);
  return quoted(agent ? titleOf(chat, agent) : what || numbered(name));
}

/** Whom a call names, when the program did not tell whom it reached. */
function named(chat, to) {
  if (/^@?(all|everyone)$/i.test(to)) return 'everyone';
  if (/^@?(lead|parent)$/i.test(to)) return 'whoever started it';
  return list(to.split(',').map((one) => one.trim().replace(/^@/, '')).filter(Boolean).map((one) => (new RegExp(`^(${LABEL})$`, 'i').test(one) ? called(chat, one.toLowerCase()) : `“${one}”`))) || 'another helper';
}

/** What became of words that went out, where there is something to say. */
function became(chat, block, word) {
  const { input, status } = block;
  const result = text(block.result);
  const gone = [...result.matchAll(/^(h\d+)(?: «([^»]*)»)? has ended/gm)].map(([, name, what]) => called(chat, name, what));
  gone.push(...((word && word.unread) || []).map((key) => quoted(whoIs(chat, key).title)));
  if (gone.length) return `${list(gone)} ended before reading this`;
  if (input.answer && status === 'running') return 'Waiting for the answer';
  if (input.answer && /^No answer|without an answer/m.test(result)) return 'No answer came';
  return input.first ? FIRST_VIEW : '';
}
export const FIRST_VIEW = 'First view, written before reading what the others think';

const isSent = (block) => block.type === 'tool' && block.name === 'Tell' && !!block.input;

/** `who` and `note` of the steps in which somebody writes or reads. Asked whenever a reply is drawn. */
export function nameWords(chat, msg) {
  for (const block of msg.blocks || []) {
    if (block.type === 'word') {
      block.who = called(chat, block.name, block.what);
      block.note = block.outside ? 'It had read pages from the web' : '';
    } else if (isSent(block)) {
      const word = wordsOf(chat).find((w) => w.id === block.id && w.from === (chat.helper || MAIN));
      block.who = !word ? named(chat, text(block.input.to).trim()) : word.all ? 'everyone' : list(word.to.map((key) => quoted(whoIs(chat, key).title)));
      block.note = became(chat, block, word);
    }
  }
}

/** Such a step in words: { who, text, note }; null for any other, and for one that reached nobody. */
export function wordLine(block) {
  if (block.type === 'word') return { who: `From ${block.who || block.what || numbered(block.name)}`, text: block.text, note: block.note || '' };
  if (!isSent(block) || /^(error|denied)$/.test(block.status)) return null;
  return { who: `To ${block.who || text(block.input.to)}`, text: text(block.input.text || block.input.message).trim(), note: block.note || '' };
}
