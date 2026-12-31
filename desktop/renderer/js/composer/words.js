// What the message box works out from text alone: "@" completion, kinds of
// files, limits, greetings. No DOM here, so it is tested with node.

import { isKnownTime } from '../chat-list.js';

export const MAX_FILES = 20;

// An invisible mark that reads left to right. In a line of Arabic or Hebrew
// "@src/a.ts" would otherwise show as "src/a.ts@". It stands in the box only.
const MARK = '\u200e';
const RTL = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/;

const PICTURES = /\.(png|jpe?g|gif|webp|bmp)$/i;

export const nameOf = (path) => String(path || '').split(/[\\/]/).filter(Boolean).pop() || String(path || '');
export const kindOf = (path) => (PICTURES.test(path) ? 'image' : 'file');

/**
 * The "@file" being typed at the cursor, or null: { start, end, query }.
 * An address like a@b is not one; @"names with spaces" are.
 */
export function mentionAt(value, caret) {
  const hit = /(?:^|[\s([{'\u200e])@(?:"([^"\n]*)|([^\s@"\u200e]*))$/.exec(value.slice(0, caret));
  if (!hit) return null;
  const quoted = hit[1] != null;
  const query = quoted ? hit[1] : hit[2];
  const start = caret - query.length - (quoted ? 2 : 1);
  const rest = (quoted ? /^[^"\n]*"?/ : /^[^\s"\u200e]*/).exec(value.slice(caret))[0];
  // In the middle of a longer word the rest belongs to the name, but a quote
  // that is never closed does not swallow the sentence after it.
  const end = quoted && !rest.endsWith('"') ? caret : caret + rest.length;
  return { start, end, query };
}

/** Whether the line that holds position `at` reads from right to left. */
export function isRtl(value, at = 0) {
  const line = value.slice(value.lastIndexOf('\n', at - 1) + 1).split('\n', 1)[0];
  const first = /\p{L}/u.exec(line);
  return !!first && RTL.test(first[0]);
}

/** Whether the "@" at `at` needs the mark in front of it to look right. */
export const wantsMark = (value, at) => value[at - 1] !== MARK && isRtl(value, at);

const tail = (mention) => (/[\p{L}\p{N}]$/u.test(mention) ? '' : MARK);

/** Where marks are missing: before "@", and after a name that ends in a sign ("src/"). */
export function missingMarks(value) {
  const out = [];
  if (!RTL.test(value)) return out;
  for (const hit of value.matchAll(/(^|[\s([{'\u200e])(@(?:"[^"\n]*"|"?[^\s@"\u200e]*))/g)) {
    const at = hit.index + hit[1].length;
    const end = at + hit[2].length;
    if (!isRtl(value, at)) continue;
    if (value[at - 1] !== MARK) out.push(at);
    if (hit[2].length > 1 && tail(hit[2]) && /\s/.test(value[end] || '')) out.push(end);
  }
  return out;
}

/** Text for the box, with those marks. */
export const withMarks = (text) => missingMarks(text).reduceRight((now, at) => now.slice(0, at) + MARK + now.slice(at), text);

/** The text without those marks: this is what is sent. */
export const withoutMarks = (text) => text.replace(/(^|[\s([{'])\u200e+/g, '$1').replace(/(@"[^"\n]*"|@[^\s@"\u200e]+)\u200e/g, '$1');

/** A message in pieces: [{ text, file }], where file is true for "@name". */
export function mentionParts(text) {
  const out = [];
  let from = 0;
  for (const hit of text.matchAll(/(^|[\s([{'])(@(?:"[^"\n]+"|[^\s@"]+))/g)) {
    const at = hit.index + hit[1].length;
    if (at > from) out.push({ text: text.slice(from, at), file: false });
    out.push({ text: hit[2], file: true });
    from = at + hit[2].length;
  }
  if (from < text.length) out.push({ text: text.slice(from), file: false });
  return out;
}

/** Files given as a list or as { attachments }, or null when none were meant. */
export function filesGiven(given) {
  const list = Array.isArray(given) ? given : given && given.attachments;
  if (!Array.isArray(list)) return null;
  return list.filter((f) => f && f.path).map((f) => ({ ...f, name: f.name || nameOf(f.path), kind: f.kind || kindOf(f.path) }));
}

/**
 * A text that comes back from the session, taken apart again: { text, files }.
 * `said` are the messages it may be made of, in their order; the session wrote
 * the files of each as one line of names under its words. Null when anything
 * else is in it: then it stays as it came.
 */
export function takenApart(text, said) {
  let rest = text.trim();
  const words = [];
  const files = [];
  for (const { text: own = '', attachments = [] } of said) {
    const mine = own.trim();
    if (!rest || !rest.startsWith(mine)) break;
    rest = rest.slice(mine.length);
    if (attachments.length) {
      const line = /^\n?[^\n]*/.exec(rest)[0];
      if (!attachments.every((f) => line.includes(nameOf(f.path)))) return null;
      rest = rest.slice(line.length);
    }
    if (rest && !/^\s/.test(rest)) return null;
    rest = rest.trimStart();
    if (mine) words.push(mine);
    files.push(...attachments);
  }
  return rest || !(words.length || files.length) ? null : { text: words.join('\n\n'), files };
}

/** What takes the place of the typed "@que". `mark`: put the mark in front. */
export function mentionText(rel, { folder = false, into = false, after = '', rtl = false, mark = false } = {}) {
  const path = folder && !/[\\/]$/.test(rel) ? `${rel}/` : rel;
  const spaced = /\s/.test(path);
  const front = mark ? MARK : '';
  if (into) return `${front}${spaced ? `@"${path}` : `@${path}`}`; // go on typing inside this folder
  const mention = spaced ? `@"${path}"` : `@${path}`;
  return `${front}${mention}${rtl ? tail(mention) : ''}${/^\s/.test(after) ? '' : ' '}`;
}

/** Take files up to the limit. Returns { files, added, left } (left: how many did not fit). */
export function mergeFiles(have, more, max = MAX_FILES) {
  const files = [...have];
  let left = 0;
  const added = [];
  for (const file of more) {
    if (!file) continue;
    if (file.path && files.some((f) => f.path === file.path)) continue;
    if (files.length >= max) {
      left += 1;
      continue;
    }
    files.push(file);
    added.push(file);
  }
  return { files, added, left };
}

/** Text this long would push what one writes out of sight: it is pasted as a chip. */
export const isLongPaste = (text) => text.length > 4000 || text.split('\n').length > 30;

/** What is written, with the pasted texts under it as they were. */
export const withPastes = (words, files) => [words.trim(), ...files.filter((f) => f.text).map((f) => f.text.trim())].filter(Boolean).join('\n\n');

/** A first name to greet, or '' when the account name is not one ("dev01", "admin"). */
export function firstName(userName) {
  const first = String(userName || '').trim().split(/\s+/)[0] || '';
  if (!/^\p{L}[\p{L}'’-]{1,20}$/u.test(first) || /^(admin|administrator|user|users|root|guest|owner|test|default|pc|me)$/i.test(first)) return '';
  return first === first.toLowerCase() ? first[0].toUpperCase() + first.slice(1) : first;
}

/** One line for the home screen. The same one all morning, another tomorrow. */
export function greeting(date, name = '') {
  const hour = date.getHours();
  const day = Math.floor((date.getTime() - date.getTimezoneOffset() * 60e3) / 864e5);
  const who = name ? `, ${name}` : '';
  const part = hour < 5 ? 'night' : hour < 12 ? 'morning' : hour < 17 ? 'afternoon' : hour < 23 ? 'evening' : 'night';
  const lines = {
    morning: [`Good morning${who}`, `Morning${who}. Where do we start?`, `Good morning${who}`, `What is first today${who}?`],
    afternoon: [`Good afternoon${who}`, `What should we work on${who}?`, `Good afternoon${who}`, `What is next${who}?`],
    evening: [`Good evening${who}`, `What should we work on${who}?`, `Good evening${who}`, `One more thing today${who}?`],
    night: [`Good evening${who}`, `What should we work on${who}?`],
  }[part];
  return lines[day % lines.length];
}

const GOAL = { icon: 'rocket', label: 'Reach a goal', action: 'mission.show' };
const DOCUMENTS = /^(documents|desktop|downloads|pictures|dokumente|schreibtisch|bilder|onedrive)$/i;

/** Starting points that fit the folder: { icon, label, text } to finish and send, or { icon, label, action }. The last is for work of hours. */
export function startingPoints({ path = '', home = '', git = null } = {}) {
  const same = (a, b) => a.replace(/[\\/]+$/, '').toLowerCase() === b.replace(/[\\/]+$/, '').toLowerCase();
  if (git && git.repo) {
    return [
      { icon: 'book-open', label: 'Explain this project', text: 'Explain how this project is put together: the main parts, how they work with each other, and where to start reading.' },
      git.changed
        ? { icon: 'file-diff', label: 'Review my changes', text: 'Review my changes that are not committed yet. Look for bugs, missed cases and anything unclear.' }
        : { icon: 'history', label: 'Catch me up', text: 'Tell me what changed in this repository in the last two weeks, and why.' },
      { icon: 'bug', label: 'Find and fix a bug', text: 'Find a real bug in this project, prove it with a test, then fix it.' },
      GOAL,
    ];
  }
  if ((home && same(path, home)) || DOCUMENTS.test(nameOf(path))) {
    return [
      { icon: 'folder-search', label: 'Tidy this folder', text: 'Look at what is in this folder and suggest a tidy order. Show me the plan before you move anything.' },
      { icon: 'file-text', label: 'Sum up a document', text: 'Sum up this document and list what needs something from me: @' },
      { icon: 'globe', label: 'Research a question', text: 'Research this thoroughly, compare the sources, and write up what you find: ' },
      GOAL,
    ];
  }
  return [
    { icon: 'folder-search', label: 'What is in here?', text: 'Look through this folder and tell me what is in it and what it is for.' },
    { icon: 'globe', label: 'Research a question', text: 'Research this thoroughly, compare the sources, and write up what you find: ' },
    { icon: 'wand-sparkles', label: 'Build something new', text: 'Build this in this folder, and try it out yourself until it works well: ' },
    GOAL,
  ];
}

/** 0:07, 12:40, 1:02:03 */
export function clock(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  const two = (n) => String(n).padStart(2, '0');
  return s >= 3600 ? `${Math.floor(s / 3600)}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`;
}

export function megabytes(bytes) {
  const n = Number(bytes) || 0;
  return n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : `${Math.ceil(n / 1e6)} MB`;
}

/** "about 2 min left", or '' while there is too little to go by. */
export function timeLeft({ done, total, startDone, ms }) {
  const got = done - startDone;
  if (!(ms > 2500) || !(got > 0) || !(total > done)) return '';
  const s = ((total - done) / got) * (ms / 1000);
  if (s < 50) return 'less than a minute left';
  if (s < 5400) return `about ${Math.max(1, Math.round(s / 60))} min left`;
  return `about ${Math.round(s / 3600)} h left`;
}
