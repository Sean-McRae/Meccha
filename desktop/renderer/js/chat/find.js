// Find in the conversation. What is on the page is searched as it reads, and
// marked with the CSS Custom Highlight API, so that nothing in it is rewritten.
// Each message keeps its own text and matches; only one that changed is read
// again, and of one far off the screen the message is read, not the page. Closed steps are not matches, because nobody can see them there: the
// bar says that they hold the words too, and opens them when asked.
import { prefs } from '../state.js';
import { on, emit } from '../bus.js';
import { action } from '../actions.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { focusComposer } from '../composer.js';
import { looking } from '../look.js';
import { page, segments, SUMMED_UP, thoughts } from './transcript.js';
import { changesOf, describeStep, numberedLines, plural, shellResult, summarize } from './tools.js';
import { parse } from './markdown.js';
import { nameWords, wordLine } from './words.js';

// ── Words ────────────────────────────────────────────────────────────────

const ALIKE = { "'": "['‘’]", '’': "['‘’]", '"': '["“”„]', '“': '["“”„]', '”': '["“”„]', '-': '[-‐‑]' };

/** What was typed, as a pattern: any case, any kind of quote, any width of space. */
export function pattern(query) {
  if (!query || !query.trim()) return null;
  const source = query.replace(/[^\S\n]+|[\s\S]/gu, (c) => (/^\s/.test(c) ? '[^\\S\\n]+' : ALIKE[c] || c.replace(/[\\^$.*+?()[\]{}|/]/g, '\\$&')));
  // `parts`: what has to be somewhere in the text for the whole to be there.
  return Object.assign(new RegExp(source, 'giu'), { parts: (query.match(/[\p{L}\p{N}]+/gu) || []).map((part) => new RegExp(part, 'iu')) });
}

/** [[start, end], …] of every match. */
export function matchesIn(text, words) {
  const out = [];
  if (words) for (const m of text.matchAll(words)) out.push([m.index, m.index + m[0].length]);
  return out;
}

/** The last of `parts` ({ at }, in order) that begins at or before `offset`. */
export function partAt(parts, offset) {
  let low = 0;
  let high = parts.length - 1;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if (parts[mid].at <= offset) low = mid;
    else high = mid - 1;
  }
  return low;
}

export function countText(index, count, searching = false) {
  if (!count) return searching ? 'Searching' : 'No results';
  return `${(index + 1).toLocaleString()} of ${count.toLocaleString()}`;
}

function strings(value, out = []) {
  if (typeof value === 'string') out.push(value);
  else if (typeof value === 'number') out.push(String(value));
  else if (value && typeof value === 'object') for (const v of Object.values(value)) strings(v, out);
  return out;
}

/** What a step shows once it is open: { given, came }, what it got and what came of it. */
export function stepTexts(block) {
  if (block.type === 'thinking') return { given: [], came: [block.text || ''] };
  const word = wordLine(block);
  if (word) return { given: [], came: [word.who, word.text, word.note] };
  const { kind } = describeStep(block);
  const result = String(block.result || '');
  if (kind === 'edit' || kind === 'create') {
    const rows = changesOf(block);
    const input = block.input || {};
    if (rows) return { given: strings(input.file_path || input.path), came: [rows.map((r) => r.text || '').join('\n')] };
  }
  const given = strings(block.input);
  if (kind === 'command') {
    const { out, err } = shellResult(result);
    return { given, came: [out, err] };
  }
  const read = kind === 'read' && numberedLines(result);
  return { given, came: [read ? read.lines.join('\n') : result] };
}

const textsOf = new WeakMap(); // block → { key, texts }

/** `seen`: the words of the step's own line, which are on the page already. */
export function stepHas(block, words, seen = '') {
  const key = `${block.status || ''}:${(block.result || block.text || '').length}`;
  let hit = textsOf.get(block);
  if (!hit || hit.key !== key) textsOf.set(block, (hit = { key, texts: stepTexts(block) }));
  const { given, came } = hit.texts;
  const has = (text) => text.search(words) >= 0;
  return came.some(has) || (given.some(has) && !has(seen));
}

// ── The text of a message ────────────────────────────────────────────────

const INLINE = new Set(['A', 'B', 'CODE', 'DEL', 'EM', 'I', 'KBD', 'MARK', 'S', 'SPAN', 'STRONG', 'SUB', 'SUP']);
// Not part of what was said or done: numbers, times and the buttons around it.
const ASIDE = '[hidden], svg, .msg-foot, .reply-foot, .code-head, .line-no, .diff-no, .diff-sign, .unfold, .diff-fold, .btn, .icon-btn, .work-time, .work-step-time, .crew';
// Lines set from pieces that only a gap in the layout keeps apart.
const PIECES = '.work-line, .work-step-main, .refused-what, .search-file';

/** A break after what is there, unless it ends in one. */
function gapIn(out, c) {
  if (out.text && !/\s/.test(out.text[out.text.length - 1])) out.text += c;
}

/** The text as it reads, and which text node each stretch of it comes from. */
function readText(root) {
  const parts = [];
  const out = { text: '', parts };
  const gap = (c) => gapIn(out, c);
  const walk = (el, pieces) => {
    for (const child of el.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        if (!child.data) continue;
        parts.push({ node: child, at: out.text.length });
        out.text += child.data;
      } else if (child.nodeType === Node.ELEMENT_NODE) {
        if (child.tagName === 'BR') gap('\n');
        if (child.matches(ASIDE)) continue;
        const between = !INLINE.has(child.tagName) ? '\n' : pieces ? ' ' : '';
        if (between) gap(between);
        walk(child, pieces || child.matches(PIECES));
        if (between) gap(between);
      }
    }
  };
  walk(root, false);
  return out;
}

// ── A message that is not on the page ────────────────────────────────────
// Far off the screen a message is only room (transcript.js). Its words are
// read from the message itself, as they would stand there; the page is built
// only for the match somebody goes to.

/** The words of a parsed reply as the page reads them: `out` { text } grows. */
function readNodes(nodes, out) {
  for (const node of nodes) {
    if (typeof node === 'string') out.text += node;
    else if (node.t === 'br') gapIn(out, '\n');
    else {
      const block = !INLINE.has(node.t.toUpperCase());
      if (block) gapIn(out, '\n');
      if (node.t === 'code-block') out.text += node.text;
      else readNodes(node.c || [], out);
      if (block) gapIn(out, '\n');
    }
  }
}

/**
 * A message without a page, as the pieces that would stand there one under
 * the other: { say } as it is, { read } as Markdown, { say, blocks } a line of
 * closed steps.
 */
function piecesOf(msg, { root = '', thinking = true, open = false } = {}) {
  const said = ({ text, attachments, clearer }) => [...(attachments || []).map((file) => file.name || String(file.path || '').split(/[\\/]/).pop()), text, clearer && `Also sent in clearer words: ${clearer}`].filter(Boolean).map((say) => ({ say }));
  if (msg.role === 'user') return said(msg);
  const out = msg.why ? [{ say: msg.why }] : [];
  for (const part of segments(msg.blocks, { thinking, open })) {
    if (part.type === 'said') out.push(...said(part.block));
    else if (part.type === 'text') out.push({ read: part.block.text });
    else if (part.type === 'thought') out.push({ say: part.block.text.trim() });
    else if (part.type === 'summary') out.push({ say: SUMMED_UP });
    else {
      const { lead, target, where } = summarize(part.blocks, root, { count: false });
      out.push({ say: [lead, target, where].filter(Boolean).join(' '), blocks: part.blocks });
    }
  }
  if (msg.failure) out.push({ say: [msg.failure.title, msg.failure.detail].filter(Boolean).join('\n') });
  return out;
}

/** The text of a message as it reads, from its pieces or from itself. */
export function textOf(msg, options, pieces = piecesOf(msg, options)) {
  const out = { text: '' };
  for (const { say, read } of pieces) {
    gapIn(out, '\n');
    if (read === undefined) out.text += say;
    else readNodes(parse(read), out);
  }
  return out.text;
}

/** Whether the words can be in `raw` at all: cheap, and never no where they are. */
export function mayHold(raw, words) {
  // A sign written as &eacute; is not in the raw text as it reads.
  return !words || !words.parts.length || /&#?\w+;/.test(raw) || words.parts.every((part) => raw.search(part) >= 0);
}

const MARKS = /[*_~`\\]+/g; // they may stand in the middle of a word
// ── What was found ───────────────────────────────────────────────────────

const RENEW = 140; // ms between two looks at a reply that is being written
const SLICE = 14; // ms of looking before the page may draw again,
const FIRST = 40; // and until the first match is there
const SAY = 120; // ms between two counts while it goes on

let bar = null; // { el, field, total, more, moreText, openMore }
let chat = null; // the one it was opened for
let back = null; // had the focus before
let words = null;
let entries = new WeakMap(); // view → { built, stale, text, parts, words, hits, ranges, shut, closed }
let told = new WeakMap(); // message → { raw, text, shut }, for those that are not built
let painted = new Set(); // entries whose matches are marked
let rows = []; // { view, entry } of every message with matches, in the order of the conversation
let order = new Map(); // view → its place
let at = null; // the current match: { view, n }
let here = null; // and where it is: { view, range }, the range moves with the text
let held = null; // the message it is in stays built
let go = false; // the next match that turns up is to be shown
let searching = false;
let begin = -1; // where this search began
let drawn = 0;
let timer = null;
let observer = null;
let all = null;
let current = null;

function rangeOf(entry, start, end, Kind = StaticRange) {
  const place = (offset) => {
    const part = entry.parts[partAt(entry.parts, offset)];
    return [part.node, Math.min(offset - part.at, part.node.length)];
  };
  const [startContainer, startOffset] = place(start);
  // The end belongs to the last character in it, not to the node after.
  const [endContainer, last] = place(end - 1);
  const endOffset = Math.min(last + 1, endContainer.length);
  if (Kind === StaticRange) return new StaticRange({ startContainer, startOffset, endContainer, endOffset });
  const range = document.createRange();
  range.setStart(startContainer, startOffset);
  range.setEnd(endContainer, endOffset);
  return range;
}

/** Steps of a reply whose detail is not on the page: [{ work, line, n, block, seen }]. */
function shutSteps(view) {
  if (view.msg.role !== 'assistant') return [];
  const out = [];
  const body = view.el.querySelector('.reply-body');
  segments(view.msg.blocks, thoughts()).forEach((part, i) => {
    const work = body && body.children[i];
    const line = part.type === 'work' && work && work.querySelector(':scope > .work-head > .work-line');
    if (!line) return;
    const open = line.getAttribute('aria-expanded') === 'true';
    const steps = open ? work.querySelectorAll(':scope > .work-body > .work-steps > .work-step > .work-step-head > .work-step-main') : [];
    if (open && !steps.length) return; // a single step, and it is open
    part.blocks.forEach((block, n) => {
      const head = open ? steps[n] : line;
      if (!head || (open && head.getAttribute('aria-expanded') === 'true')) return;
      out.push({ work, line, n, block, seen: readText(head.parentNode).text });
    });
  });
  return out;
}

const rawStep = (block) => [...strings(block.input), block.result, block.text].filter((t) => typeof t === 'string').join('\n');
const holding = (shut) => (words ? shut.filter(({ block, seen }) => mayHold(rawStep(block), words) && stepHas(block, words, seen)) : []);

function unpaint(entry) {
  for (const range of entry.ranges) all.delete(range);
  entry.ranges = [];
  painted.delete(entry);
}

/** A message on the page: what it holds is marked there. */
function lookAt(view) {
  let entry = entries.get(view);
  if (!entry || !entry.built) entries.set(view, (entry = { built: true, stale: true, ranges: [], hits: [], shut: [], closed: [], words: null }));
  if (!entry.stale && entry.words === words) return entry;
  if (entry.stale) {
    Object.assign(entry, readText(view.el), { shut: shutSteps(view), stale: false });
    // As it stands now it is when it is put away.
    if (view.msg.done !== false) told.set(view.msg, { raw: null, text: entry.text, shut: entry.shut.map(({ block, seen }) => ({ block, seen })) });
  }
  entry.words = words;
  unpaint(entry);
  entry.hits = matchesIn(entry.text, words);
  entry.closed = holding(entry.shut);
  entry.ranges = entry.hits.map(([start, end]) => rangeOf(entry, start, end));
  for (const range of entry.ranges) all.add(range);
  if (entry.ranges.length) painted.add(entry);
  return entry;
}

/** What is known of a message that is not built: { raw, text, shut }. Its text is worked out when it may hold the words, or `whole`. */
function tell(msg, whole = false) {
  let it = told.get(msg);
  if (!it) {
    if (chat) nameWords(chat, msg);
    const pieces = piecesOf(msg, { root: (chat || {}).workspace || '', ...thoughts() });
    it = { raw: pieces.map(({ say, read }) => (read === undefined ? say : read)).join('\n').replace(MARKS, ''), text: null, pieces, shut: pieces.flatMap(({ say, blocks }) => (blocks || []).map((block) => ({ block, seen: say }))) };
    told.set(msg, it);
  }
  if (it.text === null && (whole || mayHold(it.raw, words))) Object.assign(it, { text: textOf(msg, {}, it.pieces), pieces: null });
  return it;
}

/** A message that is only room on the page. */
function lookIn(view) {
  const { msg } = view;
  // What a command said is laid out in too many ways, and what was opened by
  // hand reads differently: these are built once and known from then on.
  if (!told.has(msg) && (msg.role === 'command' || (msg.blocks || []).some(page.isOpen))) {
    page.fill(view);
    return lookAt(view);
  }
  const { text, shut } = tell(msg);
  const entry = { built: false, words, hits: text === null ? [] : matchesIn(text, words), closed: holding(shut) };
  entries.set(view, entry);
  return entry;
}

/** The first of `rows` at or after `here`, or null. */
function fromHere() {
  const mine = order.get(here.view);
  if (mine === undefined) return null;
  for (const { view, entry } of rows) {
    const i = order.get(view);
    if (i < mine) continue;
    if (i > mine || !entry.built) return { view, n: 0 };
    const n = entry.hits.findIndex(([start, end]) => rangeOf(entry, start, end, Range).compareBoundaryPoints(Range.START_TO_START, here.range) >= 0);
    if (n >= 0) return { view, n };
  }
  return null;
}

/** The first match from the top edge of the page on; when all are above, the nearest. */
function fromSight() {
  const top = page.scroller().getBoundingClientRect().top;
  const first = page.inSight();
  for (const { view, entry } of rows) {
    const i = order.get(view);
    if (i < first) continue;
    if (i > first || !entry.built) return { view, n: 0 };
    const n = entry.hits.findIndex(([start, end]) => rangeOf(entry, start, end, Range).getBoundingClientRect().bottom > top);
    if (n >= 0) return { view, n };
  }
  const last = rows[rows.length - 1];
  return last ? { view: last.view, n: last.entry.hits.length - 1 } : null;
}

/**
 * Look through the conversation, from where the person is to its end and then
 * back to its beginning, for as long as the page can wait; the rest follows.
 * The first match met this way is the one to show, however many come after.
 */
function refresh() {
  if (!bar) return;
  onMutations(observer.takeRecords());
  clearTimeout(timer);
  timer = null;
  const began = performance.now();
  const until = began + (go ? FIRST : SLICE);
  const views = page.views();
  order = new Map(views.map((view, i) => [view, i]));
  const now = new Set();
  for (const view of views) if (view.filled) now.add(lookAt(view));
  for (const entry of [...painted]) if (!now.has(entry)) unpaint(entry);

  if (begin < 0 || begin >= views.length) begin = here && order.has(here.view) ? order.get(here.view) : page.inSight();
  const from = begin;
  let seen = views.length;
  let met = false;
  searching = false;
  for (let n = 0; words && n < views.length; n += 1) {
    const view = views[n < views.length - from ? from + n : views.length - 1 - n];
    const entry = entries.get(view);
    // The first match is shown at once; the count can wait for it.
    if ((met && performance.now() > began + SLICE) || performance.now() > until) {
      seen = n;
      searching = true;
      break;
    }
    if (!entry || (!entry.built && entry.words !== words)) lookIn(view);
    if (go && entries.get(view).hits.length) met = true;
  }
  gather();

  const passed = ({ view }) => {
    const i = order.get(view);
    return !searching || (i >= from ? i - from : views.length - 1 - i) < seen;
  };
  if (!searching || !at) {
    const next = (here && fromHere()) || fromSight();
    setCurrent(next && passed(next) ? next : null);
  }
  if (go && at) {
    go = false;
    bring();
    drawn = 0;
  }
  if (!searching || performance.now() - drawn > SAY) draw();
  if (searching) timer = setTimeout(refresh);
}

/** `rows` as the entries say them now. */
function gather() {
  rows = [];
  for (const view of page.views()) {
    const entry = entries.get(view);
    if (entry && entry.words === words && entry.hits.length) rows.push({ view, entry });
  }
}

const refreshSoon = () => {
  if (!timer) timer = setTimeout(refresh, RENEW);
};

/**
 * Make `m` the current match. Its message is built for it; should the page
 * read otherwise than the message did, the next one in the direction `by` is it.
 */
function setCurrent(m, by = 1) {
  current.clear();
  at = null;
  while (m) {
    const { view } = m;
    const i = rows.findIndex((row) => row.view === view);
    if (!view.filled) page.fill(view);
    const entry = lookAt(view);
    if (entry.hits.length) {
      rows[i] = { view, entry };
      const n = Math.min(m.n, entry.hits.length - 1);
      at = { view, n };
      here = { view, range: rangeOf(entry, ...entry.hits[n], Range) };
      current.add(here.range);
      hold(view);
      return;
    }
    rows.splice(i, 1);
    const next = rows.length && rows[(by > 0 ? i : i - 1 + rows.length) % rows.length];
    m = next ? { view: next.view, n: by > 0 ? 0 : next.entry.hits.length - 1 } : null;
  }
  // `here` stays: more typing goes on from the same place.
}

/** The message of the current match is not put away while the search is at it. */
function hold(view) {
  if (held && held.view === view) return;
  if (held) held.view.kept = held.was;
  held = view ? { view, was: view.kept } : null;
  if (view) view.kept = true;
}

const closedOnes = () => page.views().filter((view) => ((entries.get(view) || {}).closed || []).length);

function draw() {
  drawn = performance.now();
  const count = rows.reduce((sum, { entry }) => sum + entry.hits.length, 0);
  const closed = words ? closedOnes().reduce((sum, view) => sum + entries.get(view).closed.length, 0) : 0;
  const none = !!words && !count && !closed;
  let index = 0;
  for (const { view, entry } of rows) {
    if (!at || view === at.view) break;
    index += entry.hits.length;
  }
  bar.total.setAttribute('aria-busy', String(searching)); // said once, when it is over
  bar.total.textContent = words && (count || none) ? (count && !at ? 'Searching' : countText(index + (at ? at.n : 0), count, searching)) : '';
  if (none && !searching) bar.field.setAttribute('aria-invalid', 'true');
  else bar.field.removeAttribute('aria-invalid');
  bar.more.hidden = !closed;
  if (closed) bar.moreText.textContent = `${count ? 'Also in' : 'In'} ${plural(closed, 'closed step')}`;
}

// ── Going there ──────────────────────────────────────────────────────────

/** Scroll `box` so that `rect` is inside it, `pad` away from its edges. */
function scrollInto(box, rect, pad) {
  const to = box.getBoundingClientRect();
  if (box.scrollWidth > box.clientWidth + 1 && (rect.left < to.left + pad || rect.right > to.right - pad)) box.scrollLeft += rect.left - to.left - box.clientWidth / 3;
  if (box.scrollHeight > box.clientHeight + 1 && (rect.top < to.top || rect.bottom > to.bottom)) box.scrollTop += rect.top - to.top - box.clientHeight / 3;
}

function bring(again = 3) {
  const { view, range } = here;
  page.hold(true);
  view.el.classList.remove('far'); // its real height, not the guess
  const node = range.startContainer.parentElement;
  if (!node) return;
  const folded = node.closest('.bubble.folded');
  if (folded) {
    const text = folded.querySelector('.bubble-text').getBoundingClientRect();
    if (range.getBoundingClientRect().bottom > text.top + text.height * 0.6) folded.querySelector('.unfold').click();
    page.hold(true); // the click let go of it
  }
  const scroller = page.scroller();
  for (let box = node; box && box !== scroller; box = box.parentElement) {
    if (box.scrollWidth <= box.clientWidth + 1 && box.scrollHeight <= box.clientHeight + 1) continue;
    if (/auto|scroll/.test(getComputedStyle(box).overflow)) scrollInto(box, range.getBoundingClientRect(), 12);
  }
  const rect = range.getBoundingClientRect();
  const frame = scroller.getBoundingClientRect();
  if (rect.top < frame.top + bar.el.offsetHeight + 16 || rect.bottom > frame.bottom - 56) scroller.scrollTop += rect.top - frame.top - scroller.clientHeight * 0.35;
  // What comes into sight there gets its real height only now.
  const mine = here;
  if (again) requestAnimationFrame(() => bar && here === mine && bring(again - 1));
}

function step(by) {
  if (timer) refresh();
  if (!words) return;
  if (!rows.length || !at) {
    if (!searching) openClosed();
    return;
  }
  const i = rows.findIndex(({ view }) => view === at.view);
  const n = at.n + by;
  if (rows[i].entry.hits[n]) setCurrent({ view: at.view, n }, by);
  else {
    const { view, entry } = rows[(i + by + rows.length) % rows.length];
    setCurrent({ view, n: by > 0 ? 0 : entry.hits.length - 1 }, by);
  }
  if (at) bring();
  draw();
}

/** Opens the steps that hold the words in what is built; where there are none, in the next message that has some. */
function openClosed() {
  const holds = closedOnes();
  if (!holds.length) return;
  const sight = page.inSight();
  const views = holds.some((view) => view.filled) ? holds.filter((view) => view.filled) : [holds.find((view) => order.get(view) >= sight) || holds[holds.length - 1]];
  const steps = views.flatMap((view) => {
    page.fill(view);
    view.el.classList.remove('far');
    return lookAt(view).closed.map((s) => ({ ...s, view }));
  });
  if (!steps.length) return refresh();
  const top = page.scroller().getBoundingClientRect().top;
  const first = steps.find((s) => s.line.getBoundingClientRect().top >= top) || steps[steps.length - 1];
  for (const { work, line, n } of steps) {
    if (line.getAttribute('aria-expanded') !== 'true') line.click();
    const row = work.querySelectorAll(':scope > .work-body > .work-steps > .work-step')[n];
    const head = row && row.querySelector(':scope > .work-step-head > .work-step-main');
    if (head && head.getAttribute('aria-expanded') !== 'true') head.click();
    const detail = row ? row.lastElementChild : work.querySelector(':scope > .work-body');
    // Long output shows its first lines only: the words may be in the rest.
    if (readText(detail).text.search(words) < 0) for (const button of detail.querySelectorAll('.unfold, .diff-fold')) button.click();
    if (work === first.work && n === first.n) {
      const range = document.createRange();
      range.setStart(row || detail, 0);
      here = { view: first.view, range };
    }
  }
  go = true;
  return refresh();
}

// ── The bar ──────────────────────────────────────────────────────────────

/** Reads ahead while nothing is typed yet, so that the first letter finds everything read. */
function readAhead(deadline) {
  if (!bar) return;
  if (timer) return void requestIdleCallback(readAhead); // the search itself goes first
  const until = performance.now() + SLICE;
  const left = page.views().filter((v) => !v.filled && v.msg.role !== 'command' && (told.get(v.msg) || {}).text == null);
  while (left.length && deadline.timeRemaining() > 2 && performance.now() < until) tell(left.pop().msg, true);
  if (left.length) requestIdleCallback(readAhead);
}

function onMutations(records) {
  let changed = false;
  const byEl = records.length ? new Map(page.views().map((v) => [v.el, v])) : null;
  for (const { target } of records) {
    const el = target.nodeType === Node.ELEMENT_NODE ? target : target.parentElement;
    if (!el || (el.closest(ASIDE) && !el.hidden)) continue;
    const msg = el.closest('.msg');
    const view = msg && byEl.get(msg);
    const entry = view && entries.get(view);
    if (entry && entry.built) entry.stale = true;
    else if (view && view.filled) lookAt(view); // it came near and was built: marked before it is seen
    changed = true;
  }
  if (changed) refreshSoon();
}

/** Room above the first message, so that the bar never lies on what it found. */
function makeRoom(on) {
  const scroller = page.scroller();
  const column = scroller.firstElementChild;
  const before = column.getBoundingClientRect().height;
  scroller.classList.toggle('finding', on);
  scroller.scrollTop += column.getBoundingClientRect().height - before;
}

function build() {
  const field = h('input.field', { type: 'search', placeholder: 'Find', 'aria-label': 'Find in this chat', spellcheck: 'false' });
  const button = (name, tip, keys, run) => h('button.icon-btn.sm', { type: 'button', 'data-tip': tip, 'data-keys': keys, onclick: run }, icon(name));
  const total = h('span.find-total.tnum', { 'aria-live': 'polite' });
  const moreText = h('span', { 'aria-live': 'polite' });
  const more = h('div.find-more', { hidden: true }, moreText, h('button.btn.quiet.sm', { type: 'button', onclick: () => { openClosed(); field.focus(); } }, 'Open'));
  const el = h(
    'div.find-bar',
    { role: 'search' },
    h('div.find-row', field, total, button('chevron-up', 'Previous', 'shift+enter', () => step(-1)), button('chevron-down', 'Next', 'enter', () => step(1)), button('x', 'Close', 'escape', () => close())),
    more
  );
  field.addEventListener('input', look);
  el.addEventListener('keydown', (ev) => {
    if (ev.isComposing) return;
    if (ev.key === 'Escape') close();
    else if (ev.key === 'Enter' && ev.target === field) step(ev.shiftKey ? -1 : 1);
    else return;
    ev.preventDefault();
    ev.stopPropagation();
  });
  return { el, field, total, more, moreText };
}

function look() {
  words = pattern(bar.field.value);
  if (!words) here = null;
  go = !!words;
  begin = -1;
  at = null;
  drawn = 0;
  refresh();
}

function open() {
  const selected = String(getSelection());
  const inChat = page.scroller().contains(getSelection().anchorNode);
  if (!bar || !bar.el.contains(document.activeElement)) back = document.activeElement;
  if (!bar) {
    chat = page.chat();
    bar = build();
    all = new Highlight();
    current = new Highlight();
    current.priority = 1;
    CSS.highlights.set('find', all);
    CSS.highlights.set('find-current', current);
    page.scroller().parentElement.append(bar.el);
    makeRoom(true);
    observer = new MutationObserver(onMutations);
    observer.observe(page.scroller(), { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['hidden'] });
    page.scroller().addEventListener('wheel', letGo, { passive: true });
    page.scroller().addEventListener('pointerdown', letGo);
    requestIdleCallback(readAhead);
  }
  if (inChat && selected.trim() && selected.length < 200 && !selected.includes('\n')) bar.field.value = selected.trim();
  bar.field.focus();
  bar.field.select();
  if (bar.field.value) look();
}

/** Whoever scrolls decides again whether the page follows the reply. */
function letGo() {
  page.hold(false);
}

function close(refocus = true) {
  if (!bar) return;
  clearTimeout(timer);
  observer.disconnect();
  page.scroller().removeEventListener('wheel', letGo);
  page.scroller().removeEventListener('pointerdown', letGo);
  bar.el.remove();
  bar = null;
  makeRoom(false);
  CSS.highlights.delete('find');
  CSS.highlights.delete('find-current');
  entries = new WeakMap();
  told = new WeakMap();
  painted = new Set();
  rows = [];
  at = null;
  here = null;
  hold(null);
  words = null;
  timer = null;
  page.hold(false);
  if (!refocus) return;
  if (back && back !== document.body && back.isConnected && back.getClientRects().length) back.focus({ preventScroll: true });
  else focusComposer();
}

export function installFind() {
  action({
    id: 'chat.find',
    title: 'Find in this chat',
    group: 'Chat',
    icon: 'search',
    keys: 'mod+f',
    when: () => (looking() || {}).kind !== 'words' && !!page.chat() && (page.chat().messages.length > 0 || !!(looking() || {}).out),
    run: () => ((looking() || {}).out ? emit('look', 'find') : open()),
  });
  for (const name of ['chat', 'look']) on(name, () => bar && (page.chat() !== chat || (looking() || {}).out) && close(false));
}
