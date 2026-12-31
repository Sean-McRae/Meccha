// The page for what is looked at (look.js): a bar that says who it is and what
// it does now, with the way back, to the next one, and Stop. Under it stands a
// helper's session, drawn as any chat is (chat/transcript.js), with a line to
// say something to it; or all the output of a background command.
import { on, emit } from './bus.js';
import { action, runAction } from './actions.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { menuIsOpen } from './ui/menu.js';
import { dialogIsOpen } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import * as engine from './chat/engine.js';
import { cleanOutput } from './chat/tools.js';
import { pattern, matchesIn } from './chat/find.js';
import { focusHome } from './ui/focus.js';
import { factsOf, isGoing, jobWords, nowOf, targetEl, tookOf } from './crew.js';
import { prefs } from './state.js';
import { wordsOf, wordsSum } from './chat/words.js';
import { wordsView } from './words-view.js';
import { look, lookAway, looking, neighbours, readBefore, sayTo, subject } from './look.js';

let ui = null;
let clock = null;
const drafts = new Map(); // helper id -> what was being written to it

const setText = (el, text) => el.textContent !== text && (el.textContent = text);
const iconButton = (name, tip, run, keys) => h('button.icon-btn.sm', { type: 'button', dataset: { tip, ...(keys ? { keys } : {}) }, onclick: run }, icon(name));
const copy = (text, said) => {
  window.meccha.clipboardWrite(text).catch(() => {});
  toast(said, { tone: 'ok' });
};

const MARKS = { words: 'message-square', running: 'circle-dot', queued: 'clock', ok: 'circle-check', error: 'circle-x', denied: 'shield-alert', stopped: 'circle-stop' };

async function stop() {
  const here = looking();
  const res = await engine.stopTask(here.parent.id, here.id);
  if (res && (res.error || res.ok === false)) toast(res.error || 'It could not be stopped.', { tone: 'error' });
}

const go = (id) => {
  const here = looking();
  if (here && id) look(here.kind, id);
};

// ── The bar ──────────────────────────────────────────────────────────────

function drawBar() {
  const here = looking();
  const one = subject(here);
  const isJob = here.kind === 'task';
  const isWords = here.kind === 'words';
  const status = isWords ? 'words' : one ? one.status : here.runs ? 'running' : 'ok';
  const now = isWords ? { lead: wordsSum(wordsOf(here.parent)), target: '' } : !one ? { lead: here.error || (here.reads ? 'Reading what it did' : ''), target: '' } : isJob ? { lead: jobWords(one), target: '' } : nowOf(one, here.parent.workspace);
  // What it answered stands in the session itself.
  const lead = !isJob && !isWords && status === 'ok' ? 'Done' : now.lead;
  const target = status === 'error' ? null : targetEl(now);
  if (ui.markOf !== status) {
    ui.markOf = status;
    ui.mark.className = `look-mark is-${status}`;
    ui.mark.replaceChildren(icon(MARKS[status] || 'circle-check', 16));
  }
  setText(ui.title, isWords ? 'What they write to each other' : one ? one.title : (here.chat && here.chat.title) || (isJob ? 'Background command' : 'Helper'));
  ui.title.classList.toggle('code', isJob);
  ui.title.title = one && isJob ? one.code : '';
  const words = `${lead}\n${target ? now.target : ''}`;
  if (ui.words !== words) {
    ui.words = words;
    ui.now.replaceChildren(h('span.look-lead', lead), target || '');
  }
  drawTime(one);
  const facts = one && !isJob ? factsOf(one) : [];
  if (ui.factsOf !== facts.join()) {
    ui.factsOf = facts.join();
    ui.facts.replaceChildren(...facts.map((fact) => h('span', fact)));
  }
  ui.by.classList.toggle('hidden', !(one && one.by));
  if (one && one.by) setText(ui.byWords, one.by);
  const { before, after, index, total } = neighbours(here);
  ui.steps.classList.toggle('hidden', total < 2);
  setText(ui.place, total > 1 && index >= 0 ? `${index + 1} of ${total}` : '');
  ui.before.disabled = !before;
  ui.after.disabled = !after;
  ui.thoughts.classList.toggle('hidden', isJob || isWords);
  ui.thoughts.setAttribute('aria-pressed', String(prefs().showThinking && prefs().openThoughts));
  ui.stop.classList.toggle('hidden', !one || !isGoing(one));
}

function drawTime(one = subject()) {
  setText(ui.time, one ? tookOf(one) : '');
  const goes = !!one && isGoing(one);
  if (goes && !clock) clock = setInterval(() => (looking() ? drawTime() : stopClock()), 1000);
  if (!goes) stopClock();
}

function stopClock() {
  clearInterval(clock);
  clock = null;
}

// ── Saying something to a helper ─────────────────────────────────────────

function drawTell() {
  const here = looking();
  const one = subject(here);
  const can = here.kind === 'agent' && !!one && isGoing(one) && !here.error;
  ui.tell.classList.toggle('hidden', !can);
  if (!can && ui.tell.contains(document.activeElement)) ui.back.focus({ preventScroll: true });
  const waits = (can && here.said) || [];
  ui.waits.classList.toggle('hidden', !waits.length);
  setText(ui.waitsText, waits.join('\n'));
}

async function say() {
  const here = looking();
  const text = ui.input.value;
  if (!text.trim() || ui.send.disabled) return;
  ui.send.disabled = true;
  const res = await sayTo(here, text);
  ui.send.disabled = false;
  if (!res.ok) {
    toast(res.error || 'It could not be said.', { tone: 'error' });
    return;
  }
  drafts.delete(here.id);
  if (looking() === here && ui.input.value === text) ui.input.value = '';
}

// ── All a command printed ────────────────────────────────────────────────

const LINES = 200; // in one piece: a piece far from the screen costs no layout
let pieces = [];
let atEnd = true;
let words = null;
let found = []; // [{ piece, start, end }]
let at = -1;
let timer = null;

const marks = () => CSS.highlights;

function piece(text) {
  const node = document.createTextNode(text);
  const one = { node, lines: text.split('\n').length - 1, el: h('div.look-piece', node) };
  sized(one);
  return one;
}

const sized = (one) => one.el.style.setProperty('--lines', String(Math.max(1, one.lines)));

function split(text) {
  const out = [];
  const lines = text.split(/(?<=\n)/);
  for (let i = 0; i < lines.length; i += LINES) out.push(piece(lines.slice(i, i + LINES).join('')));
  return out;
}

function drawOut() {
  const { out } = looking();
  pieces = out.parts.flatMap((text) => split(cleanOutput(text)));
  ui.log.replaceChildren(...pieces.map((p) => p.el));
  atEnd = true;
  drawOutState();
  toEnd();
  if (words) search();
}

function drawOutState() {
  const here = looking();
  const { out } = here;
  ui.earlier.classList.toggle('hidden', !out.from);
  const empty = !pieces.length;
  ui.none.classList.toggle('hidden', !empty);
  setText(ui.none, here.error || (here.reads ? 'Reading what it printed' : out.status === 'running' ? 'Nothing printed yet. What it prints appears here.' : 'It printed nothing.'));
}

function grows({ text, before }) {
  const here = looking();
  if (!here || !here.out) return;
  if (before) {
    const more = split(cleanOutput(text));
    const { scroller } = ui;
    const height = scroller.scrollHeight;
    pieces.unshift(...more);
    ui.log.prepend(...more.map((p) => p.el));
    scroller.scrollTop += scroller.scrollHeight - height;
  } else if (text) {
    const clean = cleanOutput(text);
    const last = pieces[pieces.length - 1];
    if (last && last.lines < LINES && clean.length < 20000) {
      last.node.appendData(clean);
      last.lines += clean.split('\n').length - 1;
      sized(last);
    } else {
      const more = split(clean);
      pieces.push(...more);
      ui.log.append(...more.map((p) => p.el));
    }
    if (atEnd) toEnd();
    drawJump();
  }
  drawOutState();
  if (words) searchSoon();
}

function toEnd() {
  ui.scroller.scrollTop = ui.scroller.scrollHeight;
}

function drawJump() {
  const show = !atEnd;
  ui.jump.classList.toggle('shown', show);
  ui.jump.inert = !show;
}

/** All of it, also what stands before the part that is shown. */
async function readAll(here) {
  while (looking() === here && here.out.from) if (!(await readBefore(here))) return !here.out.from;
  return looking() === here;
}

async function copyAll() {
  const here = looking();
  ui.copy.disabled = true;
  const all = await readAll(here);
  ui.copy.disabled = false;
  if (looking() !== here) return;
  if (!all) toast(here.cut || 'The beginning could not be read.', { tone: 'error' });
  else copy(cleanOutput(here.out.parts.join('')), 'Output copied');
}

function clearMarks() {
  marks().delete('find');
  marks().delete('find-current');
}

const rangeOf = ({ node, start, end }) => new StaticRange({ startContainer: node, startOffset: start, endContainer: node, endOffset: end });

/** Mark every place the words stand at; the one looked at stays the same one. */
function search() {
  clearTimeout(timer);
  timer = null;
  const was = found[at];
  found = words ? pieces.flatMap(({ node }) => matchesIn(node.data, words).map(([start, end]) => ({ node, start, end }))) : [];
  at = was ? found.findIndex((f) => f.node === was.node && f.start === was.start) : -1;
  if (!words) clearMarks();
  else marks().set('find', new Highlight(...found.map(rangeOf)));
  if (at < 0 && found.length) return void step(-1, found.length); // the last lines are the news
  drawFound();
}

const searchSoon = () => {
  if (!timer) timer = setTimeout(search, 200);
};

function step(by, from = at) {
  if (!found.length) return;
  at = (from + by + found.length) % found.length;
  const now = found[at];
  const range = document.createRange();
  range.setStart(now.node, now.start);
  range.setEnd(now.node, now.end);
  now.node.parentElement.scrollIntoView({ block: 'nearest' }); // laid out from here on
  const box = ui.scroller.getBoundingClientRect();
  const rect = range.getBoundingClientRect();
  if (rect.top < box.top + 60 || rect.bottom > box.bottom - 60) ui.scroller.scrollTop += rect.top - box.top - box.height / 2;
  drawFound();
}

function drawFound() {
  if (at >= 0) {
    const current = new Highlight(rangeOf(found[at]));
    current.priority = 1;
    marks().set('find-current', current);
  } else marks().delete('find-current');
  setText(ui.total, !words ? '' : found.length ? `${at + 1} of ${found.length}` : 'Not found');
  for (const b of ui.finds) b.disabled = !found.length;
}

async function searchFor() {
  words = pattern(ui.field.value);
  found = [];
  at = -1;
  search();
  if (words && looking().out.from) await readAll(looking());
}

// ── Opening and closing ──────────────────────────────────────────────────

let shown = null;

function change(what) {
  const here = looking();
  if (what === 'find') {
    ui.field.focus();
    ui.field.select();
    return;
  }
  if (what === 'focus') {
    (here && !ui.tell.classList.contains('hidden') ? ui.input : here ? ui.back : document.body).focus({ preventScroll: true });
    return;
  }
  if (here !== shown) {
    if (shown && shown.chat) {
      if (ui.input.value.trim()) drafts.set(shown.id, ui.input.value);
      else drafts.delete(shown.id);
    }
    const first = !shown;
    const inPanel = $('panel').contains(document.activeElement);
    shown = here;
    clearTimeout(timer);
    clearMarks();
    ui.field.value = '';
    words = null;
    found = [];
    at = -1;
    ui.markOf = ui.words = null;
    $('chat-view').classList.toggle('looks', !!here);
    ui.el.classList.toggle('hidden', !here);
    ui.job.classList.toggle('hidden', !here || !here.out);
    ui.talk.show(!!here && here.kind === 'words');
    if (!here) {
      stopClock();
      ui.tell.classList.add('hidden');
      if (!inPanel) focusHome();
      return;
    }
    ui.input.value = drafts.get(here.id) || '';
    if (here.out) drawOut();
    drawFound();
    drawBar();
    drawTell();
    // The panel beside the page keeps the keyboard: one goes on through its rows.
    if (!inPanel && (first || !ui.el.contains(document.activeElement))) ui.back.focus({ preventScroll: true });
    return;
  }
  if (!here) return;
  if (what === 'whole' && here.out) drawOut();
  if (here.out) drawOutState();
  drawBar();
  drawTell();
}

export function installLookView() {
  ui = {
    mark: h('span.look-mark', { 'aria-hidden': 'true' }),
    title: h('h2.look-title', { dir: 'auto' }),
    now: h('span.look-now'),
    time: h('span.look-time.tnum'),
    facts: h('span.look-facts.tnum'),
    byWords: h('span.truncate', { dir: 'auto' }),
    thoughts: h('button.btn.quiet.sm', { type: 'button', 'aria-pressed': 'false', 'aria-label': 'Show thoughts', dataset: { tip: 'What it thinks, to be read without a click' }, onclick: () => runAction('thoughts.toggle') }, icon('brain', 14), h('span', 'Show thoughts')),
    place: h('span.look-place.tnum'),
    back: h('button.btn.quiet.sm', { type: 'button', dataset: { tip: 'Back to the chat', keys: 'escape' }, onclick: lookAway }, icon('arrow-left', 14), 'Chat'),
    before: iconButton('chevron-up', 'The one before', () => go(neighbours().before), 'alt+up'),
    after: iconButton('chevron-down', 'The next one', () => go(neighbours().after), 'alt+down'),
    stop: h('button.btn.sm', { type: 'button', onclick: stop }, icon('square', 12), 'Stop'),
  };
  ui.by = h('button.look-by.hidden', { type: 'button', dataset: { tip: 'Go to the one that started it' }, onclick: () => go((subject() || {}).parent) }, h('span', 'Started by'), ui.byWords);
  ui.steps = h('div.look-steps', ui.place, ui.before, ui.after);
  const bar = h('header.look-bar', ui.back, h('div.look-who', h('div.look-name', ui.mark, ui.title), h('div.look-state', ui.now, ui.time, ui.by, ui.facts)), ui.thoughts, ui.stop, ui.steps);

  // The output of a command.
  ui.field = h('input.field', { type: 'search', placeholder: 'Find in the output', 'aria-label': 'Find in the output', spellcheck: 'false' });
  ui.total = h('span.look-total.tnum', { 'aria-live': 'polite' });
  ui.finds = [iconButton('chevron-up', 'Previous match', () => step(-1), 'shift+enter'), iconButton('chevron-down', 'Next match', () => step(1), 'enter')];
  ui.copy = h('button.btn.quiet.sm', { type: 'button', onclick: copyAll }, icon('copy', 14), 'Copy output');
  ui.earlier = h('button.btn.quiet.sm.look-earlier', { type: 'button', onclick: () => readBefore(looking()) }, 'Show what came before');
  ui.log = h('pre.look-log.selectable', { dir: 'ltr' });
  ui.none = h('p.look-none');
  ui.scroller = h('div.look-scroll', { tabindex: '0', role: 'region', 'aria-label': 'Output' }, ui.earlier, ui.log, ui.none);
  ui.jump = h('button.btn.jump', { type: 'button', inert: true, onclick: () => { atEnd = true; toEnd(); drawJump(); ui.scroller.focus({ preventScroll: true }); } }, icon('arrow-down', 14), 'Jump to latest');
  ui.job = h('div.look-job.hidden', h('div.look-tools', { role: 'search' }, ui.field, ui.total, ...ui.finds, h('span.grow'), ui.copy), h('div.look-frame', ui.scroller, ui.jump));
  ui.talk = wordsView((id) => look('agent', id));
  ui.el = h('section.hidden', { id: 'look', 'aria-label': 'What is looked at' }, bar, ui.job, ui.talk.el);
  $('transcript').before(ui.el);

  ui.field.addEventListener('input', searchFor);
  ui.field.addEventListener('keydown', (ev) => {
    if (ev.isComposing || ev.key !== 'Enter') return;
    ev.preventDefault();
    step(ev.shiftKey ? -1 : 1);
  });
  let before = 0;
  ui.scroller.addEventListener('scroll', () => {
    const { scrollTop, scrollHeight, clientHeight } = ui.scroller;
    const left = scrollHeight - scrollTop - clientHeight;
    if (scrollTop < before - 1 && left > 4) atEnd = false;
    if (left <= 4) atEnd = true;
    const up = scrollTop < before;
    before = scrollTop;
    drawJump();
    const here = looking();
    if (up && scrollTop < 200 && here && here.out && here.out.from) readBefore(here);
  }, { passive: true });

  // The line to a helper.
  ui.input = h('textarea.look-input', { rows: '1', dir: 'auto', placeholder: 'Say something to this helper', 'aria-label': 'Say something to this helper' });
  ui.send = h('button.btn.sm', { type: 'button', onclick: say }, icon('arrow-up', 14), 'Send');
  ui.waitsText = h('span.look-waiting-text', { dir: 'auto' });
  ui.waits = h('p.look-waiting.hidden', { role: 'status' }, icon('clock', 14), h('span', 'It reads this before its next step: '), ui.waitsText);
  ui.tell = h('div.look-tell.hidden', ui.waits, h('div.look-line', ui.input, ui.send));
  $('composer').append(ui.tell);
  ui.input.addEventListener('keydown', (ev) => {
    if (ev.isComposing || ev.key !== 'Enter' || ev.shiftKey) return;
    ev.preventDefault();
    say();
  });

  action({ id: 'look.back', title: 'Back to the chat', group: 'Chat', icon: 'arrow-left', when: () => !!looking(), run: lookAway });
  action({ id: 'look.before', title: 'The helper or command before', group: 'Chat', icon: 'chevron-up', keys: 'alt+up', when: () => !!neighbours().before, run: () => go(neighbours().before) });
  action({ id: 'look.next', title: 'The next helper or command', group: 'Chat', icon: 'chevron-down', keys: 'alt+down', when: () => !!neighbours().after, run: () => go(neighbours().after) });
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || ev.defaultPrevented || ev.isComposing || !looking() || menuIsOpen() || $('chat-view').inert || dialogIsOpen()) return;
    if ('sidebarOver' in document.documentElement.dataset) return;
    ev.preventDefault();
    if (ev.target === ui.field && ui.field.value) {
      ui.field.value = '';
      searchFor();
    } else lookAway();
  });

  on('look', change);
  on('prefs', () => looking() && drawBar());
  on('look-output', grows);
  on('words', ({ chatId }) => looking() && looking().kind === 'words' && looking().parent.id === chatId && drawBar());
}

/** Open it, and make room when the panel lies over the page. */
export function openLook(kind, id) {
  if ($('panel').classList.contains('overlay')) emit('panel', { open: false });
  look(kind, id);
}
