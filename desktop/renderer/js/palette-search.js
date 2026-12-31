// Finding things by a few typed letters. No page, no state: palette.js gives
// it the lists, scripts/palette-search.test.js checks and times it.

// One character in, one out, so a place in the folded text is the same place
// in the original and matches can be marked.
const foldChar = (c) => {
  const base = c.normalize('NFD')[0];
  return base.toLowerCase().length === 1 ? base : c;
};
export const fold = (text) => String(text || '').replace(/[^\x00-\x7f]/g, foldChar).toLowerCase();

export const words = (query) => fold(query).split(/\s+/).filter(Boolean);

const isStart = (text, i) => i === 0 || /[\s\-_/\\.,:;()[\]'"#@]/.test(text[i - 1]);

/** One word in one text: { score, ranges } or null. */
function matchWord(word, text) {
  let at = text.indexOf(word);
  if (at >= 0) {
    // The start of a word beats the middle of one.
    let best = at;
    for (let i = at; i >= 0; i = text.indexOf(word, i + 1)) {
      if (isStart(text, i)) {
        best = i;
        break;
      }
    }
    at = best;
    const whole = at + word.length === text.length || isStart(text, at + word.length + 1);
    return { score: (isStart(text, at) ? 100 : 55) + (at === 0 ? 25 : 0) + (whole ? 12 : 0) - Math.min(at, 40) * 0.2, ranges: [[at, at + word.length]] };
  }
  if (word.length < 2) return null;
  // Letters in order: "nrn" finds "nightly run". Each run of letters has to
  // begin a word or go on from the letter before, or everything would match.
  const ranges = [];
  let from = 0;
  let gaps = 0;
  for (let w = 0; w < word.length; ) {
    let i = from;
    while (i < text.length && !(text[i] === word[w] && (isStart(text, i) || (ranges.length && ranges[ranges.length - 1][1] === i)))) i += 1;
    if (i >= text.length) return null;
    let end = i;
    while (w < word.length && end < text.length && text[end] === word[w]) {
      end += 1;
      w += 1;
    }
    if (ranges.length && ranges[ranges.length - 1][1] === i) ranges[ranges.length - 1][1] = end;
    else {
      if (ranges.length) gaps += 1;
      ranges.push([i, end]);
    }
    from = end;
  }
  return { score: 34 - gaps * 5 - ranges[0][0] * 0.1, ranges };
}

/** Every typed word has to be found. → { score, ranges } or null. */
export function matchTitle(query, title) {
  const wanted = Array.isArray(query) ? query : words(query);
  if (!wanted.length) return { score: 0, ranges: [] };
  const text = fold(title);
  let score = 0;
  const ranges = [];
  for (const word of wanted) {
    const hit = matchWord(word, text);
    if (!hit) return null;
    score += hit.score;
    ranges.push(...hit.ranges);
  }
  score /= wanted.length;
  if (wanted.length > 1 && text.includes(wanted.join(' '))) score += 20;
  score -= Math.min(text.length, 80) * 0.05; // the shorter of two is the closer one
  return { score, ranges: joinRanges(ranges) };
}

export function joinRanges(ranges) {
  const out = [];
  for (const [a, b] of [...ranges].sort((x, y) => x[0] - y[0])) {
    const last = out[out.length - 1];
    if (last && a <= last[1]) last[1] = Math.max(last[1], b);
    else out.push([a, b]);
  }
  return out;
}

/** 'abc' with [[1, 2]] → [['a', false], ['b', true], ['c', false]] */
export function pieces(text, ranges) {
  const out = [];
  let at = 0;
  for (const [a, b] of ranges) {
    if (a > at) out.push([text.slice(at, a), false]);
    out.push([text.slice(a, b), true]);
    at = b;
  }
  if (at < text.length) out.push([text.slice(at), false]);
  return out;
}

/** Best first; the newer of two equal ones. `items` have title and maybe at. */
export function rank(query, items, { limit = Infinity, now = Date.now() } = {}) {
  const wanted = words(query);
  const found = [];
  for (const item of items) {
    // Its title first; else what people call it.
    const named = item.words && matchTitle(wanted, item.words);
    const hit = matchTitle(wanted, item.title) || (named && named.score > 60 ? { score: named.score * 0.5, ranges: [] } : null);
    if (!hit) continue;
    const days = item.at ? Math.max(0, now - item.at) / 864e5 : 0;
    found.push({ item, ranges: hit.ranges, score: hit.score + (item.at ? 14 / (1 + days / 3) : 0) + (item.boost || 0) });
  }
  return found.sort((a, b) => b.score - a.score || (b.item.at || 0) - (a.item.at || 0)).slice(0, limit);
}

// ── What was said in the chats ───────────────────────────────────────────

/** The words of a message a person would look for: not thinking, not output. */
export function messageText(msg) {
  if (!msg) return '';
  if (msg.role === 'user') return msg.text || '';
  return (msg.blocks || []).filter((b) => b.type === 'text' && b.text).map((b) => b.text).join('\n');
}

/**
 * Folded text of every chat, kept until the chat changes. update() is cheap
 * for what it has seen; search() goes through hundreds of chats in a few ms.
 */
export function createContentIndex() {
  const kept = new Map(); // chat id → { stamp, texts: [{ at, raw, folded }] }
  const stampOf = (chat) => `${chat.updatedAt}:${chat.messages.length}`;
  const read = (chat) => {
    const stamp = stampOf(chat);
    const old = kept.get(chat.id);
    if (old && old.stamp === stamp) return old;
    const texts = [];
    for (const msg of chat.messages) {
      const raw = messageText(msg);
      if (raw) texts.push({ raw, folded: fold(raw) });
    }
    const entry = { stamp, texts };
    kept.set(chat.id, entry);
    return entry;
  };
  return {
    /** Read chats until `ms` have passed. True when all are read. */
    fill(chats, ms = 8) {
      const end = performance.now() + ms;
      for (const chat of chats) {
        const old = kept.get(chat.id);
        if (old && old.stamp === stampOf(chat)) continue;
        read(chat);
        if (performance.now() > end) return false;
      }
      return true;
    },
    /** [{ chat, snippet, ranges }], the phrase as typed first, then newest. */
    search(query, chats, { limit = 8, skip = new Set() } = {}) {
      const wanted = words(query);
      const phrase = wanted.join(' ');
      if (phrase.length < 2) return [];
      const found = [];
      for (const chat of chats) {
        if (skip.has(chat.id)) continue;
        let hit = null;
        for (const text of read(chat).texts) {
          const at = text.folded.indexOf(phrase);
          if (at >= 0) {
            hit = { text, at, whole: true };
            break;
          }
          if (!hit && wanted.length > 1 && wanted.every((w) => text.folded.includes(w))) hit = { text, at: text.folded.indexOf(wanted[0]), whole: false };
        }
        if (hit) found.push({ chat, ...hit });
      }
      found.sort((a, b) => b.whole - a.whole || (b.chat.updatedAt || 0) - (a.chat.updatedAt || 0));
      return found.slice(0, limit).map(({ chat, text, at }) => ({ chat, ...snippet(text.raw, at, wanted) }));
    },
  };
}

/** One line around a hit, without Markdown's marks, and where to mark it. */
export function snippet(raw, at, wanted, before = 32, after = 150) {
  const clean = (s) => s.replace(/```\w*/g, ' ').replace(/[*`#|>]+/g, '').replace(/\s+/g, ' ');
  let start = Math.max(0, at - before);
  if (start > 0) {
    const space = raw.slice(start, at).search(/\s/);
    if (space >= 0) start += space;
  }
  let head = clean(raw.slice(start, at)).trimStart();
  if (start > 0 && head) head = `…${head}`;
  const tail = clean(raw.slice(at, at + after));
  const text = `${head}${head ? tail : tail.trimStart()}`.trimEnd();
  const folded = fold(text);
  const ranges = [];
  const phrase = wanted.join(' ');
  const whole = folded.indexOf(phrase, Math.max(0, head.length - 1));
  if (whole >= 0) ranges.push([whole, whole + phrase.length]);
  else {
    for (const w of wanted) {
      const i = folded.indexOf(w, Math.max(0, head.length - 1));
      if (i >= 0) ranges.push([i, i + w.length]);
    }
  }
  return { snippet: text, ranges: joinRanges(ranges) };
}
