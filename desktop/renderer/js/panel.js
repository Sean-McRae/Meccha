// The activity panel: what Meccha did and is doing in the chat on screen.
// activity.js reads it out of the messages and out of what the live session
// says of itself; this file draws it, and while a reply streams changes only
// the rows that changed.
import { state, currentChat, prefs, setPref, DEFAULT_PREFS } from './state.js';
import { on, emit } from './bus.js';
import { action, runAction } from './actions.js';
import { $, h, append, clear } from './ui/dom.js';
import { keepFocus, focusHome } from './ui/focus.js';
import { icon } from './ui/icon.js';
import { showMenu, menuIsOpen } from './ui/menu.js';
import { dialogIsOpen } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import * as engine from './chat/engine.js';
import { cleanOutput } from './chat/tools.js';
import { renderMarkdown } from './chat/markdown.js';
import { viewEl, viewWords, showWindowButton } from './chat/view.js';
import { followLarge, openLarge } from './chat/large.js';
import { chatPictures } from './chat/pictures.js';
import { webOf, webSignature, whyFailed } from './chat/web.js';
import { worksElsewhere } from './sessions.js';
import { openWeb, webView } from './chat/web-view.js';
import { activityOf, activitySignature, controlOf, count, duration, helpersOf, livePlan, missionOf, notInBackground, notOnTheWeb, pathInfo, screenOf, tasksOf } from './activity.js';
import { diffView } from './chat/diff.js';
import { runQuietly } from './forms/run.js';
import { factsOf, isGoing, jobWords, nowOf, sumWords, targetEl } from './crew.js';
import { looking } from './look.js';
import { wordsOf } from './chat/words.js';
import { openLook } from './look-view.js';
import { revealHidden } from './composer/ask-rules.js';
import { filesView } from './files-view.js';
import { madeIn, showFile } from './made.js';

const MIN = 300;
const MAX = 640;
const OUTPUT_MOST = 40000; // characters of a command's output drawn at once

let ui = null;
let open = false;
let side = 'activity'; // or 'files'
let signature = null;
let drawnChat = null;
let timer = null;
let drawnAt = 0;
let clock = null;
const memory = new Map(); // chat id -> { open: Set of row ids, all: Set of sections, scroll }
const chosen = new Map(); // section -> open or not, as the person left it, in every chat
const REST = new Set(['background', 'files', 'commands', 'agents', 'sources']);
let ranked = false; // a mission or a plan leads: what is under it is one line each

const shown = () => open;
const isOverlay = () => ['absolute', 'fixed'].includes(getComputedStyle($('panel')).position);
const cwd = () => (currentChat() || {}).workspace || state.activeWorkspace || '';

function remembered(chat = currentChat()) {
  const id = (chat && chat.id) || '';
  if (!memory.has(id)) memory.set(id, { open: new Set(), all: new Set(), folded: new Set(), scroll: 0 });
  return memory.get(id);
}

// ── What a row can do ────────────────────────────────────────────────────

async function ask(call, fallback) {
  let res;
  try {
    res = await call;
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (res === false || (res && res.ok === false)) toast((res && res.error) || fallback, { tone: 'error' });
}

const openFile = (file) => ask(window.meccha.openFile({ path: file.path }), 'The file could not be opened.');
const reveal = (file) => ask(window.meccha.showItem(file.path), 'The folder could not be opened.');
const openPage = (url) => ask(window.meccha.openExternal(url), 'The page could not be opened.');
const copy = (text, said) => {
  window.meccha.clipboardWrite(text).catch(() => {});
  toast(said);
};

// ── The kinds of rows ────────────────────────────────────────────────────
// Each: look (changes when the row must be drawn again), main (what the row
// says), body (what a click shows, or null; opens: whether there is any), menu,
// and tool: a button of its own.

const STATUS = {
  running: ['circle-dot', 'Running'],
  queued: ['clock', 'Waiting its turn'],
  background: ['circle-dot', 'Runs in the background'],
  ok: ['check', 'Done'],
  error: ['x', 'Failed'],
  denied: ['shield-alert', 'Not allowed'],
  stopped: ['square', 'Stopped'],
  ended: ['square', 'Ended'],
};
// What stands in words at the end of a row; its mark then need not say it too.
const SAID = { queued: 'Waiting', background: 'In background', error: 'Failed', denied: 'Not allowed', stopped: 'Stopped', ended: 'Ended' };
const named = (label) => (label ? { role: 'img', 'aria-label': label } : { 'aria-hidden': 'true' });
const mark = (status) => {
  const [name, label] = STATUS[status] || STATUS.ok;
  return h('span.act-mark', { class: `is-${status}`, ...named(SAID[status] ? null : label) }, icon(name, 14));
};
const isLive = (item) => isGoing(item) || item.running === true;
/** Works, or one it started does. */
const isBusy = (item) => item.busy ?? isLive(item);

function timeOf(item) {
  if (item.status === 'running' && item.startedAt) return h('span.act-time.tnum', { dataset: { since: item.startedAt } }, duration(Date.now() - item.startedAt));
  const said = SAID[item.status];
  if (said) return h('span.act-time', { class: { denied: 'warn', error: 'bad' }[item.status] || '' }, said);
  return item.ms >= 100 ? h('span.act-time.tnum', duration(item.ms)) : null;
}

/** A row of two lines: what it is and how long it took, and what it does now or how it ended. */
const twoLines = (item, title, now, facts = '') => [
  mark(item.status),
  h('span.act-two',
    h('span.act-line', title, h('span.act-gap'), item.status === 'running' || !SAID[item.status] ? timeOf(item) : item.ms >= 100 ? h('span.act-time.tnum', duration(item.ms)) : null),
    h('span.act-line.act-under', h('span.act-does', { class: item.asks ? 'warn' : item.status === 'error' ? 'bad' : '' }, now.lead ? h('span.does-lead', now.lead) : null, targetEl(now)), facts ? h('span.act-facts', facts) : null)),
];

const counts = (add, del) => (add || del ? h('span.act-counts.tnum', { 'aria-label': `${add} added, ${del} removed` }, add ? h('span.add', `+${add}`) : null, del ? h('span.del', `−${del}`) : null) : null);

const KINDS = {
  file: {
    look: (f) => [f.version, f.kind, f.running, f.add, f.del].join(),
    main: (f) => [
      h('span.act-mark', { class: f.running ? 'is-running' : '', ...named(f.running ? f.changes.length && 'Being changed' : { created: 'New', deleted: null, changed: 'Changed' }[f.kind]) }, icon(f.running ? 'circle-dot' : { created: 'file-plus', deleted: 'trash-2' }[f.kind] || 'file-pen', 14)),
      h('span.act-title', { class: f.kind === 'deleted' ? 'gone' : '' }, f.name),
      f.dir ? h('span.act-side', h('bdi', f.dir)) : null,
      h('span.act-gap'),
      f.running && !f.changes.length ? h('span.act-time', 'Writing') : f.kind === 'deleted' ? h('span.act-time', 'Deleted') : counts(f.add, f.del),
    ],
    tip: (f) => f.path,
    body: fileBody,
    tool: (f) => (f.kind === 'deleted' ? null : ['eye', 'Preview', () => showFile(f.path)]),
    menu: (f) => [
      { label: 'Preview', icon: 'eye', disabled: f.kind === 'deleted', run: () => showFile(f.path) },
      { label: 'Open', icon: 'external-link', disabled: f.kind === 'deleted', run: () => openFile(f) },
      { label: 'Show in folder', icon: 'folder-open', disabled: f.kind === 'deleted', run: () => reveal(f) },
      { separator: true },
      { label: 'Copy path', icon: 'copy', run: () => copy(f.path, 'Path copied') },
    ],
  },
  command: {
    look: (c) => [c.status, c.exit, c.output.length].join(),
    main: (c) => [mark(c.status), h('span.act-title', { class: c.described ? '' : 'code' }, c.title), h('span.act-gap'), timeOf(c)],
    body: commandBody,
    tool: (c) => ['copy', 'Copy command', () => copy(c.code, 'Command copied')],
    menu: (c) => [
      { label: 'Copy command', icon: 'copy', run: () => copy(c.code, 'Command copied') },
      { label: 'Copy output', icon: 'clipboard', disabled: !c.output, run: () => copy(c.output, 'Output copied') },
    ],
  },
  // A command that goes on by itself: its last line, all of its output, and a way to end it.
  task: {
    two: true,
    look: (t) => [t.status, t.ms, lastLine(t)].join(),
    main: (t) => twoLines(t, h('span.act-title.code', t.title), t.status !== 'running' ? { lead: jobWords(t) } : lastLine(t) ? { lead: '', target: lastLine(t), mono: true } : { lead: 'Nothing printed yet' }),
    tip: (t) => t.code,
    press: (t) => openLook('task', t.id),
    tool: (t) => (t.status === 'running' ? ['square', 'Stop this command', () => stopTask(t)] : null),
    menu: (t) => [
      { label: 'Show all it printed', icon: 'scroll-text', run: () => openLook('task', t.id) },
      { label: 'Stop', icon: 'square', disabled: t.status !== 'running', run: () => stopTask(t) },
      { separator: true },
      { label: 'Copy command', icon: 'copy', run: () => copy(t.code, 'Command copied') },
      { label: 'Copy the last lines', icon: 'clipboard', disabled: !t.tail.length, run: () => copy(t.tail.join('\n'), 'Output copied') },
    ],
  },
  agent: {
    two: true,
    look: (a) => [a.status, a.ms, a.report.length, a.session, a.depth, factsOf(a), Object.values(nowOf(a, cwd()))].join(),
    main: (a) => twoLines(a, h('span.act-title', { dir: 'auto' }, a.title), nowOf(a, cwd()), factsOf(a).join(' · ')),
    tip: (a) => [a.title, [nowOf(a, cwd()).lead, nowOf(a, cwd()).target].filter(Boolean).join(' '), a.by && `Started by “${a.by}”`, factsOf(a).join(' · ')].filter(Boolean).join('\n'),
    folds: true,
    // One the session does not know is only told of by the chat.
    press: (a) => (a.session ? openLook('agent', a.session) : false),
    opens: (a) => !a.session,
    body: agentBody,
    tool: (a) => (a.session && a.status === 'running' ? ['square', 'Stop this helper', () => stopTask({ id: a.session })] : null),
    menu: (a) => [...(a.session ? [{ label: 'Show all it did', icon: 'message-square', run: () => openLook('agent', a.session) }, { label: 'Stop', icon: 'square', disabled: a.status !== 'running', run: () => stopTask({ id: a.session }) }, { separator: true }] : []), { label: 'Copy report', icon: 'copy', disabled: !a.report, run: () => copy(a.report, 'Report copied') }],
  },
  page: {
    look: (p) => [p.status, p.title, p.url].join(),
    main: (p) => [
      h('span.act-mark', { class: `is-${p.status === 'ok' ? 'plain' : p.status}` }, icon('globe', 14)),
      h('span.act-title', p.title || p.url.replace(/^https?:\/\/(www\.)?/, '').replace(/\/$/, '')),
      p.title ? h('span.act-side', p.host) : null,
      h('span.act-gap'),
      p.status === 'error' ? h('span.act-time.bad', whyFailed(p).word) : p.status === 'denied' ? h('span.act-time', 'Not allowed') : p.status === 'running' ? h('span.act-time', 'Opening') : null,
    ],
    tip: (p) => p.url,
    press: (p) => openPage(p.url),
    menu: (p) => [
      { label: 'Open in browser', icon: 'external-link', run: () => openPage(p.url) },
      { label: 'Copy address', icon: 'link', run: () => copy(p.url, 'Address copied') },
    ],
  },
  search: {
    look: (s) => [s.status, s.results.length].join(),
    main: (s) => [
      h('span.act-mark', { class: `is-${s.status === 'ok' ? 'plain' : s.status}` }, icon('search', 14)),
      h('span.act-title', s.query),
      h('span.act-gap'),
      h('span.act-time', { class: s.status === 'error' ? 'bad' : '' }, s.status === 'running' ? 'Searching' : s.status === 'error' ? 'Failed' : s.status === 'denied' ? 'Not allowed' : s.results.length ? count(s.results.length, 'result') : s.status === 'ok' ? 'No results' : 'Stopped'),
    ],
    opens: (s) => s.results.length > 0,
    body: (s) => (s.results.length ? h('div.act-results', s.results.map((r) => h('button.act-result', { type: 'button', title: r.url, onclick: () => openPage(r.url) }, h('span.truncate', r.title), h('span.truncate', r.host)))) : null),
    menu: (s) => [{ label: 'Copy search', icon: 'copy', run: () => copy(s.query, 'Search copied') }],
  },
};

function fileBody(file) {
  const el = h('div.act-body');
  if (file.image && file.kind !== 'deleted') {
    const box = h('button.act-picture', { type: 'button', 'aria-label': `Open ${file.name}`, onclick: () => openFile(file) });
    window.meccha
      .thumbnail({ path: file.path, size: 640 })
      .then((res) => (res && res.ok ? box.append(h('img', { src: res.dataUrl, alt: '' })) : box.replaceWith(h('p.act-note', 'No preview of this picture.'))))
      .catch(() => box.remove());
    el.append(box);
  }
  file.changes.forEach((change, i) => {
    if (file.changes.length > 1) el.append(h('p.act-label', `Change ${i + 1} of ${file.changes.length}`));
    for (const part of change.parts) el.append(diffView(part.old, part.new, { path: file.path, line: part.line }));
    if (change.partial) el.append(h('p.act-note', 'The rest of this change was too long to keep. Open the file to see it.'));
    else if (!change.parts.length && !file.image) el.append(h('p.act-note', file.kind === 'deleted' && i === file.changes.length - 1 ? 'The file was deleted.' : 'Meccha replaced the file; the lines were not kept.'));
  });
  if (!file.changes.length) el.append(h('p.act-note', 'The change appears here when it is made.'));
  return el;
}

function commandBody(cmd) {
  const cut = cmd.output.length > OUTPUT_MOST;
  const live = cmd.status === 'running';
  return h(
    'div.act-body',
    h('pre.act-code.selectable', cmd.code),
    cut ? h('p.act-note', 'Only the end of the output is shown. Copy output gives all of it.') : null,
    cmd.output
      ? h('pre.act-output.selectable', { tabindex: '0', 'aria-label': 'Output' }, cut ? cmd.output.slice(-OUTPUT_MOST) : cmd.output)
      : h('p.act-note', live ? 'The output appears here when the command ends.' : cmd.status === 'denied' ? 'It was not run: it needs your permission.' : 'No output.'),
    cmd.exit ? h('p.act-note.bad', `Ended with exit code ${cmd.exit}`) : null
  );
}

const lastLine = (task) => cleanOutput(task.tail.join('\n')).split('\n').map((l) => l.trim()).filter(Boolean).pop() || '';
const stopTask = (task) => ask(engine.stopTask((currentChat() || {}).id, task.id), 'It could not be stopped.');

function agentBody(agent) {
  return h(
    'div.act-body',
    isLive(agent) && agent.doing ? h('p.act-now', agent.doing) : null,
    agent.report ? h('div.act-report', renderMarkdown(agent.report)) : h('p.act-note', isLive(agent) ? 'The report appears here when the helper is done.' : agent.status === 'stopped' ? 'It was stopped before it could report.' : 'Its report went into the reply.'),
    agent.task ? h('details.act-task', { open: !agent.report }, h('summary', icon('chevron-right', 14), 'What it was asked'), h('p.selectable', agent.task)) : null
  );
}

// ── Rows and sections ────────────────────────────────────────────────────

function makeRow(kind, item) {
  const row = { kind: KINDS[kind], item, look: null, body: null };
  row.button = h('button.act-main', { type: 'button', onclick: () => press(row) });
  // Made once: a button that is drawn again drops the keyboard's focus. They
  // act on row.item, which by the time of a click may be a newer one.
  if (row.kind.tool) row.tool = toolButton(null, null, () => row.kind.tool(row.item)[2]());
  row.more = toolButton('ellipsis', 'More', () => showMenu(row.more, row.kind.menu(row.item), { align: 'end' }));
  row.tools = h('div.act-tools', row.tool, row.more);
  if (row.kind.folds) {
    const words = h('span');
    const fold = () => {
      const { folded } = remembered();
      if (!folded.delete(row.item.id)) folded.add(row.item.id);
      draw(true);
    };
    row.fold = h('button.act-fold.tnum.hidden', { type: 'button', onclick: fold }, words, icon('chevron-down', 14));
    row.fold.words = words;
    row.button.addEventListener('keydown', (ev) => {
      if (!row.item.under || ev.key !== (row.item.folded ? 'ArrowRight' : 'ArrowLeft')) return;
      ev.preventDefault();
      fold();
    });
  }
  row.head = h('div.act-row', row.button, row.fold, row.tools);
  row.el = h('div.act-item', { class: row.kind.two ? 'two' : '', dataset: { id: item.id }, oncontextmenu: (ev) => rowMenu(row, ev) }, row.head);
  return row;
}

function rowMenu(row, ev) {
  if (row.body && row.body.contains(ev.target)) return; // selected text keeps the usual menu
  ev.preventDefault();
  showMenu({ x: ev.clientX, y: ev.clientY }, row.kind.menu(row.item));
}

const toolButton = (name, tip, run) => h('button.icon-btn.sm', { type: 'button', 'data-tip': tip, onclick: run }, name ? icon(name, 14) : null);

function updateRow(row, item) {
  const { kind } = row;
  row.item = item;
  const look = kind.look(item);
  if (look !== row.look) {
    row.look = look;
    clear(row.button);
    append(row.button, kind.main(item));
    if (kind.tip) row.button.title = kind.tip(item);
    if (row.tool) drawTool(row, kind.tool(item));
    if (row.body) keepFocus(row.el, () => drawBody(row), row.button);
    if (canOpen(row)) row.button.setAttribute('aria-expanded', String(!!row.body));
    else row.button.removeAttribute('aria-expanded');
  }
  if (row.kind.two) row.el.style.setProperty('--depth', String(Math.min(item.depth || 0, 5)));
  if (row.fold) {
    const { under, folded } = item;
    row.fold.classList.toggle('hidden', !under);
    if (under) {
      const failed = folded && under.filter((a) => a.status === 'error').length;
      row.fold.setAttribute('aria-expanded', String(!folded));
      row.fold.setAttribute('aria-label', `${count(under.length, 'helper')} started by this one`);
      row.fold.words.textContent = !folded ? '' : failed ? `${failed} failed` : `+${under.length}`;
      row.fold.classList.toggle('bad', !!failed);
    }
  }
  const at = row.kind.two && looking();
  if (at && at.id === (item.session || item.id)) row.button.setAttribute('aria-current', 'true');
  else row.button.removeAttribute('aria-current');
  const expanded = canOpen(row) && remembered().open.has(item.id);
  if (expanded !== !!row.body) toggleBody(row, expanded);
}

const canOpen = ({ kind, item }) => !!kind.body && (!kind.opens || kind.opens(item));

function drawTool({ tool: button, button: main }, tool) {
  if (!tool && button === document.activeElement) main.focus({ preventScroll: true });
  button.classList.toggle('hidden', !tool);
  if (!tool || button.dataset.tip === tool[1]) return;
  button.dataset.tip = tool[1];
  button.replaceChildren(icon(tool[0], 14));
}

function drawBody(row) {
  const old = row.body;
  const next = row.kind.body(row.item);
  const scroll = old && old.querySelector('.act-output') ? old.querySelector('.act-output').scrollTop : 0;
  if (old) old.replaceWith(next || '');
  else if (next) row.el.append(next);
  row.body = next;
  if (scroll && next && next.querySelector('.act-output')) next.querySelector('.act-output').scrollTop = scroll;
}

function toggleBody(row, expanded) {
  if (expanded && row.kind.body) drawBody(row);
  else if (row.body) {
    row.body.remove();
    row.body = null;
  }
  row.el.classList.toggle('open', !!row.body);
  if (canOpen(row)) row.button.setAttribute('aria-expanded', String(!!row.body));
}

function press(row) {
  if (row.first) row.first();
  if (row.kind.press && row.kind.press(row.item) !== false) return;
  const { open: opened } = remembered();
  const expand = !row.body;
  if (expand) opened.add(row.item.id);
  else opened.delete(row.item.id);
  // Closing a long diff from its stuck row must not throw the list about.
  const top = row.el.getBoundingClientRect().top - ui.scroll.getBoundingClientRect().top - headHeight();
  toggleBody(row, expand);
  if (!expand && top < 0) ui.scroll.scrollTop += top;
  // What opened below the edge comes into view, as far as its row can stay.
  const below = row.el.getBoundingClientRect().bottom - ui.scroll.getBoundingClientRect().bottom;
  if (expand && below > 0) ui.scroll.scrollTop += Math.max(0, Math.min(below + 8, top));
}

const headHeight = () => (ui.sections.files.head.offsetHeight || 32);

function makeSection(id, title, limit) {
  const section = { id, limit, rows: new Map() };
  section.count = h('span.act-count.tnum');
  section.side = h('span.act-head-side');
  section.head = h(
    'button.act-head',
    {
      type: 'button',
      'aria-expanded': 'true',
      onclick: () => {
        chosen.set(id, isFolded(section));
        foldSection(section);
      },
    },
    h('span.act-head-title', title),
    section.count,
    icon('chevron-down', 14),
    h('span.act-gap'),
    section.side
  );
  section.list = h('div.act-list');
  section.more = h('button.act-more.hidden', { type: 'button', onclick: () => {
    const { all } = remembered();
    if (all.has(id)) all.delete(id);
    else all.add(id);
    draw(true);
  } });
  section.content = h('div', section.list, section.more);
  section.el = h('section.act-section.hidden', { 'aria-label': title }, section.head, section.content);
  return section;
}

/** What failed last is worth a look; what runs well under a mission or a plan is not. */
function isFolded({ id, failing, going, content }) {
  if (chosen.has(id)) return !chosen.get(id);
  // What the person reads or stands on does not close under them.
  if (content.contains(document.activeElement) || content.querySelector('.act-item.open')) return false;
  return ranked && REST.has(id) && !failing && !going;
}

function foldSection(section) {
  const closed = isFolded(section);
  section.content.classList.toggle('hidden', closed);
  section.head.setAttribute('aria-expanded', String(!closed));
}

function fill(section, items, kindOf, noun) {
  section.el.classList.toggle('hidden', !items.length);
  const all = remembered().all.has(section.id);
  // Who works is always there.
  const limit = Math.max(section.limit, items.findLastIndex(isBusy) + 1);
  const visible = all ? items : items.slice(0, limit);
  const keep = new Set(visible.map((i) => i.id));
  for (const [id, row] of section.rows) {
    if (keep.has(id)) continue;
    if (row.el.contains(document.activeElement)) section.head.focus({ preventScroll: true });
    row.el.remove();
    section.rows.delete(id);
  }
  let at = section.list.firstChild;
  let before = null;
  for (const item of visible) {
    let row = section.rows.get(item.id);
    const isNew = !row;
    if (isNew) {
      row = makeRow(kindOf(item), item);
      section.rows.set(item.id, row);
    }
    updateRow(row, item);
    if (row.kind.two) row.el.classList.toggle('rests', !!before && isBusy(before) && !isBusy(item));
    before = item;
    if (row.el === at) at = at.nextSibling;
    else if (!isNew && section.list.moveBefore) section.list.moveBefore(row.el, at); // keeps focus and scroll inside
    else section.list.insertBefore(row.el, at);
  }
  section.count.textContent = items.length || '';
  section.more.classList.toggle('hidden', items.length <= limit);
  section.more.textContent = all ? 'Show fewer' : `Show all ${items.length} ${noun}`;
}

const STEP_ICON = { pending: 'circle', in_progress: 'circle-dot', completed: 'circle-check', stopped: 'circle-x' };
const STEP_LABEL = { pending: 'To do', in_progress: 'In progress', completed: 'Done', stopped: 'Dropped' };

/** One quiet line over the helpers: how much they wrote to each other, and the way to it. */
function drawWords(section, words) {
  if (!words.length) {
    if (section.words) section.words.remove();
    section.words = null;
    return;
  }
  if (!section.words) {
    section.wordsCount = h('span.act-time.tnum');
    section.words = h('button.act-words', { type: 'button', onclick: () => openLook('words', 'words') }, h('span.act-mark', icon('message-square', 14)), h('span.act-title', 'What they write to each other'), h('span.act-gap'), section.wordsCount);
    section.list.before(section.words);
  }
  section.wordsCount.textContent = words.length;
  section.words.setAttribute('aria-current', String((looking() || {}).kind === 'words'));
}

function drawPlan(plan, working) {
  const section = ui.sections.plan;
  section.el.classList.toggle('hidden', !plan);
  if (!plan) return;
  const look = JSON.stringify([plan, working]);
  if (section.look === look) return;
  section.look = look;
  section.el.classList.toggle('idle', !working);
  section.count.textContent = `${plan.done} of ${plan.total}`;
  section.bar.style.transform = `scaleX(${plan.done / plan.total})`;
  section.list.replaceChildren(
    ...plan.steps.map((step) =>
      h(
        'div.act-step',
        { class: `is-${step.status}` },
        h('span.act-mark', { role: 'img', 'aria-label': STEP_LABEL[step.status] }, icon(STEP_ICON[step.status], 14)),
        h('span.selectable', step.status === 'in_progress' && working && step.active ? step.active : step.text)
      )
    )
  );
}

// ── What the session says of itself ──────────────────────────────────────

const stepRow = (status, text, said = STEP_LABEL[status]) => h('div.act-step', { class: `is-${status}` }, h('span.act-mark', { role: 'img', 'aria-label': said }, icon(STEP_ICON[status], 14)), h('span.selectable', text));

function drawMission(mission) {
  const section = ui.sections.mission;
  section.el.classList.toggle('hidden', !mission);
  const look = JSON.stringify(mission);
  if (!mission || section.look === look) return;
  section.look = look;
  section.count.textContent = mission.criteria.length ? `${mission.done} of ${mission.criteria.length}` : '';
  section.side.textContent = mission.phase;
  section.bar.style.transform = `scaleX(${mission.criteria.length ? mission.done / mission.criteria.length : 0})`;
  const going = !['Done', 'Stopped', 'Not reached'].includes(mission.phase);
  const paused = mission.phase === 'Paused';
  keepFocus(section.list, () =>
    section.list.replaceChildren(
      missionView(mission),
      h(
        'div.act-foot.mission-foot',
        going ? h('button.btn.sm', { type: 'button', dataset: { focusKey: 'pause' }, onclick: () => (paused ? engine.command('/mission resume') : tellMission('/mission pause')) }, icon(paused ? 'play' : 'pause', 12), paused ? 'Go on' : 'Pause') : null,
        h('button.btn.sm.quiet', { type: 'button', dataset: { focusKey: 'more' }, onclick: () => runAction('mission.show') }, 'Decide and change')
      )
    )
  , section.head);
}

async function tellMission(line) {
  const res = await runQuietly(line);
  if (!res.ok) toast(res.markdown.split('\n')[0] || 'This did not work.', { tone: 'error' });
  return res.ok;
}

const part = (label, lines) => (lines.length ? h('div.mission-part', h('p.act-label', label), lines.map((l) => h('p.selectable', { dir: 'auto' }, l))) : null);

/** What it is about, what stands in its way, what comes next, and what has to be true at the end. */
export function missionView(mission) {
  const sends = mission.sends.length ? part('May send without asking you', mission.sends.map(revealHidden)) : null;
  if (sends) {
    const back = h('button.btn.sm', { type: 'button', dataset: { focusKey: 'sends' }, onclick: async () => {
      back.setAttribute('aria-busy', 'true');
      const ok = await tellMission('/mission sending off');
      back.removeAttribute('aria-busy');
      if (!ok) return;
      const tab = (back.closest('dialog') || sends).querySelector('[role="tab"][aria-selected="true"]');
      sends.remove();
      if (tab) tab.focus();
    } }, 'Ask me each time');
    sends.append(h('div.act-foot', back));
  }
  return h(
    'div.mission-view',
    h('p.mission-goal.selectable', mission.goal),
    part('What it needs', mission.blockers),
    part('Next', mission.next),
    sends,
    mission.criteria.length ? h('div', h('p.act-label', 'Done when'), mission.criteria.map((c) => stepRow(c.status, c.text, { completed: 'Met', stopped: 'Not met', in_progress: 'Being checked', pending: 'Open' }[c.status]))) : null
  );
}

/** The helpers with all one can do about them, for another place than the panel. */
export function helperRows(helpers, close) {
  return h('div.act-list', helpers.map((helper) => {
    const row = makeRow('agent', helper);
    row.first = helper.session ? close : null;
    updateRow(row, helper);
    return row.el;
  }));
}

/** The newest picture of the chat, large; newer ones take its place. */
function openWatched(el) {
  const all = () => chatPictures(currentChat());
  const last = all().pop();
  if (last) openLarge(last, { pictures: all, from: el, follow: true });
}

function drawWeb(web) {
  const section = ui.sections.web;
  section.el.classList.toggle('hidden', !web);
  if (!web) {
    if (section.view) section.view.end();
    section.view = null;
    section.list.replaceChildren();
    return;
  }
  section.side.textContent = web.live ? 'Now' : '';
  if (!section.view) {
    section.view = webView({ onlarge: (id) => openWeb(() => webOf(currentChat()), { front: web.live ? '' : id }) });
    section.list.replaceChildren(section.view.el);
  }
  section.view.update(web);
}

function drawScreen(screen, control) {
  const section = ui.sections.screen;
  section.el.classList.toggle('hidden', !screen);
  if (!screen) {
    section.view = null;
    section.list.replaceChildren();
    return;
  }
  section.side.textContent = control || screen.live ? 'Now' : 'Seen last';
  if (section.shown === screen.view && section.view) return;
  section.shown = screen.view;
  followLarge();
  if (!section.view) {
    section.view = viewEl(screen.view, { onclick: (el) => openWatched(el) });
    section.words = h('p.act-note.selectable', { dir: 'auto' });
    section.foot = h('div.act-foot');
    section.list.replaceChildren(h('div.act-screen', section.view, section.words, section.foot));
  } else section.view.update(screen.view);
  section.words.textContent = viewWords(screen.view);
  if (section.window !== screen.view.window || !section.foot.childElementCount) {
    section.window = screen.view.window;
    section.foot.replaceChildren(...[showWindowButton(screen.view, (currentChat() || {}).id)].filter(Boolean));
  }
}

/** What draws the panel from the live session, in one string: another one is another drawing. */
const liveSignature = (live) => (live ? JSON.stringify([live.todos, live.tasks, live.agents, live.mission]) : '');

// ── Drawing ──────────────────────────────────────────────────────────────

/** What the eye is on: the open row in view, else the first row in view once the list was scrolled. */
function anchor() {
  const top = ui.scroll.getBoundingClientRect().top + headHeight();
  const bottom = top + ui.scroll.clientHeight;
  let first = null;
  for (const el of ui.scroll.querySelectorAll('.act-item')) {
    const at = el.getBoundingClientRect();
    if (!at.height || at.bottom <= top) continue;
    if (at.top >= bottom) break;
    if (el.classList.contains('open')) return { el, top: at.top };
    first = first || { el, top: at.top };
  }
  return ui.scroll.scrollTop > 0 ? first : null;
}

/** Without what stands under a helper that was folded. */
function unfolded(helpers) {
  const { folded } = remembered();
  const out = [];
  for (let i = 0; i < helpers.length; ) {
    const helper = helpers[i];
    const end = helpers.findIndex((a, n) => n > i && !(a.depth > helper.depth));
    const under = helpers.slice(i + 1, end < 0 ? helpers.length : end);
    const shut = under.length > 0 && folded.has(helper.id);
    out.push(Object.assign(helper, { under: under.length ? under : null, folded: shut }));
    i += shut ? under.length + 1 : 1;
  }
  return out;
}

function draw(force = false) {
  clearTimeout(timer);
  timer = null;
  if (!shown()) return;
  drawSides();
  if (side === 'files') return;
  const chat = currentChat();
  const messages = (chat && chat.messages) || [];
  const other = drawnChat !== chat;
  const live = chat && chat.live;
  const web = webOf(chat);
  const words = wordsOf(chat);
  const now = `${(chat && chat.id) || ''}${activitySignature(messages)}${liveSignature(live)}${webSignature(web)}${words.length}`;
  if (!force && !other && now === signature) return;
  signature = now;
  drawnAt = performance.now();

  const hold = other ? null : anchor();
  if (other) {
    if (drawnChat) remembered(drawnChat).scroll = ui.scroll.scrollTop;
    drawnChat = chat;
    for (const s of Object.values(ui.sections)) {
      s.rows.clear();
      s.look = null;
      if (s.view && s.view.end) s.view.end();
      s.view = null;
      s.list.replaceChildren();
    }
  }
  const a = activityOf(messages, { cwd: cwd() });
  const tasks = tasksOf(live);
  a.commands = notInBackground(a.commands, tasks, !!chat && worksElsewhere(chat));
  a.sources = notOnTheWeb(a.sources, web);
  const helpers = helpersOf(live, a.agents, (chat && chat.asks) || []);
  if (chat) engine.readHelpers(chat);
  const mission = missionOf(live);
  const screen = screenOf(chat);
  const plan = livePlan(live) || a.plan;
  ui.empty.classList.toggle('hidden', !a.empty || !!(tasks.length || helpers.length || mission || screen || web || plan));
  const { files, commands, agents, sources, background } = ui.sections;
  ranked = !!(mission || plan) && [tasks, a.files, a.commands, helpers, a.sources].filter((l) => l.length).length > 1;
  background.going = tasks.some(isLive);
  agents.going = helpers.some(isLive);
  background.failing = tasks.some((t) => t.status === 'error');
  agents.failing = helpers.some((g) => g.status === 'error');
  commands.failing = a.commands.length > 0 && a.commands[a.commands.length - 1].status === 'error' && !a.working;
  drawMission(mission);
  drawScreen(screen, controlOf(chat));
  drawWeb(web);
  drawPlan(plan, a.working);
  fill(background, tasks, () => 'task', 'commands');
  fill(files, a.files, () => 'file', 'files');
  clear(files.side);
  append(files.side, [counts(a.files.reduce((n, f) => n + f.add, 0), a.files.reduce((n, f) => n + f.del, 0))]);
  fill(commands, a.commands, () => 'command', 'commands');
  fill(agents, unfolded(helpers), () => 'agent', 'helpers');
  agents.count.textContent = helpers.length || '';
  drawWords(agents, words);
  fill(sources, a.sources, (s) => s.kind, 'sources');
  for (const [section, list] of [[background, tasks], [agents, helpers]]) {
    const { words, failed } = sumWords(list);
    clear(section.side);
    if (list.length > 1) append(section.side, [words, words && failed ? ', ' : '', failed ? h('span.bad', failed) : '']);
  }
  for (const section of Object.values(ui.sections)) foldSection(section);

  if (other) ui.scroll.scrollTop = remembered().scroll;
  else if (hold && hold.el.isConnected) ui.scroll.scrollTop += hold.el.getBoundingClientRect().top - hold.top;

  const counting = [...a.commands, ...helpers, ...tasks].some((i) => i.status === 'running');
  if (counting && !clock) clock = setInterval(tick, 1000);
  if (!counting) stopClock();
  tick(); // all of them at once: else one just drawn looks older than the one that started it
}

/** Which of its two sides is on the page, and how many files there are. */
function drawSides() {
  for (const [name, tab] of Object.entries(ui.tabs)) {
    tab.setAttribute('aria-selected', String(name === side));
    tab.tabIndex = name === side ? 0 : -1;
  }
  const { files } = madeIn(currentChat());
  ui.tabs.files.textContent = files.length ? `Files ${files.length.toLocaleString('en-US')}` : 'Files';
  ui.scroll.classList.toggle('hidden', side !== 'activity');
  ui.files.el.classList.toggle('hidden', side !== 'files');
}

function turnTo(name) {
  if (side === name) return;
  if (side === 'activity') remembered(drawnChat).scroll = ui.scroll.scrollTop;
  else {
    ui.files.away();
    widen(false);
  }
  side = name;
  if (!shown()) return;
  if (side === 'files') {
    stopClock();
    drawSides();
    ui.files.draw();
    if (ui.files.reads) widen(true);
  } else {
    draw(true);
    ui.scroll.scrollTop = remembered().scroll;
  }
}

/** Half the window, not more than stays readable beside it, for something to look at. */
function widen(want) {
  if (want && open && !isOverlay()) {
    wide = true;
    setWidth(Math.round(Math.max(prefs().panelWidth, window.innerWidth / 2)));
  } else if (!want && wide) {
    wide = false;
    setWidth(clampWidth(prefs().panelWidth));
  }
}

function tick() {
  for (const el of ui.scroll.querySelectorAll('.act-time[data-since]')) el.textContent = duration(Date.now() - el.dataset.since);
}

function stopClock() {
  clearInterval(clock);
  clock = null;
}

const drawAgain = () => shown() && draw(true);

// A reply sends up to 200 events a second; the panel follows a few
// times a second. After a quiet moment the first of them is drawn at once.
function drawSoon() {
  if (!timer && shown()) timer = setTimeout(draw, Math.max(0, drawnAt + 120 - performance.now()));
}

function flash(el) {
  el.classList.remove('found');
  void el.offsetWidth; // start the animation again
  el.classList.add('found');
}

/** Bring a section to the top; one with nothing in it says so. */
function showSection(id) {
  const section = ui.sections[id];
  draw(true);
  if (!section || section.el.classList.contains('hidden')) {
    toast(NOTHING[id] || 'There is nothing to show here yet.');
    return;
  }
  chosen.set(id, true);
  foldSection(section);
  ui.scroll.scrollTop += section.el.getBoundingClientRect().top - ui.scroll.getBoundingClientRect().top;
  section.head.focus({ preventScroll: true });
  flash(section.head);
}

const NOTHING = {
  mission: 'This chat has no mission. Type /mission and what should be reached to begin one.',
  background: 'Nothing runs in the background.',
  agents: 'No helpers have worked in this chat.',
  plan: 'Meccha keeps no list of steps in this chat.',
  screen: 'Meccha has not looked at the screen or a page in this chat.',
  web: 'Meccha has not searched the web in this chat.',
};

function showFocus(focus) {
  if (!focus) return;
  if (focus.section) {
    showSection(focus.section);
    return;
  }
  const path = focus.path ? pathInfo(String(focus.path), cwd()).key : null;
  const id = path || focus.id;
  if (!id) return;
  const chat = currentChat();
  const a = activityOf((chat && chat.messages) || [], { cwd: cwd() });
  a.agents = helpersOf(chat && chat.live, a.agents, (chat && chat.asks) || []);
  const where = ['files', 'commands', 'agents', 'sources'].find((s) => a[s].some((i) => i.id === id));
  if (!where) return;
  const section = ui.sections[where];
  const mine = remembered();
  mine.open.add(id);
  if (a[where].findIndex((i) => i.id === id) >= section.limit) mine.all.add(where);
  chosen.set(where, true);
  foldSection(section);
  draw(true);
  const row = section.rows.get(id);
  if (!row) return;
  ui.scroll.scrollTop += row.el.getBoundingClientRect().top - ui.scroll.getBoundingClientRect().top - headHeight() - 4;
  row.button.focus({ preventScroll: true });
  flash(row.head);
}

// ── Opening, closing, width ──────────────────────────────────────────────

let returnFocus = null;
let changedAt = 0;
let wide = false; // half the window, for a picture; until the panel closes or is dragged

function apply({ open: want, focus, file, files } = {}) {
  changedAt = performance.now();
  const next = want === undefined ? true : !!want;
  const panel = $('panel');
  if (next && (file || files)) turnTo('files');
  else if (next && focus) turnTo('activity');
  if (next !== open) {
    open = next;
    if (open) returnFocus = document.activeElement;
    show();
    if (open && isOverlay() && !focus) ui.close.focus({ preventScroll: true });
    if (!open && (panel.contains(document.activeElement) || document.activeElement === document.body)) giveFocusBack();
  }
  // Watching needs room: half the window, not more than stays readable beside it.
  if (open && focus && focus.wide) widen(true);
  else if (!open) widen(false);
  if (open && file) ui.files.show(file);
  else if (open) showFocus(focus);
  cover();
}

function giveFocusBack() {
  const to = returnFocus;
  returnFocus = null;
  if (to && to !== document.body) to.focus();
  if (!to || document.activeElement !== to) focusHome();
}

/**
 * Lying over the chat, the panel closes it to the keyboard too. The focus goes
 * in without scrolling: the panel is still sliding in from outside the window.
 */
function cover() {
  const chat = $('chat-view');
  const over = shown() && isOverlay();
  $('panel').classList.toggle('overlay', over);
  if (chat.inert === over) return;
  chat.inert = over;
  const at = document.activeElement;
  if (!over || !(chat.contains(at) || at === document.body)) return;
  if (chat.contains(at)) returnFocus = at;
  ui.close.focus({ preventScroll: true });
}

function show() {
  const panel = $('panel');
  const visible = shown();
  if (visible === !panel.classList.contains('hidden')) return;
  if (!visible) {
    if (side === 'activity') remembered(drawnChat).scroll = ui.scroll.scrollTop;
    else ui.files.away();
    panel.classList.add('hidden');
    stopClock();
    cover();
    return;
  }
  panel.classList.remove('hidden');
  // The room is made at once and only the panel moves: the conversation
  // finds its new width one time, not on every frame.
  cover();
  if (side === 'files') {
    drawSides();
    ui.files.draw();
    return;
  }
  // Hidden, the list forgot its place; draw() is about to note it for the chat it showed.
  if (drawnChat && drawnChat !== currentChat()) ui.scroll.scrollTop = remembered(drawnChat).scroll;
  const place = remembered().scroll;
  draw(true);
  ui.scroll.scrollTop = place;
}

const clampWidth = (w) => Math.round(Math.min(MAX, Math.max(MIN, Number(w) || DEFAULT_PREFS.panelWidth)));

function setWidth(width) {
  document.documentElement.style.setProperty('--panel', `min(${width}px, calc(100vw - 56px))`);
  ui.handle.setAttribute('aria-valuenow', String(width));
}

function installHandle() {
  const { handle } = ui;
  let from = null;
  let width = 0;
  handle.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    from = { x: ev.clientX, width: $('panel').offsetWidth };
    width = clampWidth(from.width);
    handle.setPointerCapture(ev.pointerId);
    handle.classList.add('dragging');
    ev.preventDefault();
  });
  handle.addEventListener('pointermove', (ev) => {
    if (!from) return;
    width = clampWidth(from.width + from.x - ev.clientX);
    setWidth(width);
  });
  const end = () => {
    if (!from) return;
    from = null;
    handle.classList.remove('dragging');
    wide = false;
    setPref('panelWidth', width);
  };
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
  handle.addEventListener('dblclick', () => setPref('panelWidth', DEFAULT_PREFS.panelWidth));
  handle.addEventListener('keydown', (ev) => {
    const step = { ArrowLeft: 16, ArrowRight: -16 }[ev.key];
    if (!step) return;
    ev.preventDefault();
    setPref('panelWidth', clampWidth(clampWidth(prefs().panelWidth) + step));
  });
}

export function installPanel() {
  const sections = {
    mission: makeSection('mission', 'Mission', Infinity),
    screen: makeSection('screen', 'Screen', Infinity),
    web: makeSection('web', 'On the web', Infinity),
    plan: makeSection('plan', 'Plan', Infinity),
    agents: makeSection('agents', 'Helpers', 10),
    background: makeSection('background', 'In the background', 10),
    files: makeSection('files', 'Files', 40),
    commands: makeSection('commands', 'Commands', 10),
    sources: makeSection('sources', 'Sources', 12),
  };
  for (const s of [sections.plan, sections.mission]) {
    s.bar = h('span');
    s.list.before(h('div.act-progress', { 'aria-hidden': 'true' }, s.bar));
  }
  const way = (section, id, words) => section.content.append(h('div.act-way', h('button.btn.sm.quiet', { type: 'button', onclick: () => runAction(id) }, words)));
  way(sections.files, 'changes.show', 'Review or commit');
  way(sections.agents, 'team.show', 'Write to one, see the team');
  const close = () => emit('panel', { open: false });
  ui = {
    sections,
    gap: h('span.act-gap'),
    close: h('button.icon-btn.sm', { type: 'button', 'data-tip': 'Close', 'data-keys': 'mod+j', onclick: close }, icon('x')),
    handle: h('div.panel-handle', { role: 'separator', tabindex: '0', 'aria-orientation': 'vertical', 'aria-label': 'Width of the activity panel', 'aria-valuemin': MIN, 'aria-valuemax': MAX }),
    empty: h('div.panel-empty.hidden', icon('activity', 20), h('h3', 'Nothing here yet'), h('p', 'When Meccha works in this chat, you can follow its plan, the files it changes, the commands it runs and the pages it reads here.')),
  };
  ui.scroll = h('div.panel-scroll', ui.empty, Object.values(sections).map((s) => s.el));
  const tab = (name, words) => h('button.panel-tab', { type: 'button', role: 'tab', onclick: () => turnTo(name) }, words);
  ui.tabs = { activity: tab('activity', 'Activity'), files: tab('files', 'Files') };
  const turns = (ev) => {
    if (!['ArrowLeft', 'ArrowRight'].includes(ev.key)) return;
    ev.preventDefault();
    turnTo(side === 'files' ? 'activity' : 'files');
    ui.tabs[side].focus();
  };
  ui.files = filesView({ wide: widen });
  $('panel').append(h('div.panel-inner', ui.handle, h('header.panel-head', h('div.panel-tabs', { role: 'tablist', 'aria-label': 'What the panel shows', onkeydown: turns }, ui.tabs.activity, ui.tabs.files), ui.gap, ui.close), ui.scroll, ui.files.el));
  drawSides();
  setWidth(clampWidth(prefs().panelWidth));
  installHandle();

  action({ id: 'panel.toggle', title: 'Show or hide activity', group: 'View', icon: 'panel-right', keys: 'mod+j', run: () => emit('panel', { open: !open }) });
  action({ id: 'panel.show', title: 'Show a part of the activity', group: 'View', hidden: true, run: (section, { wide: roomy = false } = {}) => emit('panel', { open: true, focus: { section: section === 'tasks' ? 'background' : section, wide: roomy } }) });

  action({ id: 'files.show', title: 'Show the files Meccha made', group: 'View', icon: 'files', run: () => emit('panel', { open: true, files: true }) });

  // Links and copy buttons inside a helper's report.
  ui.scroll.addEventListener('click', (ev) => {
    const link = ev.target.closest('.act-report [data-link], .act-report .code-copy');
    if (!link) return;
    ev.preventDefault();
    ev.stopPropagation();
    if (link.dataset.link) openPage(link.dataset.link);
    else copy(decodeURIComponent(link.dataset.code || ''), 'Code copied');
  });
  // Beside the chat Esc closes the panel from inside it; over the chat, from
  // the top bar and from nowhere too, but not from what lies above the panel.
  document.addEventListener('keydown', (ev) => {
    if (controlOf(currentChat())) return; // Esc stops Meccha then (composer.js)
    if (ev.key !== 'Escape' || ev.defaultPrevented || ev.isComposing || !shown() || menuIsOpen() || dialogIsOpen()) return;
    const over = isOverlay() && !('sidebarOver' in document.documentElement.dataset);
    if (!over && !$('panel').contains(ev.target)) return;
    ev.preventDefault();
    close();
  });
  // Lying over the chat, it goes away when the chat is clicked, unless that click just asked for it.
  $('content').addEventListener('click', (ev) => {
    if (!shown() || !isOverlay() || $('panel').contains(ev.target) || performance.now() - changedAt < 80) return;
    close();
  });
  window.addEventListener('resize', cover);

  on('panel', apply);
  on('look', (what) => what !== 'changed' && drawAgain());
  on('ask', (chatId) => chatId === (currentChat() || {}).id && drawAgain());
  on('live', (chatId) => chatId === (currentChat() || {}).id && drawSoon());
  on('words', ({ chatId }) => chatId === (currentChat() || {}).id && drawSoon());
  on('web', ({ chatId }) => chatId === (currentChat() || {}).id && drawSoon());
  on('made', (chatId) => chatId === (currentChat() || {}).id && shown() && drawSides());
  on('chat', () => {
    draw();
    if (shown() && side === 'files') ui.files.draw();
  });
  on('message', ({ chatId }) => chatId === (currentChat() || {}).id && drawSoon());
  on('finished', ({ chatId }) => chatId === (currentChat() || {}).id && draw());
  on('message', ({ chatId }) => side === 'files' && shown() && chatId === (currentChat() || {}).id && ui.files.follow());
  on('prefs', ({ key, value }) => key === 'panelWidth' && setWidth(clampWidth(value)));
}
