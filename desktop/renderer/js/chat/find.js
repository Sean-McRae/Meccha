// Find in the conversation. What is on the page is searched as it reads, and
// marked with the CSS Custom Highlight API, so that nothing in it is rewritten.
// Each message keeps its own text and matches; only one that changed is read
// again. Closed steps are not matches, because nobody can see them there: the
// bar says that they hold the words too, and opens them when asked.
import { state, prefs } from '../state.js';
import { on } from '../bus.js';
import { action } from '../actions.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { focusComposer } from '../composer.js';
import { page, segments } from './transcript.js';
import { changesOf, describeStep, numberedLines, plural, shellResult } from './tools.js';

// ── Words ────────────────────────────────────────────────────────────────

const ALIKE = { "'": "['‘’]", '’': "['‘’]", '"': '["“”„]', '“': '["“”„]', '”': '["“”„]', '-': '[-‐‑]' };

/** What was typed, as a pattern: any case, any kind of quote, any width of space. */
export function pattern(query) {
  if (!query || !query.trim()) return null;
  const source = query.replace(/[^\S\n]+|[\s\S]/gu, (c) => (/^\s/.test(c) ? '[^\\S\\n]+' : ALIKE[c] || c.replace(/[\\^$.*+?()[\]{}|/]/g, '\\$&')));
  return new RegExp(source, 'giu');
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

/** The text as it reads, and which text node each stretch of it comes from. */
function readText(root) {
  const parts = [];
  let text = '';
  const gap = (c) => {
    if (text && !/\s$/.test(text)) text += c;
  };
  const walk = (el, pieces) => {
    for (const child of el.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        if (!child.data) continue;
        parts.push({ node: child, at: text.length });
        text += child.data;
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
  return { text, parts };
}

// ── What was found ───────────────────────────────────────────────────────

const RENEW = 140; // ms between two looks at a reply that is being written

let bar = null; // { el, field, total, more, moreText }
let chat = null; // the one it was opened for
let back = null; // had the focus before
let words = null;
let entries = new WeakMap(); // view → { stale, text, parts, words, hits, ranges, closed }
let painted = new Set(); // entries whose matches are marked
let found = []; // { view, entry, start, end } in the order of the conversation
let at = -1;
let here = null; // the current match: { view, range }, the range moves with the text
let go = false; // the next match that turns up is to be shown
let searching = false;
let timer = null;
let builder = null;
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

/** Steps of a reply whose detail holds the words but is not on the page. */
function closedSteps(view) {
  if (view.msg.role !== 'assistant') return [];
  const out = [];
  const body = view.el.querySelector('.reply-body');
  segments(view.msg.blocks, { thinking: prefs().showThinking }).forEach((part, i) => {
    const work = body && body.children[i];
    const line = part.type === 'work' && work && work.querySelector(':scope > .work-line');
    if (!line) return;
    const open = line.getAttribute('aria-expanded') === 'true';
    const rows = open ? work.querySelectorAll(':scope > .work-body > .work-steps > .work-step > .work-step-main') : [];
    if (open && !rows.length) return; // a single step, and it is open
    part.blocks.forEach((block, n) => {
      const head = open ? rows[n] : line;
      if (!head || (open && head.getAttribute('aria-expanded') === 'true')) return;
      if (stepHas(block, words, readText(head.parentNode).text)) out.push({ work, line, n });
    });
  });
  return out;
}

function unpaint(entry) {
  for (const range of entry.ranges) all.delete(range);
  entry.ranges = [];
  painted.delete(entry);
}

function lookAt(view) {
  let entry = entries.get(view);
  if (!entry) entries.set(view, (entry = { stale: true, ranges: [], hits: [], closed: [], words: null }));
  if (!entry.stale && entry.words === words) return entry;
  if (entry.stale) Object.assign(entry, readText(view.el), { stale: false });
  entry.words = words;
  unpaint(entry);
  entry.hits = matchesIn(entry.text, words);
  entry.closed = words ? closedSteps(view) : [];
  entry.ranges = entry.hits.map(([start, end]) => rangeOf(entry, start, end));
  for (const range of entry.ranges) all.add(range);
  if (entry.ranges.length) painted.add(entry);
  return entry;
}

/** The first match at or after `here`, or -1. */
function fromHere() {
  const order = page.views().indexOf(here.view);
  if (order < 0) return -1;
  const after = new Map(page.views().map((view, i) => [view, i]));
  return found.findIndex((m) => {
    const i = after.get(m.view);
    if (i !== order) return i > order;
    return rangeOf(m.entry, m.start, m.end, Range).compareBoundaryPoints(Range.START_TO_START, here.range) >= 0;
  });
}

/** The first match from the top edge of the page on; when all are above, the nearest. */
function fromSight() {
  const top = page.scroller().getBoundingClientRect().top;
  const views = page.views();
  const first = views.findIndex((v) => v.el.getBoundingClientRect().bottom > top);
  const after = new Map(views.map((view, i) => [view, i]));
  const i = found.findIndex((m) => {
    const order = after.get(m.view);
    if (order !== first) return order > first;
    return rangeOf(m.entry, m.start, m.end, Range).getBoundingClientRect().bottom > top;
  });
  return i < 0 ? found.length - 1 : i;
}

function refresh() {
  if (!bar) return;
  onMutations(observer.takeRecords());
  clearTimeout(timer);
  timer = null;
  const views = page.views();
  const now = new Set();
  found = [];
  let closed = 0;
  searching = false;
  for (const view of views) {
    if (!view.filled) {
      searching = true;
      continue;
    }
    const entry = lookAt(view);
    now.add(entry);
    closed += entry.closed.length;
    for (const [start, end] of entry.hits) found.push({ view, entry, start, end });
  }
  for (const entry of [...painted]) if (!now.has(entry)) unpaint(entry);

  at = found.length ? (here ? fromHere() : -1) : -1;
  if (at < 0 && found.length) at = fromSight();
  setCurrent();
  if (go && at >= 0) {
    go = false;
    bring();
  }
  draw(closed);
}

const refreshSoon = () => {
  if (!timer) timer = setTimeout(refresh, RENEW);
};

function setCurrent() {
  current.clear();
  const m = found[at];
  if (!m) return; // `here` stays: more typing goes on from the same place
  here = { view: m.view, range: rangeOf(m.entry, m.start, m.end, Range) };
  current.add(here.range);
}

function draw(closed) {
  const none = !!words && !found.length && !closed;
  bar.total.textContent = words && (found.length || none) ? countText(at, found.length, searching) : '';
  if (none && !searching) bar.field.setAttribute('aria-invalid', 'true');
  else bar.field.removeAttribute('aria-invalid');
  bar.more.hidden = !closed;
  if (closed) bar.moreText.textContent = `${found.length ? 'Also in' : 'In'} ${plural(closed, 'closed step')}`;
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
  if (!found.length) {
    openClosed();
    return;
  }
  at = (at + by + found.length) % found.length;
  setCurrent();
  bring();
  bar.total.textContent = countText(at, found.length);
}

function openClosed() {
  const steps = page.views().flatMap((view) => ((entries.get(view) || {}).closed || []).map((s) => ({ ...s, view })));
  if (!steps.length) return;
  const top = page.scroller().getBoundingClientRect().top;
  const first = steps.find((s) => s.line.getBoundingClientRect().top >= top) || steps[steps.length - 1];
  for (const { work, line, n } of steps) {
    if (line.getAttribute('aria-expanded') !== 'true') line.click();
    const row = work.querySelectorAll(':scope > .work-body > .work-steps > .work-step')[n];
    if (row && row.firstElementChild.getAttribute('aria-expanded') !== 'true') row.firstElementChild.click();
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
  refresh();
}

// ── The bar ──────────────────────────────────────────────────────────────

/** Messages far off the screen are not built; a search looks through them too. */
function buildAll() {
  clearTimeout(builder);
  const until = performance.now() + 12;
  const left = page.views().filter((v) => !v.filled);
  while (left.length && performance.now() < until) page.fill(left.pop());
  if (left.length) builder = setTimeout(buildAll);
  else refresh();
}

function onMutations(records) {
  let changed = false;
  for (const { target } of records) {
    const el = target.nodeType === Node.ELEMENT_NODE ? target : target.parentElement;
    if (!el || (el.closest(ASIDE) && !el.hidden)) continue;
    const msg = el.closest('.msg');
    const view = msg && page.views().find((v) => v.el === msg);
    if (view && entries.has(view)) entries.get(view).stale = true;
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
    page.whole(true);
    buildAll();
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
  clearTimeout(builder);
  observer.disconnect();
  page.scroller().removeEventListener('wheel', letGo);
  page.scroller().removeEventListener('pointerdown', letGo);
  bar.el.remove();
  bar = null;
  makeRoom(false);
  page.whole(false);
  CSS.highlights.delete('find');
  CSS.highlights.delete('find-current');
  entries = new WeakMap();
  painted = new Set();
  found = [];
  at = -1;
  here = null;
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
    when: () => !!page.chat() && page.chat().messages.length > 0,
    run: open,
  });
  on('chat', () => bar && page.chat() !== chat && close(false));
}
