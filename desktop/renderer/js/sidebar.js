// The left side of the window: new chat, search, one list of everything said
// in every folder, settings. Rows are kept and changed in place: a reply that
// runs, a new title or a chat that moves up touches only its own row.
import { state, prefs, appInfo, baseName, currentChat, setPref, persist } from './state.js';
import { on } from './bus.js';
import { action, runAction } from './actions.js';
import { needsCount } from './activity.js';
import { crewOfChat } from './crew.js';
import { isRunning } from './chat/engine.js';
import { allSessionsIn, linkedSessions, reading, sessionFolders, refreshSessions } from './sessions.js';
import { update, advanceUpdate } from './updates.js';
import { listModel, chatEntry, chatOrder, folderKey, cutEntries, neighbour, nextLimit, briefTime, PAGE } from './chat-list.js';
import {
  tryAction, goToChat, goToSession, renameChat, togglePin, exportChat, deleteChat, goOnInCopy, hiddenSessions, hideFromList, deleteChatForGood, chatMenu, sessionMenu,
  newChatIn, openFolder, folderOf, renameFolder, moveFolder, removeFolder, folderMenu, editInPlace,
} from './chat-actions.js';
import { logoMark } from './logo.js';
import { showMenu } from './ui/menu.js';
import { openDialog } from './ui/dialog.js';
import { keysEl } from './ui/keys.js';
import { icon } from './ui/icon.js';
import { focusHome } from './ui/focus.js';
import { $, h } from './ui/dom.js';
import { openAsks } from './composer/ask-rules.js';

const MIN = 220;
const MAX = 420;
const NORMAL = 272;
const NARROW = matchMedia('(max-width: 899px)');

const root = document.documentElement;
const limits = new Map(); // folder path → rows shown
const OTHERS = 'others'; // in `limits`: how many of the other folders
const rows = new Map(); // key → row
const folders = new Map(); // folder path → { row, group, more, empty, el }
const infoOf = new WeakMap(); // row element → what it stands for
let model = { pinned: [], folders: [] };
let ui = null;
let lastChat = null;

// ── Rows ─────────────────────────────────────────────────────────────────

/** Put `nodes` into `parent` in this order, moving as few as possible. */
function arrange(parent, nodes) {
  const wanted = new Set(nodes);
  for (const el of [...parent.children]) if (!wanted.has(el)) el.remove();
  let at = parent.firstElementChild;
  for (const el of nodes) {
    if (el === at) at = at.nextElementSibling;
    else if (el.isConnected && parent.moveBefore) parent.moveBefore(el, at); // keeps focus and hover
    else parent.insertBefore(el, at);
  }
}

const moreButton = () => h('button.icon-btn.sm.side-act', { type: 'button', tabindex: '-1', dataset: { act: 'more' }, 'aria-label': 'More', 'aria-haspopup': 'menu' }, icon('ellipsis'));

function makeRow(entry) {
  const mark = h('span.side-mark');
  const title = h('span.side-title', { dir: 'auto' });
  const time = h('span.side-time.tnum');
  const crew = h('span.side-crew.tnum.hidden');
  const el = h('div.side-row.chat-row', { role: 'treeitem', tabindex: '-1', 'aria-level': '2', dataset: { key: entry.key } }, mark, title, h('span.side-end', crew, time, moreButton()));
  return { el, mark, title, time, crew, seen: {}, entry };
}

function markOf(entry, open) {
  if (entry.kind === 'session') return 'session';
  if (openAsks(entry.chat.asks).length) return 'asks';
  if (isRunning(entry.id)) return open ? 'here' : 'running';
  if (entry.chat.unread && !open) {
    const last = entry.chat.messages[entry.chat.messages.length - 1];
    return last && last.role === 'assistant' && last.error ? 'failed' : 'unread';
  }
  return entry.chat.incognito ? 'incognito' : '';
}

const MARKS = {
  asks: () => icon('circle-help', 14, 2),
  session: () => icon('history', 14),
  incognito: () => icon('hat-glasses', 14),
  running: () => icon('circle-dashed', 14, 2),
  here: () => icon('circle-dashed', 14, 2),
  unread: () => h('span.side-dot'),
  failed: () => icon('triangle-alert', 14, 2),
};
const MARK_WORDS = { asks: 'Meccha asks you something', session: 'Saved chat', incognito: 'Incognito', running: 'Meccha is working', here: 'Meccha is working', unread: 'New reply', failed: 'The reply ended with an error' };

function drawMark(el, mark) {
  el.dataset.mark = mark;
  el.replaceChildren(...(MARKS[mark] ? [MARKS[mark](), h('span.sr-only', `${MARK_WORDS[mark]}: `)] : []));
}

/** Who works for this chat stands where its time did: that is now. */
function drawCrew(row) {
  const { helpers, jobs, words } = row.entry.kind === 'chat' ? crewOfChat(row.entry.id) : { words: '' };
  if (row.crewed === words) return;
  row.crewed = words;
  row.crew.classList.toggle('hidden', !words);
  row.time.classList.toggle('hidden', !!words);
  const many = (name, n) => (n ? h('span.side-many', { 'aria-hidden': 'true' }, icon(name, 12), String(n)) : null);
  row.crew.replaceChildren(...(words ? [many('users', helpers), many('square-terminal', jobs), h('span.sr-only', `${words} at work`)].filter(Boolean) : []));
  row.crew.title = words;
}

/** Write only what differs from last time. */
function drawRow(row, entry, currentId, now) {
  row.entry = entry;
  infoOf.set(row.el, row);
  const open = entry.kind === 'chat' && entry.id === currentId;
  const next = { title: entry.title, time: briefTime(entry.at, now), mark: markOf(entry, open), open };
  const { seen } = row;
  if (seen.title !== next.title) row.title.textContent = next.title;
  if (seen.time !== next.time) row.time.textContent = next.time;
  if (seen.mark !== next.mark) drawMark(row.mark, next.mark);
  if (seen.open !== next.open) {
    row.el.setAttribute('aria-selected', String(open));
    row.el.classList.toggle('selected', open);
  }
  row.el.classList.toggle('unread', next.mark === 'unread' || next.mark === 'failed');
  row.seen = next;
  drawCrew(row);
  return row.el;
}

function rowFor(entry, currentId, now) {
  let row = rows.get(entry.key);
  if (!row) rows.set(entry.key, (row = makeRow(entry)));
  return drawRow(row, entry, currentId, now);
}

function makeFolder(ws) {
  const mark = h('span.side-mark.folder-mark', icon('folder'), icon('chevron-right', 14, 2));
  const title = h('span.side-title', { dir: 'auto' });
  const inside = h('span.side-inside');
  const el = h(
    'div.side-row.folder-row',
    { role: 'treeitem', tabindex: '-1', 'aria-level': '1', dataset: { key: `folder:${ws.path}` } },
    mark,
    title,
    h('span.side-end', inside, moreButton(), h('button.icon-btn.sm.side-act', { type: 'button', tabindex: '-1', dataset: { act: 'new', tip: 'New chat here' }, 'aria-label': 'New chat here' }, icon('plus')))
  );
  const group = h('div.side-group', { role: 'group' });
  const more = h('div.side-row.more-row', { role: 'treeitem', tabindex: '-1', 'aria-level': '2', dataset: { key: `more:${ws.path}` } }, h('span.side-mark'), h('span.side-title'), h('span.side-end', h('span.side-time.tnum')));
  const empty = h('div.side-empty');
  const folder = { ws, row: { el, title, inside, mark }, group, more, empty, el: h('div.side-folder', { role: 'presentation' }, el, group), seen: {} };
  infoOf.set(el, { folder });
  infoOf.set(more, { more: folder });
  return folder;
}

// A path has no spaces to break at in a tooltip.
const breakable = (path) => path.replace(/([\\/])/g, '$1\u200b');

function drawFolder(part, currentId, now) {
  const { ws, chats, count, shown, more, open } = part;
  let folder = folders.get(ws.path);
  if (!folder) folders.set(ws.path, (folder = makeFolder(ws)));
  folder.ws = ws;
  const { row, seen } = folder;
  const mark = open ? '' : chats.map((c) => markOf(chatEntry(c), false)).filter((m) => m && m !== 'incognito').sort()[0] || '';
  const current = folderKey(ws.path) === folderKey(state.activeWorkspace);
  if (seen.name !== ws.name) {
    row.title.textContent = ws.name;
    row.title.dataset.tip = breakable(ws.path); // not on the row: an open one shows no tip
    folder.group.setAttribute('aria-label', ws.name);
  }
  if (seen.open !== open) {
    row.el.setAttribute('aria-expanded', String(open));
    folder.el.classList.toggle('closed', !open);
    row.mark.firstChild.replaceWith(icon(open ? 'folder-open' : 'folder'));
  }
  if (seen.current !== current) row.el.classList.toggle('current', current);
  if (seen.mark !== mark) drawMark(row.inside, mark);
  const less = !more && shown.length > PAGE && (limits.get(ws.path) || PAGE) > PAGE;
  const moreText = more ? 'Show more' : less ? 'Show less' : '';
  if (seen.moreText !== moreText) folder.more.querySelector('.side-title').textContent = moreText;
  if (seen.more !== more) folder.more.querySelector('.side-time').textContent = more || '';
  folder.seen = { name: ws.name, open, current, mark, moreText, more };
  if (open) {
    // Nothing is said to be missing before it was looked for.
    const list = shown.map((e) => rowFor(e, currentId, now));
    if (!count && reading.done) {
      const gone = allSessionsIn(ws.path).some((s) => hiddenSessions().includes(s.id));
      if (seen.gone !== gone || !folder.empty.hasChildNodes()) folder.empty.replaceChildren(gone ? h('button', { type: 'button', onclick: () => runAction('chat.removed') }, 'Show removed chats') : 'No chats yet');
      folder.seen.gone = gone;
      list.push(folder.empty);
    }
    if (moreText) list.push(folder.more);
    arrange(folder.group, list);
  } else arrange(folder.group, []);
  return folder.el;
}

// ── The list ─────────────────────────────────────────────────────────────

// Folders nobody opened here: each keeps its object while the window is open.
const otherFolders = new Map();
function workspaceOf(path) {
  if (!otherFolders.has(path)) otherFolders.set(path, { path, name: baseName(path) || path, collapsed: true });
  return otherFolders.get(path);
}

let queued = 0;
const renderSoon = () => {
  if (!queued) queued = requestAnimationFrame(render);
};

const isLost = () => !document.activeElement || document.activeElement === document.body;

function render() {
  cancelAnimationFrame(queued);
  queued = 0;
  const had = ui.list.contains(document.activeElement) && document.activeElement.closest('[role="treeitem"]');
  const at = had ? visibleRows().indexOf(had) : -1;
  draw();
  if (!had || !isLost()) return;
  // The row with the keyboard moved elsewhere, or is gone: then the next one.
  const all = visibleRows();
  focusRow(had.isConnected ? had : all[Math.min(at, all.length - 1)]);
}

function draw() {
  const now = Date.now();
  const chat = currentChat();
  const currentId = chat ? chat.id : null;
  model = listModel({ workspaces: state.workspaces, chats: state.chats, sessionsIn: allSessionsIn, sessionFolders: sessionFolders(), removed: state.removedFolders, workspaceOf, hidden: [...hiddenSessions(), ...linkedSessions()], limits, currentId: chat && chat.id });

  const waits = needsCount(Object.values(state.chats));
  ui.needs.classList.toggle('hidden', !waits);
  ui.needs.lastChild.textContent = waits;
  ui.needs.setAttribute('aria-label', `Needs you: ${waits} ${waits === 1 ? 'thing' : 'things'}`);
  ui.pinned.classList.toggle('hidden', !model.pinned.length);
  arrange(ui.pinnedRows, model.pinned.map((e) => rowFor(e, currentId, now)));
  arrange(ui.folders, model.folders.map((part) => drawFolder(part, currentId, now)));
  const others = cutEntries(model.others, limits.get(OTHERS) || PAGE);
  ui.others.classList.toggle('hidden', !model.others.length);
  arrange(ui.otherFolders, others.shown.map((part) => drawFolder(part, currentId, now)));
  ui.moreOthers.classList.toggle('hidden', !others.more);
  ui.moreOthers.querySelector('.side-time').textContent = others.more || '';

  const live = new Set([...model.pinned, ...[...model.folders, ...others.shown].flatMap((f) => (f.open ? f.shown : []))].map((e) => e.key));
  for (const key of rows.keys()) if (!live.has(key)) rows.delete(key);
  const drawn = new Set([...model.folders, ...others.shown].map((f) => f.ws.path));
  for (const path of folders.keys()) if (!drawn.has(path)) folders.delete(path);
  keepOneTabStop(currentId);
}

function updateTimes() {
  if (document.hidden) return;
  const now = Date.now();
  for (const row of rows.values()) {
    const time = briefTime(row.entry.at, now);
    if (time === row.seen.time) continue;
    row.seen.time = time;
    row.time.textContent = time;
  }
}

const visibleRows = () => [...ui.list.querySelectorAll('[role="treeitem"]:not(.hidden)')];

function keepOneTabStop(currentId) {
  const now = ui.list.querySelector('[tabindex="0"]');
  if (now && now === document.activeElement) return;
  const wanted = (currentId && rows.get(currentId) && rows.get(currentId).el) || now || ui.list.querySelector('[role="treeitem"]');
  if (wanted === now) return;
  if (now) now.tabIndex = -1;
  if (wanted) wanted.tabIndex = 0;
}

function focusRow(el) {
  if (!el) return;
  const now = ui.list.querySelector('[tabindex="0"]');
  if (now) now.tabIndex = -1;
  el.tabIndex = 0;
  el.focus();
}

function toggleFolder(folder, open = !!folder.ws.collapsed) {
  folder.ws.collapsed = !open;
  if (!open) limits.delete(folder.ws.path);
  persist();
  render();
}

function showMore(folder) {
  const path = folder.ws.path;
  const before = visibleRows().indexOf(folder.more);
  const had = folder.more === document.activeElement;
  if (folder.seen.moreText === 'Show less') limits.delete(path);
  else limits.set(path, nextLimit(limits.get(path) || PAGE));
  render();
  // From the keyboard, go on at the first of the new rows.
  if (had) focusRow(limits.has(path) ? visibleRows()[before] : folder.row.el);
}

function showMoreOthers() {
  const at = visibleRows().indexOf(ui.moreOthers);
  const had = ui.moreOthers === document.activeElement;
  limits.set(OTHERS, nextLimit(limits.get(OTHERS) || PAGE));
  render();
  if (had) focusRow(visibleRows()[at]);
}

// ── What a row does ──────────────────────────────────────────────────────

function openRow(el, { stay = false } = {}) {
  const info = infoOf.get(el);
  if (!info) return;
  if (info.folder) toggleFolder(info.folder);
  else if (info.others) showMoreOthers();
  else if (info.more) showMore(info.more);
  else if (info.entry.kind === 'chat') {
    if (!stay) closeOverlay(); // first: nothing under it takes the keyboard
    goToChat(info.entry.id);
    if (stay) focusRow(el);
  } else {
    el.classList.add('opening');
    goToSession(info.entry.id, info.entry.path).then((ok) => {
      el.classList.remove('opening');
      if (!ok || !root.hasAttribute('data-sidebar-over')) return;
      closeOverlay();
      focusHome();
    });
  }
}

function renameRow(el) {
  const info = infoOf.get(el);
  if (!info || info.more || (info.entry && info.entry.kind !== 'chat') || (info.folder && !state.workspaces.includes(info.folder.ws))) return;
  const title = info.folder ? info.folder.row.title : info.title;
  el.classList.add('renaming');
  const save = info.folder ? (text) => renameFolder(info.folder.ws, text) : (text) => renameChat(info.entry.id, text);
  editInPlace(title, info.folder ? info.folder.ws.name : info.entry.title, save, (byKey) => {
    el.classList.remove('renaming');
    if (byKey) focusRow(el);
  });
}

function menuOf(el) {
  const info = infoOf.get(el);
  if (!info || info.more) return null;
  if (info.folder) return folderMenu(info.folder.ws, { rename: () => renameRow(el), remove: () => removeRow(el), move: true });
  if (info.entry.kind === 'chat') return chatMenu(info.entry.chat, { rename: () => renameRow(el), remove: () => removeRow(el) });
  return sessionMenu(info.entry.session, info.entry.path, { remove: () => removeRow(el) });
}

function openMenu(el, anchor, options) {
  const items = menuOf(el);
  if (!items) return;
  el.classList.add('menu-open');
  const shown = showMenu(anchor, items, { ...options, onClose: () => el.classList.remove('menu-open') });
  if (!shown) el.classList.remove('menu-open');
}

function removeRow(el) {
  const info = infoOf.get(el);
  if (!info || info.more) return;
  if (info.folder) {
    const item = folderMenu(info.folder.ws, { rename: null, move: true }).find((i) => i.icon === 'folder-x');
    if (!item.disabled) removeFolder(info.folder.ws);
    render();
  } else if (info.entry.kind === 'chat') {
    deleteChat(info.entry.id).then(render);
  } else {
    hideFromList(info.entry.session, info.entry.path);
    render();
  }
}

function onListKey(ev) {
  const el = ev.target.closest('[role="treeitem"]');
  if (!el || ev.target !== el || ev.ctrlKey || ev.metaKey) return;
  const all = visibleRows();
  const at = all.indexOf(el);
  const info = infoOf.get(el);
  const step = (to) => focusRow(all[Math.min(Math.max(to, 0), all.length - 1)]);
  if (ev.key === 'ContextMenu' || (ev.key === 'F10' && ev.shiftKey)) {
    openMenu(el, el.querySelector('[data-act="more"]') || el, { align: 'end' });
  } else if (ev.altKey || ev.shiftKey) return;
  else if (ev.key === 'ArrowDown') step(at + 1);
  else if (ev.key === 'ArrowUp') step(at - 1);
  else if (ev.key === 'Home') step(0);
  else if (ev.key === 'End') step(all.length - 1);
  else if (ev.key === 'Enter') openRow(el);
  else if (ev.key === ' ') openRow(el, { stay: true });
  else if (ev.key === 'F2') renameRow(el);
  else if (ev.key === 'Delete' || (ev.key === 'Backspace' && appInfo.platform === 'darwin')) removeRow(el);
  else if (ev.key === 'ArrowRight') {
    if (info.folder && info.folder.ws.collapsed) toggleFolder(info.folder, true);
    else if (info.folder) step(at + 1);
  } else if (ev.key === 'ArrowLeft') {
    if (info.folder) toggleFolder(info.folder, false);
    else {
      const folder = el.closest('.side-folder');
      if (folder) focusRow(folder.firstElementChild);
    }
  } else if (ev.key.length === 1 && /\S/.test(ev.key)) {
    // Letters go to the next row that begins with them.
    const letter = ev.key.toLowerCase();
    const hit = [...all.slice(at + 1), ...all.slice(0, at)].find((r) => r.querySelector('.side-title').textContent.trim().toLowerCase().startsWith(letter));
    if (hit) focusRow(hit);
  } else return;
  ev.preventDefault();
}

// ── Folders change places by dragging ────────────────────────────────────

let justDragged = false;

function startFolderDrag(ev, folder) {
  if (state.workspaces.length < 2) return;
  const startY = ev.clientY;
  const line = h('div.side-drop');
  let to = -1;
  let started = false;
  let y = startY;
  let frame = 0;
  const at = () => {
    const boxes = [...ui.folders.children].map((el) => el.getBoundingClientRect());
    to = boxes.filter((b) => y > b.top + b.height / 2).length;
    const from = state.workspaces.indexOf(folder.ws);
    const stays = to === from || to === from + 1;
    const top = ui.folders.getBoundingClientRect().top;
    line.style.transform = `translateY(${Math.round((to < boxes.length ? boxes[to].top : boxes[boxes.length - 1].bottom) - top - 1)}px)`;
    line.classList.toggle('hidden', stays);
  };
  const scroll = () => {
    const box = ui.list.getBoundingClientRect();
    const by = y < box.top + 28 ? -7 : y > box.bottom - 28 ? 7 : 0;
    if (by) {
      ui.list.scrollTop += by;
      at();
    }
    frame = requestAnimationFrame(scroll);
  };
  const move = (e) => {
    y = e.clientY;
    if (!started) {
      if (Math.abs(y - startY) < 6) return;
      started = true;
      ui.list.classList.add('dragging');
      folder.el.classList.add('dragged');
      ui.dropHost.append(line);
      frame = requestAnimationFrame(scroll);
    }
    at();
  };
  const end = (keep) => {
    for (const [name, fn] of Object.entries(handlers)) window.removeEventListener(name, fn, true);
    cancelAnimationFrame(frame);
    if (!started) return;
    line.remove();
    ui.list.classList.remove('dragging');
    folder.el.classList.remove('dragged');
    justDragged = true;
    setTimeout(() => (justDragged = false));
    if (keep && to >= 0) moveFolder(folder.ws, to);
  };
  const handlers = {
    pointermove: move,
    pointerup: () => end(true),
    pointercancel: () => end(false),
    blur: () => end(false),
    keydown: (e) => {
      if (e.key !== 'Escape' || !started) return;
      e.preventDefault();
      e.stopPropagation();
      end(false);
    },
  };
  for (const [name, fn] of Object.entries(handlers)) window.addEventListener(name, fn, true);
}

// ── Open, closed, how wide ───────────────────────────────────────────────

const sidebarShown = () => (NARROW.matches ? root.hasAttribute('data-sidebar-over') : !prefs().sidebarCollapsed);

function slide(el, from) {
  const ms = parseFloat(getComputedStyle(root).getPropertyValue('--t-slow')) || 0;
  if (el && ms) el.animate([{ transform: `translateX(${from}px)` }, { transform: 'none' }], { duration: ms, easing: 'cubic-bezier(0.2, 0, 0, 1)' });
}

// The button that hides the sidebar goes with it, and the one that shows it
// goes when it is back: the keyboard passes from one to the other, or back to
// the row it was on.
let sidebarFocus = null;
const canFocus = (el) => !!el && el.isConnected && !!el.getClientRects().length && getComputedStyle(el).visibility !== 'hidden';

let lastFocus = null;
document.addEventListener('focusin', (ev) => (lastFocus = ev.target));

function passFocus(shown) {
  // A button that is gone already has dropped the keyboard before anybody was told.
  const at = document.activeElement === document.body && lastFocus && !canFocus(lastFocus) ? lastFocus : document.activeElement;
  if (ui.side.contains(at)) {
    if (shown) return;
    sidebarFocus = at;
  } else if (!at || !at.matches('.topbar-open')) return;
  const to = (shown ? [sidebarFocus, ui.hide] : [document.querySelector('.topbar-open')]).find(canFocus);
  if (to) to.focus({ preventScroll: true });
  else focusHome();
}

function applyCollapsed(collapsed, animate) {
  if ((root.dataset.sidebar === 'collapsed') === collapsed) return;
  if (collapsed) root.dataset.sidebar = 'collapsed';
  else delete root.dataset.sidebar;
  if (!NARROW.matches) passFocus(!collapsed);
  if (!animate || NARROW.matches) return;
  // The sidebar slides over the page (shell.css). The page gets its new width
  // at once and only glides to its new middle, so nothing reflows on the way.
  const by = (collapsed ? 1 : -1) * ui.side.offsetWidth;
  slide($('chat-view'), by / 2);
  slide(document.querySelector('.topbar-lead'), by);
}

let overlayFocus = null;
function openOverlay() {
  overlayFocus = document.activeElement;
  root.setAttribute('data-sidebar-over', '');
  $('main').inert = true;
  const stop = ui.list.querySelector('[tabindex="0"]');
  if (stop) stop.focus({ preventScroll: true });
}

function closeOverlay() {
  if (!root.hasAttribute('data-sidebar-over')) return;
  root.removeAttribute('data-sidebar-over');
  $('main').inert = false;
  if (ui.side.contains(document.activeElement) || isLost()) {
    const to = [overlayFocus, document.querySelector('.topbar-open')].find((el) => el !== document.body && canFocus(el));
    if (to) to.focus({ preventScroll: true });
    else focusHome();
  }
  overlayFocus = null;
}

function toggleSidebar() {
  if (!NARROW.matches) setPref('sidebarCollapsed', !prefs().sidebarCollapsed);
  else if (sidebarShown()) closeOverlay();
  else openOverlay();
}

// Beside the page it leaves the page 480px; over the page it need not.
const clampWidth = (px) => Math.round(Math.min(Math.max(px, MIN), MAX, NARROW.matches ? MAX : window.innerWidth - 480));

function applyWidth(px = prefs().sidebarWidth) {
  const width = clampWidth(Number(px) || NORMAL);
  root.style.setProperty('--sidebar', `${width}px`);
  ui.edge.setAttribute('aria-valuenow', String(width));
}

function installEdge() {
  const { edge, side } = ui;
  edge.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    ev.preventDefault();
    edge.setPointerCapture(ev.pointerId);
    edge.classList.add('active');
    const offset = side.getBoundingClientRect().right - ev.clientX;
    let width = 0;
    let frame = 0;
    let wanted = 0;
    const draw = () => {
      frame = 0;
      width = clampWidth(wanted);
      side.style.width = `${width}px`; // only this element: a token on <html> restyles the page
    };
    const move = (e) => {
      wanted = e.clientX + offset;
      if (!frame) frame = requestAnimationFrame(draw);
    };
    const end = () => {
      edge.removeEventListener('pointermove', move);
      edge.removeEventListener('pointerup', end);
      edge.removeEventListener('pointercancel', end);
      edge.classList.remove('active');
      cancelAnimationFrame(frame);
      side.style.width = '';
      if (!wanted) return;
      if (wanted < MIN * 0.6) setPref('sidebarCollapsed', true); // pushed shut
      else {
        applyWidth(wanted);
        setPref('sidebarWidth', clampWidth(wanted));
      }
    };
    edge.addEventListener('pointermove', move);
    edge.addEventListener('pointerup', end);
    edge.addEventListener('pointercancel', end);
  });
  edge.addEventListener('dblclick', () => setPref('sidebarWidth', NORMAL));
  edge.addEventListener('keydown', (ev) => {
    const by = { ArrowLeft: -16, ArrowRight: 16 }[ev.key];
    if (!by) return;
    ev.preventDefault();
    setPref('sidebarWidth', clampWidth(prefs().sidebarWidth + by));
  });
}

// ── The one line at the bottom ───────────────────────────────────────────

let connection = 'ok'; // ok | none | down
let wantedUpdate = false; // an update the person asked for and that failed

function status() {
  if (!appInfo.binaryFound) return { icon: 'triangle-alert', tone: 'warn', text: 'A part of Meccha is missing', say: 'A part of Meccha is missing', run: explainMissing };
  if (connection === 'none') return { icon: 'unplug', tone: 'warn', text: 'No model connected', say: 'No model connected', run: () => tryAction('settings.open', 'model') };
  if (connection === 'down') return { icon: 'wifi-off', tone: 'warn', text: 'The model is not answering', say: 'The model is not answering', run: () => tryAction('settings.open', 'model') };
  if (reading.error) return { icon: 'triangle-alert', tone: 'warn', text: 'Saved chats not read. Try again', say: `The saved chats could not be read. ${reading.error}`, tip: reading.error, run: refreshSessions };
  if (update.status === 'ready') return { icon: 'rotate-cw', text: 'Restart to update', say: 'The update is ready. Restart to update.', end: update.latest, run: restartToUpdate };
  if (update.status === 'installing') return { icon: 'loader-circle', spin: true, text: 'Updating Meccha' };
  if (update.status === 'downloading') return { icon: 'download', text: 'Downloading update', say: 'Downloading the update', end: update.percent == null ? '' : `${Math.round(update.percent)}%`, percent: update.percent || 0 };
  if (update.status === 'available') return { icon: 'download', text: 'Update Meccha', end: update.latest, run: () => { wantedUpdate = true; advanceUpdate(); } };
  if (update.status === 'checking' && wantedUpdate) return { icon: 'loader-circle', spin: true, text: 'Looking for the update' };
  if (update.status === 'error' && wantedUpdate) return { icon: 'triangle-alert', tone: 'warn', text: 'The update failed. Try again', say: 'The update failed.', run: () => advanceUpdate() };
  return null;
}

// While a reply is written, the main process asks before it stops anything.
function restartToUpdate() {
  wantedUpdate = true;
  advanceUpdate();
}

function explainMissing() {
  openDialog({
    title: 'A part of Meccha is missing',
    body: ['The program that does the work was not found, so chats cannot start. Installing Meccha again puts it back. Your chats are kept.', appInfo.binary ? h('p.missing-path', 'Expected at ', h('span.mono.selectable', appInfo.binary)) : null].filter(Boolean),
    actions: [{ label: 'Close', autofocus: true }],
  });
}

// One button for all of it, so it keeps the keyboard while what it says
// changes. The moving number is a progress bar; what is worth interrupting
// for is said once, by `status.say`.
let statusSeen = '';
function renderStatus() {
  const s = status();
  const { row, bar, live } = ui.status;
  const look = s ? [s.icon, s.text, s.tone].join('|') : '';
  if (look !== statusSeen) {
    statusSeen = look;
    if (!s && row === document.activeElement) ui.settings.focus({ preventScroll: true });
    row.classList.toggle('hidden', !s);
    if (s) {
      const glyph = icon(s.icon);
      glyph.classList.toggle('spin', !!s.spin);
      row.children[0].replaceChildren(glyph);
      row.children[1].textContent = s.text;
      row.classList.toggle('warn', s.tone === 'warn');
      if (s.tip) row.dataset.tip = s.tip;
      else delete row.dataset.tip;
      if (s.run) row.removeAttribute('aria-disabled');
      else row.setAttribute('aria-disabled', 'true');
    }
    live.textContent = (s && s.say) || '';
  }
  const percent = s && s.percent != null ? Math.round(s.percent) : null;
  bar.classList.toggle('hidden', percent == null);
  if (!s) return;
  const end = row.children[2];
  if (end.textContent !== (s.end || '')) end.textContent = s.end || '';
  if (percent == null) end.removeAttribute('aria-hidden');
  else {
    end.setAttribute('aria-hidden', 'true');
    bar.setAttribute('aria-valuenow', String(percent));
    bar.firstChild.style.transform = `scaleX(${percent / 100})`;
  }
}

async function readProvider() {
  const res = await window.meccha.providerGet().catch(() => null);
  setConnection(res && res.ok && res.configured === false ? 'none' : 'ok');
}

function setConnection(next) {
  if (connection === next) return;
  connection = next;
  renderStatus();
}

// ── Building ─────────────────────────────────────────────────────────────

function build() {
  const side = $('sidebar');
  const topRow = (id, glyph, text, keys) => h('button.side-row.top-row', { type: 'button', onclick: () => { closeOverlay(); runAction(id); } }, h('span.side-mark', icon(glyph)), h('span.side-title', text), h('span.side-keys', keysEl(keys)));
  const needs = h('button.side-row.top-row.needs-row.hidden', { type: 'button', onclick: () => { closeOverlay(); runAction('needs.show'); } }, h('span.side-mark', icon('bell')), h('span.side-title', 'Needs you'), h('span.badge.tnum'));
  const pinnedRows = h('div.side-group', { role: 'group', 'aria-label': 'Pinned' });
  const pinned = h('div.side-section.hidden', { role: 'presentation' }, h('div.side-label', 'Pinned'), pinnedRows);
  const folderHost = h('div.side-folders', { role: 'presentation' });
  const dropHost = h('div.side-drop-host', { 'aria-hidden': 'true' });
  const list = h(
    'div.side-list',
    { role: 'tree', 'aria-label': 'Chats' },
    pinned,
    h('div.side-section', { role: 'presentation' }, h('div.side-label', h('span', 'Folders'), h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Open folder', keys: 'mod+o' }, onclick: () => runAction('folder.open') }, icon('folder-plus'))), h('div.side-folders-box', { role: 'presentation' }, dropHost, folderHost))
  );
  const otherFolders = h('div.side-folders', { role: 'presentation' });
  const moreOthers = h('div.side-row.more-row.hidden', { role: 'treeitem', tabindex: '-1', 'aria-level': '1', dataset: { key: OTHERS } }, h('span.side-mark'), h('span.side-title', 'Show more'), h('span.side-end', h('span.side-time.tnum')));
  infoOf.set(moreOthers, { more: true, others: true });
  const others = h('div.side-section.hidden', { role: 'presentation' }, h('div.side-label', { dataset: { tip: 'Meccha was used here, in a terminal for example' } }, 'Other folders'), otherFolders, moreOthers);
  list.append(others);
  const statusRow = h('button.side-row.status-row.hidden', { type: 'button', onclick: () => (status() || {}).run?.() }, h('span.side-mark'), h('span.side-title'), h('span.side-time.tnum'));
  const statusBar = h('div.status-bar.hidden', { role: 'progressbar', 'aria-label': 'Downloading update', 'aria-valuemin': '0', 'aria-valuemax': '100' }, h('div'));
  const statusLive = h('div.sr-only', { role: 'status' });
  const hide = h('button.icon-btn', { type: 'button', dataset: { tip: 'Hide sidebar', keys: 'mod+b' }, onclick: () => runAction('sidebar.toggle') }, icon('panel-left'));
  const settings = h('button.side-row.top-row', { type: 'button', onclick: () => { closeOverlay(); tryAction('settings.open'); } }, h('span.side-mark', icon('settings')), h('span.side-title', 'Settings'), h('span.side-keys', keysEl('mod+comma')));
  const edge = h('div.side-edge', { role: 'separator', tabindex: '0', 'aria-orientation': 'vertical', 'aria-label': 'Sidebar width', 'aria-valuemin': MIN, 'aria-valuemax': MAX });
  side.append(
    h('div.side-top.drag', h('span.side-brand', logoMark(20), h('span', 'Meccha')), hide),
    h('nav.side-head', { 'aria-label': 'Start' }, topRow('chat.new', 'square-pen', 'New chat', 'mod+n'), topRow('chat.incognito', 'hat-glasses', 'New incognito chat', 'mod+shift+p'), topRow('chat.search', 'search', 'Search', 'mod+k'), needs),
    list,
    h('div.side-foot', h('div.side-status', statusRow, statusBar, statusLive), topRow('memory.open', 'brain', 'Memory', 'mod+shift+g'), settings),
    edge
  );
  const scrim = h('div', { id: 'sidebar-scrim', onclick: closeOverlay });
  $('app').append(scrim);
  ui = { side, list, needs, pinned, pinnedRows, folders: folderHost, others, otherFolders, moreOthers, dropHost, status: { row: statusRow, bar: statusBar, live: statusLive }, hide, settings, edge };

  list.addEventListener('click', (ev) => {
    const el = ev.target.closest('[role="treeitem"]');
    if (!el || justDragged) return;
    const act = ev.target.closest('[data-act]');
    if (!act) openRow(el);
    else if (act.dataset.act === 'more') openMenu(el, act, { align: 'end' });
    else if (act.dataset.act === 'new') {
      closeOverlay();
      newChatIn(infoOf.get(el).folder.ws.path);
    }
  });
  list.addEventListener('contextmenu', (ev) => {
    const el = ev.target.closest('[role="treeitem"]');
    if (!el) return;
    ev.preventDefault();
    openMenu(el, { x: ev.clientX, y: ev.clientY });
  });
  list.addEventListener('dblclick', (ev) => {
    if (ev.target.closest('.chat-row .side-title')) renameRow(ev.target.closest('.chat-row'));
  });
  list.addEventListener('keydown', onListKey);
  list.addEventListener('focusin', (ev) => {
    if (ev.target.matches('[role="treeitem"]') && ev.target.tabIndex !== 0) focusRow(ev.target);
  });
  list.addEventListener('pointerdown', (ev) => {
    const el = ev.target.closest('.folder-row');
    if (ev.button === 0 && el && ui.folders.contains(el) && !ev.target.closest('button, input')) startFolderDrag(ev, infoOf.get(el).folder);
  });
  // A title gets a tooltip only when it does not fit.
  list.addEventListener('pointerover', (ev) => {
    const el = ev.target.closest('.chat-row');
    if (!el || el.contains(ev.relatedTarget)) return;
    const title = infoOf.get(el).title;
    el.dataset.tipSide = 'right'; // under the row it would cover the next chat
    if (title.isConnected && title.scrollWidth > title.clientWidth) el.dataset.tip = title.textContent;
    else delete el.dataset.tip;
  });
  list.addEventListener('scroll', () => side.classList.toggle('scrolled', list.scrollTop > 0), { passive: true });
  installEdge();
}

function installSidebarActions() {
  const here = (id) => id || (currentChat() || {}).id;
  const has = () => !!currentChat();
  const go = (by) => {
    const next = neighbour(chatOrder(model), (currentChat() || {}).id, by);
    if (next) goToChat(next);
  };
  action({ id: 'chat.next', title: 'Next chat', group: 'Chat', icon: 'arrow-down', keys: 'mod+alt+down', run: () => go(1) });
  action({ id: 'chat.previous', title: 'Previous chat', group: 'Chat', icon: 'arrow-up', keys: 'mod+alt+up', run: () => go(-1) });
  action({
    id: 'chat.pin',
    get title() {
      return (currentChat() || {}).pinned ? 'Unpin chat' : 'Pin chat';
    },
    group: 'Chat',
    icon: 'pin',
    when: has,
    run: (id) => togglePin(here(id)),
  });
  action({ id: 'chat.export', title: 'Export chat as Markdown', group: 'Chat', icon: 'download', when: () => has() && currentChat().messages.length > 0, run: (id) => exportChat(here(id)) });
  action({ id: 'chat.copy', title: 'Go on in a copy', group: 'Chat', icon: 'copy', when: () => has() && !!currentChat().sessionId && !isRunning(currentChat().id), run: (id) => goOnInCopy(here(id)) });
  action({ id: 'chat.delete', title: 'Remove chat from the list', group: 'Chat', icon: 'x', when: has, run: (id) => deleteChat(here(id)) });
  action({ id: 'chat.deleteForGood', title: 'Delete chat and its pictures', group: 'Chat', icon: 'trash-2', when: () => has() && !!currentChat().sessionId, run: (id) => deleteChatForGood(here(id)) });
  action({ id: 'folder.open', title: 'Open folder', group: 'Folder', icon: 'folder-plus', keys: 'mod+o', run: () => openFolder() });
  action({ id: 'sidebar.toggle', title: 'Show or hide the sidebar', group: 'View', icon: 'panel-left', keys: 'mod+b', run: toggleSidebar });
}

export function installSidebar() {
  build();
  installSidebarActions();
  applyWidth();
  applyCollapsed(!!prefs().sidebarCollapsed, false);
  render();
  renderStatus();
  lastChat = currentChat();

  for (const name of ['chats', 'busy', 'ask', 'sessions', 'workspace']) on(name, renderSoon);
  on('sessions', renderStatus);
  on('live', (chatId) => {
    for (const row of rows.values()) if (row.entry.kind === 'chat' && row.entry.id === chatId) drawCrew(row);
  });
  on('chat', (chat) => {
    // Where the person is has to be visible in the list.
    const ws = chat && chat !== lastChat && folderOf(chat.workspace);
    if (ws && ws.collapsed && !chat.pinned) {
      ws.collapsed = false;
    }
    lastChat = chat;
    render();
    const row = chat && rows.get(chat.id);
    if (row) row.el.scrollIntoView({ block: 'nearest' });
  });
  on('prefs', ({ key, value }) => {
    if (key === 'sidebarCollapsed') applyCollapsed(!!value, true);
    if (key === 'sidebarWidth') applyWidth(value);
  });
  on('update', () => {
    if (['current', 'ready'].includes(update.status)) wantedUpdate = false;
    renderStatus();
  });
  on('provider', readProvider);
  on('message', ({ msg }) => {
    if (msg.role !== 'assistant') return;
    if (msg.status && /not answering/i.test(msg.status)) setConnection('down');
    else if (connection === 'down' && msg.blocks.length && !msg.error) setConnection('ok');
  });
  setInterval(updateTimes, 30e3);
  window.addEventListener('focus', updateTimes);
  window.addEventListener('resize', () => applyWidth());
  NARROW.addEventListener('change', () => {
    closeOverlay();
    passFocus(sidebarShown());
  });
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || ev.defaultPrevented || !root.hasAttribute('data-sidebar-over') || document.querySelector('dialog[open]')) return;
    ev.preventDefault();
    closeOverlay();
  });
  setTimeout(readProvider, 700);
  // The first move of the sidebar is not at the start of the app.
  requestAnimationFrame(() => root.setAttribute('data-sidebar-ready', ''));
}

