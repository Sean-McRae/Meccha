// Ctrl+K: one field that finds chats, saved sessions, folders, actions and
// words said in any chat. And the sheet with all keyboard shortcuts.
import { state, prefs, setPref, currentChat, baseName, shortPath } from './state.js';
import { on } from './bus.js';
import { action, allActions, everyAction, getAction, runAction } from './actions.js';
import { commandPlaces, lineKind, placeOf } from './composer/lines.js';
import { chatIdIn } from './chat-id.js';
import { findById, refreshSessions, sessionsEverywhere } from './sessions.js';
import { isRunning } from './chat/engine.js';
import { chatEntry, eachOnce, sessionEntry, shortTime } from './chat-list.js';
import { createContentIndex, rank, pieces } from './palette-search.js';
import { goToChat, goToId, goToSession, newChatIn, hiddenSessions, folderName } from './chat-actions.js';
import { openDialog } from './ui/dialog.js';
import { matches, keysEl, IS_MAC } from './ui/keys.js';
import { icon } from './ui/icon.js';
import { h } from './ui/dom.js';

const FIRST_ACTIONS = ['chat.new', 'folder.open', 'panel.toggle', 'model.pick', 'settings.open', 'shortcuts.show'];
const LIMIT = { removed: 4, chats: 7, actions: 5, folders: 4, said: 8 };

const index = createContentIndex();
let palette = null; // the open one

// ── What can be found ────────────────────────────────────────────────────

const chatItems = () => Object.values(state.chats).map(chatEntry);

// Made once: they are asked for at every letter, and there may be tens of
// thousands. A session that changed is another object.
const made = new WeakMap();
const itemOf = (s) => {
  if (!made.has(s)) made.set(s, sessionEntry(s, s.cwd));
  return made.get(s);
};

const sessionItems = () => {
  const hidden = new Set(hiddenSessions());
  return sessionsEverywhere().filter((s) => !hidden.has(s.id)).map(itemOf);
};

/** Those that were taken off the list: to choose one brings it back. */
const removedItems = () => {
  const hidden = new Set(hiddenSessions());
  return sessionsEverywhere().filter((s) => hidden.has(s.id)).map((s) => ({ ...itemOf(s), byId: true, removed: true }));
};

const actionItems = () =>
  allActions()
    .filter((a) => !a.hidden)
    .map((a) => ({ kind: 'action', key: a.id, id: a.id, title: a.title, icon: a.icon || 'command', keys: a.keys, group: a.group, words: `${a.words || ''} ${wordsOf(a.id)}`.trim() }))
    .concat(placeItems());

// The commands that lead somewhere, by the names people have for them. One
// that is an action already only lends it its words.
const places = commandPlaces().map((p) => ({ ...p, place: placeOf(lineKind(p.line)) }));
const wordsOf = (id) => places.filter((p) => p.place.action === id && !p.place.args.length).map((p) => p.words).join(' ');
const placeItems = () =>
  places
    .filter((p) => p.place.args.length && getAction(p.place.action))
    .map((p) => ({ kind: 'action', key: p.line, id: p.line, title: p.title, words: p.words, icon: p.place.action === 'settings.open' ? 'settings' : getAction(p.place.action).icon || 'command', run: () => runAction(p.place.action, ...p.place.args) }));

const folderItems = () => eachOnce(state.workspaces).map((ws) => ({ kind: 'folder', key: `folder:${ws.path}`, title: ws.name || baseName(ws.path), path: ws.path }));

const used = () => prefs().paletteUsed || [];

function sections(query, scope) {
  const plain = (items) => items.map((item) => ({ item, ranges: [] }));
  const all = scope === 'all';
  const removed = removedItems();
  if (scope === 'removed') {
    const rows = query.trim() ? rank(query, removed, { limit: 200 }) : plain(removed.sort((a, b) => b.at - a.at));
    return rows.length ? [{ title: 'Removed chats', rows }] : [];
  }
  const entries = [...chatItems(), ...sessionItems()];
  if (!query.trim()) {
    const open = (currentChat() || {}).id;
    const recent = entries.filter((e) => e.key !== open).sort((a, b) => b.at - a.at).slice(0, all ? 6 : 40);
    const actions = all ? actionItems() : [];
    const order = [...new Set([...used(), ...FIRST_ACTIONS])];
    const often = order.map((id) => actions.find((a) => a.id === id)).filter(Boolean).slice(0, 6);
    return [
      { title: 'Recent chats', rows: plain(recent) },
      { title: 'Actions', rows: plain(often) },
    ].filter((s) => s.rows.length);
  }
  const named = chatIdIn(query);
  const byId = named && findById(named.id);
  if (byId) return [{ title: 'Chat with this id', rows: plain([{ kind: 'session', key: `id:${byId.id}`, id: byId.id, title: byId.title, at: byId.chat ? byId.chat.updatedAt : Date.parse(byId.session.updated_at || '') || 0, path: byId.cwd, byId: true }]) }];
  const boost = new Map(used().map((id, i) => [id, 8 - i]));
  const found = [{ title: 'Chats', rows: rank(query, entries, { limit: all ? LIMIT.chats : 40 }) }];
  if (all) {
    found.push({ title: 'Actions', rows: rank(query, actionItems().map((a) => ({ ...a, boost: boost.get(a.id) || 0 })), { limit: LIMIT.actions }) });
    found.push({ title: 'Folders', rows: rank(query, folderItems(), { limit: LIMIT.folders }) });
  }
  // The section with the best hit is on top: Enter takes the first row.
  const best = found.filter((s) => s.rows.length).sort((a, b) => b.rows[0].score - a.rows[0].score);
  const gone = rank(query, removed, { limit: LIMIT.removed });
  return gone.length ? [...best, { title: 'Removed chats', rows: gone }] : best;
}

function said(query, above, limit) {
  const skip = new Set(above.flatMap((s) => s.rows).filter((r) => r.item.kind === 'chat').map((r) => r.item.id));
  const rows = index.search(query, Object.values(state.chats), { limit, skip }).map((hit) => ({ item: { ...chatEntry(hit.chat), key: `said:${hit.chat.id}` }, ranges: [], snippet: hit.snippet, marks: hit.ranges }));
  // The CLI gives the last reply of a session, not all of it.
  const known = new Set(above.flatMap((s) => s.rows).map((r) => r.item.key));
  const wanted = query.trim().toLowerCase();
  if (wanted.length > 1) {
    for (const item of sessionItems()) {
      if (rows.length >= limit) break;
      const text = String(item.session.last_reply || '');
      const at = text.toLowerCase().indexOf(wanted);
      if (at >= 0 && !known.has(item.key)) rows.push({ item: { ...item, key: `said:${item.key}` }, ranges: [], snippet: text, marks: [[at, at + wanted.length]] });
    }
  }
  return rows.length ? { title: 'Said in chats', rows } : null;
}

// ── The palette ──────────────────────────────────────────────────────────

const marked = (text, ranges) => pieces(text, ranges).map(([part, hit]) => (hit ? h('mark', part) : part));

function glyph(item) {
  if (item.kind === 'action') return icon(item.icon);
  if (item.kind === 'folder') return icon('folder');
  if (item.kind === 'session') return icon('history');
  if (isRunning(item.id)) return icon('circle-dashed');
  return icon(item.chat.pinned ? 'pin' : 'message-square');
}

function rowEl(row, id) {
  const { item } = row;
  let end = null;
  if (item.kind === 'action') end = item.keys ? keysEl(item.keys) : null;
  else if (item.kind === 'folder') end = h('span.palette-hint', 'New chat here');
  else end = [item.removed ? h('span.palette-hint', 'Bring back') : null, h('span.palette-hint.truncate', { dir: 'auto' }, folderName(item.path)), h('span.palette-time.tnum', shortTime(item.at))];
  return h(
    'div.palette-row',
    { id, role: 'option', 'aria-selected': 'false', class: row.snippet ? 'two' : '' },
    h('span.palette-glyph', glyph(item)),
    h(
      'span.palette-text',
      h('span.palette-title', { dir: 'auto' }, marked(item.title, row.ranges), item.kind === 'folder' ? h('span.palette-path', { dir: 'ltr' }, shortPath(item.path)) : null),
      row.snippet ? h('span.palette-snippet', { dir: 'auto' }, marked(row.snippet, row.marks)) : null
    ),
    h('span.palette-end', end)
  );
}

function openPalette(scope = 'all') {
  if (palette) {
    palette.setScope(scope);
    return;
  }
  let rows = []; // { row, el }
  let active = -1;
  let timer = null;
  let sayTimer = null;
  let drawn = '';

  const list = h('div.palette-list', { id: 'palette-list', role: 'listbox', 'aria-label': 'Results' });
  const chip = h('button.badge.palette-scope', { type: 'button', tabindex: '-1', 'aria-label': 'Search everything instead', dataset: { tip: 'Search everything' }, onclick: () => { setScope('all'); field.focus(); } }, 'Chats', icon('x', 12));
  const field = h('input.palette-field', {
    type: 'text',
    role: 'combobox',
    spellcheck: 'false',
    dir: 'auto',
    autocomplete: 'off',
    autofocus: true,
    'aria-expanded': 'true',
    'aria-controls': 'palette-list',
    'aria-autocomplete': 'list',
    'aria-label': 'Search',
  });
  const live = h('div.sr-only', { role: 'status' });
  const hints = h('div.palette-foot', h('span', keysEl('up'), keysEl('down'), 'to move'), h('span', keysEl('enter'), 'to open'), h('span', keysEl('escape'), 'to close'));

  const activate = (i, { scroll = true } = {}) => {
    if (rows[active]) {
      rows[active].el.classList.remove('active');
      rows[active].el.setAttribute('aria-selected', 'false');
    }
    active = rows.length ? (i + rows.length) % rows.length : -1;
    const now = rows[active];
    if (!now) {
      field.removeAttribute('aria-activedescendant');
      return;
    }
    now.el.classList.add('active');
    now.el.setAttribute('aria-selected', 'true');
    field.setAttribute('aria-activedescendant', now.el.id);
    if (!scroll) return;
    if (active === 0) list.scrollTop = 0;
    else now.el.scrollIntoView({ block: 'nearest' });
  };

  const draw = ({ keep = false } = {}) => {
    clearTimeout(timer);
    const query = field.value;
    const was = keep && rows[active] ? rows[active].row.item.key : null;
    const before = rows;
    const found = sections(query, scope);
    const more = query.trim().length > 1 && scope !== 'removed' ? said(query, found, scope === 'all' ? LIMIT.said : 30) : null;
    if (more) found.push(more);
    rows = [];
    const parts = found.map((section) => {
      const name = `palette-s${found.indexOf(section)}`;
      return h(
        'div.palette-section',
        { role: 'group', 'aria-labelledby': name },
        h('div.menu-label', { id: name }, section.title),
        section.rows.map((row) => {
          const el = rowEl(row, `palette-${rows.length}`);
          rows.push({ row, el });
          return el;
        })
      );
    });
    if (!parts.length) {
      parts.push(
        query.trim()
          ? chatIdIn(query)
            ? h('div.palette-none', icon('search', 20), h('p', 'No chat with this id is saved on this computer'), h('p.palette-none-more', 'It was removed, or it belongs to another computer or user.'))
            : h('div.palette-none', icon('search', 20), h('p', 'Nothing found for ', h('strong', `“${query.trim()}”`)), h('p.palette-none-more', scope === 'all' ? 'Try fewer or other words. Titles, folders, actions and everything said in your chats are searched.' : 'Try fewer or other words. Titles and everything said in your chats are searched.'))
          : scope === 'removed'
            ? h('div.palette-none', icon('history', 20), h('p', 'No removed chats'), h('p.palette-none-more', 'What you take off the list stands here, and can be brought back.'))
            : h('div.palette-none', icon('message-square', 20), h('p', 'No other chats yet'), h('p.palette-none-more', 'What you ask Meccha shows up here.'))
      );
    }
    // What reads the same stays as it is: replaced under a press, a row would
    // never hear of it.
    for (const { el } of before) {
      el.classList.remove('active');
      el.setAttribute('aria-selected', 'false');
    }
    if (parts.length === list.children.length && parts.every((part, i) => part.isEqualNode(list.children[i]))) rows = rows.map(({ row }, i) => ({ row, el: before[i].el }));
    else list.replaceChildren(...parts);
    // Said when the typing pauses, not at every letter.
    clearTimeout(sayTimer);
    const count = !query.trim() ? '' : !rows.length ? 'Nothing found' : rows.length === 1 ? '1 result' : `${rows.length} results`;
    sayTimer = setTimeout(() => (live.textContent = count), 500);
    const at = was ? rows.findIndex((r) => r.row.item.key === was) : -1;
    active = -1;
    activate(at < 0 ? 0 : at, { scroll: drawn !== query });
    drawn = query;
  };

  const setScope = (next) => {
    scope = next;
    chip.firstChild.data = scope === 'removed' ? 'Removed chats' : 'Chats';
    chip.classList.toggle('hidden', scope === 'all');
    field.placeholder = { all: 'Search chats, folders and actions', removed: 'Choose one to bring it back' }[scope] || 'Search chats';
    draw();
  };

  const choose = (i) => rows[i] && dialog.closeWith(rows[i].row.item);

  field.addEventListener('input', () => draw());
  list.addEventListener('click', (ev) => {
    const el = ev.target.closest('.palette-row');
    if (el) choose(rows.findIndex((r) => r.el === el));
  });
  // Only a moving mouse chooses: rows sliding under a resting one do not.
  let mouse = '';
  list.addEventListener('pointermove', (ev) => {
    const at = `${ev.clientX},${ev.clientY}`;
    if (at === mouse) return;
    const first = !mouse;
    mouse = at;
    if (first && !ev.movementX && !ev.movementY) return;
    const el = ev.target.closest('.palette-row');
    const i = el ? rows.findIndex((r) => r.el === el) : -1;
    if (i >= 0 && i !== active) activate(i, { scroll: false });
  });

  const dialog = openDialog({
    label: 'Search',
    className: 'palette',
    body: [h('div.palette-head', icon('search', 18), chip, field), list, hints, live],
    onClose: (item) => {
      palette = null;
      off();
      clearTimeout(timer);
      clearTimeout(sayTimer);
      if (item) open(item);
    },
  });
  dialog.addEventListener('keydown', (ev) => {
    if (ev.isComposing) return;
    const page = 8;
    const by = { ArrowDown: 1, ArrowUp: -1, PageDown: page, PageUp: -page }[ev.key];
    if (by) {
      const to = Math.abs(by) === 1 ? active + by : Math.min(Math.max(active + by, 0), rows.length - 1);
      activate(to);
    } else if (ev.key === 'Enter') choose(active);
    else if (ev.key === 'Tab') activate(active + (ev.shiftKey ? -1 : 1));
    else if (ev.key === 'Backspace' && !field.value && scope !== 'all') setScope('all');
    else if (matches(ev, 'mod+k')) dialog.closeWith();
    else return;
    ev.preventDefault();
  });
  // What a terminal saved meanwhile arrives while the palette is up.
  const off = on('sessions', () => {
    clearTimeout(timer);
    timer = setTimeout(() => draw({ keep: true }), 80);
  });
  palette = { setScope };
  setScope(scope);
  field.focus();
  readAhead();
}

function open(item) {
  if (item.kind === 'chat') goToChat(item.id);
  else if (item.byId) goToId(item.id);
  else if (item.kind === 'session') goToSession(item.id, item.path);
  else if (item.kind === 'folder') newChatIn(item.path);
  else {
    setPref('paletteUsed', [item.id, ...used().filter((id) => id !== item.id)].slice(0, 6));
    if (item.run) item.run();
    else runAction(item.id);
  }
}

/** Read the chats in short turns while the person is still typing. */
function readAhead() {
  const turn = () => {
    if (!palette) return;
    if (!index.fill(Object.values(state.chats))) setTimeout(turn, 4);
  };
  setTimeout(turn, 30);
  refreshSessions();
}

// ── Shortcuts ────────────────────────────────────────────────────────────

function shortcutGroups() {
  const groups = new Map();
  const add = (group, title, keys) => {
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push({ title, keys: [keys].flat() });
  };
  const newline = prefs().sendKey === 'mod+enter' ? 'enter' : 'shift+enter';
  add('Writing', 'Send the message', prefs().sendKey === 'mod+enter' ? 'mod+enter' : 'enter');
  add('Writing', 'New line', newline);
  add('Writing', 'Interrupt and send', 'mod+shift+enter');
  for (const a of everyAction()) if (a.keys) add(/^composer|^mode|^model/.test(a.id) ? 'Writing' : a.group || 'More', a.title, a.keys);
  add('List of chats', 'Move', ['up', 'down']);
  add('List of chats', 'Open', 'enter');
  add('List of chats', 'Rename', 'F2');
  add('List of chats', 'Remove from list', IS_MAC ? 'backspace' : 'Del');
  return groups;
}

function showShortcuts() {
  if (document.querySelector('.shortcuts')) return;
  const dialog = openDialog({
    title: 'Keyboard shortcuts',
    className: 'shortcuts',
    body: h(
      'div.shortcut-groups',
      [...shortcutGroups()].map(([group, items]) =>
        h('section', h('h3', group), h('dl', items.map((item) => h('div', h('dt', item.title), h('dd', item.keys.map((k) => keysEl(k)))))))
      )
    ),
    actions: [{ label: 'Close', autofocus: true }],
  });
  dialog.addEventListener('keydown', (ev) => {
    if (!matches(ev, 'mod+slash')) return;
    ev.preventDefault();
    dialog.closeWith();
  });
}

export function installPalette() {
  action({ id: 'palette.open', title: 'Search and commands', group: 'View', icon: 'search', keys: 'mod+k', hidden: true, run: () => openPalette('all') });
  action({ id: 'chat.search', title: 'Search chats', group: 'Chat', icon: 'search', run: () => openPalette('chats') });
  action({ id: 'chat.removed', title: 'Removed chats', group: 'Chat', icon: 'history', when: () => hiddenSessions().length > 0, run: () => openPalette('removed') });
  action({ id: 'shortcuts.show', title: 'Keyboard shortcuts', group: 'View', icon: 'keyboard', keys: 'mod+slash', run: showShortcuts });
}
