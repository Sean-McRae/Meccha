// What Meccha searches for and reads on the web, as the program tells it in
// its `web` lines (docs/LIVE.md). Nothing here touches the page.
//
//   webWith(list, event, more) → the list with what the line says
//   webOf(chat)                → { items, live } of the last reply that has any
//   inFront(items, shown, now) → which of them one looks at
//   pageBlocks(parts)          → the text of a page, in pieces to draw
import { hostOf } from '../activity.js';

const OVER = ['done', 'failed'];
const text = (v) => (typeof v === 'string' ? v : '');
const result = (r) => ({ title: text(r && r.title), url: text(r && r.url), text: text(r && r.text) });
const results = (list) => (Array.isArray(list) ? list.map(result).filter((r) => r.url) : []);

/** A search or a page with the next thing said of it. A line may come late: one that is over stays so. */
export function webWith(list, event, more = {}) {
  const before = list.find((it) => it.id === event.id);
  const it = before
    ? { ...before }
    : { id: event.id, kind: event.kind === 'page' ? 'page' : 'search', query: text(event.query), url: text(event.url), wanted: text(event.wanted), state: '', results: [], places: [], begun: Date.now(), said: 0, ...more };
  it.said += 1;
  it.changed = Date.now();
  if (event.state === 'picture') {
    if (event.path) it.picture = { path: event.path, width: event.width || 0, height: event.height || 0, place: text(event.place) };
  } else if (!OVER.includes(it.state)) it.state = text(event.state);
  if (event.state === 'found') {
    it.results = [...it.results, ...results(event.results)];
    if (event.place && !it.places.includes(event.place)) it.places = [...it.places, event.place];
  } else if (event.state === 'read') Object.assign(it, { title: text(event.title), at: text(event.at), page: text(event.page) });
  // In the end the ones the model was given, in their order.
  else if (OVER.includes(event.state)) {
    if (Array.isArray(event.results)) it.results = results(event.results);
    it.note = text(event.note);
  }
  return before ? list.map((one) => (one === before ? it : one)) : [...list, it];
}

/**
 * What the last reply that was on the web did there, and what helpers sent out
 * before it still do: { items, live }, or null. An item is live while its step
 * runs, that of a helper while the helper does, whatever the reply says.
 */
export function webOf(chat) {
  const messages = (chat && chat.messages) || [];
  const helpers = new Set((((chat && chat.live) || {}).agents || []).filter((a) => a.running).map((a) => a.id));
  let items = [];
  let last = true; // until the last reply with any was there
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const msg = messages[i];
    const running = !msg.done && i === messages.length - 1;
    const of = (list, runs) => (list || []).map((it) => ({ ...it, live: !OVER.includes(it.state) && (it.agentId ? helpers.has(it.agentId) : runs) }));
    const here = [...of(msg.web, running), ...(msg.blocks || []).flatMap((b) => (b.type === 'tool' ? of(b.web, running && b.status === 'running') : []))];
    items = items.concat(last ? here : here.filter((it) => it.live));
    if (here.length) last = false;
    if (!last && !helpers.size) break;
  }
  return items.length ? { items: items.sort((a, b) => a.begun - b.begun), live: items.some((it) => it.live) } : null;
}

/** Changes when something was said of any of them. */
export const webSignature = (web) => (web ? web.items.map((it) => `${it.id}${it.said}${it.live ? '~' : ''}`).join() : '');

export const HOLD = 1600; // ms one stays in front: many pages at once would only flicker

/**
 * The ones to look at, the newest first: what goes on now, and what came in
 * front a moment ago. `shown` is Map id → since when. Where nothing goes on,
 * the last one. { ids, again }: `again` is when to ask next, in ms, or 0.
 */
export function inFront(items, shown, now, many = 1) {
  const here = items.filter((it) => shown.has(it.id));
  const held = here.filter((it) => now - shown.get(it.id) < HOLD);
  const live = items.filter((it) => it.live);
  const wanted = many > 1 ? items.filter((it) => it.live || held.includes(it)) : held.length ? held : live.slice(-1);
  const ids = (wanted.length ? wanted : items.slice(-1)).slice(-many).reverse().map((it) => it.id);
  return { ids, again: held.length ? Math.max(1, Math.min(...held.map((it) => HOLD - (now - shown.get(it.id))))) : 0 };
}

/** The page of a search as Meccha's own browser had it open, as pictures.js knows one. */
export const webPicture = (it, blockId = it.id) => ({ ...it.picture, file: it.picture.path, source: 'browser', pointer: null, click: false, at: it.changed, blockId, words: `Searched for ${it.query} in the browser` });

const bare = (url) => text(url).replace(/#.*$/, '').replace(/\/$/, '');

// The program explains a failure to the model. For people: a word, and a sentence.
const WHY = [
  [/\b(401|403|407|429|451)\b|robot|refused|turned .*away|blocked|person is there/i, 'Blocked', 'The site does not let Meccha read this page.'],
  [/\b(404|410)\b|does not exist/i, 'Not there', 'The site has no page at this address.'],
  [/timed out|too long|slow/i, 'Too slow', 'The site took too long to answer.'],
  [/HTTP 5\d\d/i, 'Site is down', 'The site could not answer.'],
];
/** { word, sentence } for something that failed. */
export function whyFailed(item) {
  const known = item.kind === 'page' && WHY.find(([is]) => is.test(item.note || ''));
  return known ? { word: known[1], sentence: known[2] } : { word: 'Failed', sentence: item.note || (item.kind === 'page' ? 'The page could not be read.' : 'The search failed.') };
}

/** What Meccha did after one failed: the next thing it began, or read, that went well. null when there is none. */
export function wentOn(item, items) {
  const after = items.slice(items.indexOf(item) + 1).filter((it) => it.state !== 'failed' && (it.agentId || '') === (item.agentId || ''));
  return after[0] || items.find((it) => it !== item && it.kind === 'page' && it.page && it.changed >= item.changed && (it.agentId || '') === (item.agentId || '')) || null;
}

/** What the search that found a page said of it. */
export const foundAs = (item, items) => items.flatMap((it) => it.results).find((r) => bare(r.url) === bare(item.url)) || null;

/** What a page is called: by itself, or by the search that found it. */
export const pageTitle = (item, items) => item.title || (foundAs(item, items) || {}).title || '';

/** The addresses that were opened, so that results can say which. */
export const openedOnes = (items) => new Set(items.filter((it) => it.kind === 'page' && it.state !== 'failed').flatMap((it) => [bare(it.url), bare(it.at)]));
export const wasOpened = (opened, url) => opened.has(bare(url));

/** An address as people read it: { host, path }. */
export function address(url) {
  const host = hostOf(url);
  if (!host) return { host: text(url), path: '' };
  let path = text(url).replace(/^[a-z]+:\/\/[^/?#]+/i, '').replace(/^\/$/, '');
  try {
    path = decodeURI(path);
  } catch {
    // Kept as it is written.
  }
  return { host, path };
}

// Marks of Markdown that would only be read as noise. The words stay as they are.
const plain = (words) => words.replace(/!?\[([^\]\n]*)\]\((?:[^()\s]|\([^()\s]*\))*(?: "[^"]*")?\)/g, '$1').replace(/\*\*|`/g, '');

/** Without its first `n` characters. */
function cutFront(spans, n) {
  const out = [];
  for (const span of spans) {
    if (n >= span.text.length) n -= span.text.length;
    else {
      out.push({ ...span, text: span.text.slice(n) });
      n = 0;
    }
  }
  return out;
}

/**
 * The text of a page as headings, paragraphs, points and plain blocks:
 * [{ kind: 'h'|'p'|'li'|'pre', level, mark, spans: [{ text, taken }] }].
 * `parts` is the whole text in order; `taken` says what the model was given.
 */
export function pageBlocks(parts) {
  const lines = [[]];
  for (const part of parts) {
    text(part.text).split('\n').forEach((piece, i) => {
      if (i) lines.push([]);
      if (piece) lines[lines.length - 1].push({ text: piece, taken: !!part.taken });
    });
  }
  const out = [];
  let last = null; // the block the next line may belong to
  let fence = false;
  const into = (kind, spans) => {
    if (last && last.kind === kind) last.spans.push({ text: '\n', taken: last.spans[last.spans.length - 1].taken && !!(spans[0] || {}).taken }, ...spans);
    else out.push((last = { kind, spans: [...spans] }));
  };
  for (const spans of lines) {
    const whole = spans.map((s) => s.text).join('');
    if (/^\s*(```|~~~)/.test(whole)) {
      fence = !fence;
      last = null;
    } else if (fence) into('pre', spans.length ? spans : [{ text: '', taken: false }]);
    else if (!whole.trim()) last = null;
    else if (/^\s*\|/.test(whole)) {
      if (!/^[\s|:-]+$/.test(whole)) into('pre', spans);
    } else {
      const clean = (list) => list.map((s) => ({ ...s, text: plain(s.text) })).filter((s) => s.text);
      const heading = /^\s*(#{1,6})\s+/.exec(whole);
      const point = /^\s*([-*+•]|\d+[.)])\s+/.exec(whole);
      if (heading || point) {
        last = null;
        const rest = clean(cutFront(spans, (heading || point)[0].length));
        if (rest.length) out.push(heading ? { kind: 'h', level: heading[1].length, spans: rest } : { kind: 'li', mark: /\d/.test(point[1]) ? point[1] : '•', spans: rest });
      } else if (!/^\s*([-*_=]\s*){3,}$/.test(whole)) {
        const rest = clean(spans);
        if (rest.length) into('p', rest);
      }
    }
  }
  return out;
}
