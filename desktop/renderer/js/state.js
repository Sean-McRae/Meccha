// What the window remembers: folders, chats, preferences. The main process
// keeps it in one file (desktop-state.json); see ARCHITECTURE.md for the shape.
import { emit, on } from './bus.js';
import { folderKey } from './chat-list.js';

const OLD_STORE_KEY = 'meccha.desktop.v1'; // localStorage, before the file store

export const PERMISSION_MODES = [
  { value: 'default', label: 'Ask first', detail: 'Reads freely. Every change needs your yes.', icon: 'hand' },
  { value: 'acceptEdits', label: 'Accept edits', detail: 'Edits files in this folder. Other changes need your yes.', icon: 'file-pen' },
  { value: 'sandbox', label: 'Sandbox', detail: 'Runs commands closed off: writes only here, no network.', icon: 'box' },
  { value: 'plan', label: 'Plan only', detail: 'Reads and thinks, changes nothing.', icon: 'notebook-pen' },
  { value: 'dontAsk', label: 'Refuse, don’t ask', detail: 'Reads freely. Whatever would need your yes is refused.', icon: 'shield' },
  { value: 'bypassPermissions', label: 'Full access', detail: 'Changes and runs anything without asking, also in programs and in the browser.', icon: 'shield-off', warn: true },
];
/** Without a sandbox in the system the CLI works as in Accept edits. */
export function fitModesTo({ platform, sandbox }) {
  if (platform !== 'win32' && sandbox !== false) return;
  PERMISSION_MODES.find((m) => m.value === 'sandbox').detail = `Not available on ${platform === 'win32' ? 'Windows' : 'this system'}. Works like Accept edits.`;
}
export const modeInfo = (value) => PERMISSION_MODES.find((m) => m.value === value) || PERMISSION_MODES[1];

export const DEFAULT_PREFS = {
  theme: 'system', // system | light | dark
  textSize: 'default', // small | default | large
  motion: 'system', // system | reduced | full
  sendKey: 'enter', // enter | mod+enter
  notifications: true, // tell me when a reply is ready and the window is not in front
  showThinking: true,
  openThoughts: false, // each thought to be read without a click
  sidebarWidth: 272,
  sidebarCollapsed: false,
  panelWidth: 380,
  aloudSpeed: 1, // how fast texts are read aloud
  talkHands: 'free', // voice mode listens all the time, or while a key is held: 'key'
  aloudVoices: {}, // language -> the voice chosen for it
  onboarded: false,
  picturesSaid: '', // that the kept pictures take a lot of room: '', 'size' or 'disk'
};

const defaults = () => ({
  version: 2,
  workspaces: [], // { path, name, collapsed }
  activeWorkspace: null,
  chats: {},
  activeChat: {}, // folder path -> chat id
  removedFolders: [], // taken off the list by the person; their chats are found by searching
  places: {}, // chat id -> { index, offset }: where it was scrolled to, unless at the end
  // What the pickers show: those of the chat on screen, else the last ones chosen.
  permissionMode: 'acceptEdits',
  model: null, // null: the model in Meccha's own configuration
  effort: null, // null: the model's default
  chosen: null, // { mode, model, effort } for new chats
  prefs: { ...DEFAULT_PREFS },
});

// One object for the life of the window: import it and read it, change it
// through the functions below (or call persist() after changing it).
export const state = defaults();

/** Facts about this installation; filled once by main.js. */
export const appInfo = {
  appVersion: '',
  cliVersion: null,
  platform: '',
  binary: '',
  binaryFound: true,
  home: '',
  cwd: '',
};

/**
 * Bring a saved state of any version into today's shape. Chats that cannot be
 * read are left out rather than breaking the window.
 */
export function migrate(saved, home = '/') {
  const base = defaults();
  const from = saved && typeof saved === 'object' ? saved : {};
  const next = { ...base, ...from, version: base.version };
  next.prefs = { ...DEFAULT_PREFS, ...(from.prefs || {}) };
  next.workspaces = (Array.isArray(from.workspaces) ? from.workspaces : []).filter((w) => w && typeof w.path === 'string' && w.path).map((w) => ({ ...w, name: w.name || baseName(w.path) || w.path }));
  if (!next.workspaces.length) next.workspaces.push({ path: home, name: baseName(home) || home });
  if (!next.workspaces.some((w) => w.path === next.activeWorkspace)) next.activeWorkspace = next.workspaces[0].path;
  if (!PERMISSION_MODES.some((m) => m.value === next.permissionMode)) next.permissionMode = base.permissionMode;
  // Up to 0.23 there was a terminal beside the chat.
  delete next.view;
  for (const name of Object.keys(next.prefs)) if (name.startsWith('terminal')) delete next.prefs[name];
  const chosen = next.chosen || {};
  next.chosen = { mode: PERMISSION_MODES.some((m) => m.value === chosen.mode) ? chosen.mode : next.permissionMode, model: chosen.model !== undefined ? chosen.model : next.model, effort: chosen.effort !== undefined ? chosen.effort : next.effort };
  next.chats = {};
  for (const [id, chat] of Object.entries(from.chats || {})) {
    if (chat && typeof chat === 'object') next.chats[id] = migrateChat(id, chat, next.activeWorkspace);
  }
  next.places = {};
  for (const [id, place] of Object.entries(from.places || {})) if (next.chats[id] && place && place.index >= 0) next.places[id] = place;
  next.activeChat = {};
  for (const [path, id] of Object.entries(from.activeChat || {})) if (next.chats[id]) next.activeChat[path] = id;
  // Someone who already has chats does not need the first-run screens.
  if (!(from.prefs && 'onboarded' in from.prefs) && Object.keys(next.chats).length) next.prefs.onboarded = true;
  return next;
}

// Lines the CLI wrote for a terminal; the window shows these things itself.
const TERMINAL_NOTE = /^Denied: \d+ action|restricted folder/i;

function migrateChat(id, chat, workspace) {
  const messages = (Array.isArray(chat.messages) ? chat.messages : []).filter((m) => m && ['user', 'assistant', 'command'].includes(m.role));
  for (const msg of messages) {
    if (msg.role === 'user') {
      msg.text = String(msg.text == null ? '' : msg.text);
      msg.attachments = Array.isArray(msg.attachments) ? msg.attachments : [];
      continue;
    }
    if (msg.role === 'command') {
      msg.text = String(msg.text == null ? '' : msg.text);
      if (!msg.done) Object.assign(msg, { done: true, ok: false });
      continue;
    }
    msg.blocks = Array.isArray(msg.blocks) ? msg.blocks.filter(Boolean) : [];
    msg.notes = (Array.isArray(msg.notes) ? msg.notes : []).filter((n) => !TERMINAL_NOTE.test(n));
    if (msg.done) continue;
    // The window closed while this reply was being written.
    msg.done = true;
    msg.stopped = true;
    msg.status = '';
    for (const b of msg.blocks) {
      b.live = false;
      if (b.type === 'tool' && b.status === 'running') b.status = 'stopped';
    }
  }
  // What waited was with a process that is gone: the person sends it again.
  const queue = (Array.isArray(chat.queue) ? chat.queue : []).filter((q) => q && q.id).map(({ allowedTools, next, first, again, ...q }) => ({ when: 'next', ...q, sent: false }));
  return { title: 'New chat', sessionId: null, model: null, untrusted: false, pinned: false, unread: false, draft: '', ...chat, id, workspace: chat.workspace || workspace, messages, queue, ...unsaved() };
}

/** What a chat has only while its process runs, or asks the program for again. */
const unsaved = () => ({ asks: [], live: noLive(), words: [] });
export const noLive = () => ({ status: 'none', full: true, mode: null, modes: [], model: null, effort: null, autonomy: null, context: null, todos: [], tasks: [], agents: [], mission: null, brain: null, trust: null, needs: 0, listening: [], watching: [], recording: [], camera: null });
/** An incognito chat is nowhere but in this window: not in the file, and closed with the app. */
export const keptChats = (chats) => Object.entries(chats).filter(([, chat]) => !chat.incognito);

const AT_A_TIME = 20; // blocks of a reply

/** A chat as JSON, in pieces: a long one has tens of megabytes. */
function* inPieces({ asks, live, run, words, messages, ...chat }) {
  const open = (fields, list) => JSON.stringify({ ...fields, [list]: [] }).slice(0, -2);
  yield open(chat, 'messages');
  for (const [i, msg] of [...messages].entries()) {
    const comma = i ? ',' : '';
    if (!Array.isArray(msg.blocks)) {
      yield comma + JSON.stringify(msg);
      continue;
    }
    const { blocks, ...its } = msg;
    yield comma + open(its, 'blocks');
    const all = [...blocks];
    for (let at = 0; at < all.length; at += AT_A_TIME) yield (at ? ',' : '') + JSON.stringify(all.slice(at, at + AT_A_TIME)).slice(1, -1);
    yield ']}';
  }
  yield ']}';
}

export async function loadState({ fresh = false } = {}) {
  let from = null;
  let here = false; // the main process already has these chats
  if (!fresh) {
    const read = async () => {
      const got = await window.meccha.storeLoad();
      const as = typeof got === 'string' ? JSON.parse(got) : got;
      if (as && (typeof as !== 'object' || Array.isArray(as))) throw new Error('This is not what was saved.');
      return as;
    };
    try {
      // A damaged file has been put aside by the second time: then come the preferences.
      from = await read().catch(read);
      here = !!from;
    } catch {}
    if (!from) {
      try {
        from = JSON.parse(localStorage.getItem(OLD_STORE_KEY) || 'null');
      } catch {}
    }
  }
  Object.assign(state, migrate(from, appInfo.home || appInfo.cwd || '/'));
  showSettings();
  stamps.clear();
  if (here) for (const chat of Object.values(state.chats)) stamps.set(chat.id, stampOf(chat));
}

// ── Saving ───────────────────────────────────────────────────────────────
// Only chats that changed travel to the main process, which keeps the rest
// and writes the file. Whoever changes a chat sets one of the fields in its
// stamp (updatedAt does); the open chat and those at work always go along.

const stamps = new Map(); // chat id -> its stamp when it was last sent
const touched = new Set();
let light = true; // nothing but a scroll place changed since the last save
let saveTimer = null;
let sending = false;
let cost = 0; // ms the last save took here
let lastError = '';

const stampOf = (c) => [c.updatedAt, c.messages.length, c.title, c.pinned, c.unread, c.draft, c.sessionId, c.untrusted, c.model, (c.queue || []).map((q) => q.id), JSON.stringify(c.draftFiles || []), c.pinnedAt, c.workspace, JSON.stringify(c.settings || null)].join('\u0001');

/** { base, ids, changed }: everything but the chats, their ids, and those chats that changed since the last call. */
function toSave() {
  const { chats, ...rest } = state;
  const kept = keptChats(chats);
  const stays = ([, id]) => !(chats[id] || {}).incognito;
  rest.activeChat = Object.fromEntries(Object.entries(rest.activeChat).filter(stays));
  rest.places = Object.fromEntries(Object.entries(rest.places).filter(([id]) => stays([0, id])));
  const open = currentChat();
  const changed = [];
  for (const [id, chat] of kept) {
    const stamp = stampOf(chat);
    if (stamps.get(id) === stamp && !touched.has(id) && (light || chat !== open)) continue;
    changed.push(chat);
    stamps.set(id, stamp);
  }
  touched.clear();
  light = true;
  for (const id of stamps.keys()) if (!chats[id]) stamps.delete(id);
  return { base: JSON.stringify(rest), ids: kept.map(([id]) => id), changed };
}

/** { base, ids, chats } with the chats that changed since the last call, at once. */
export function changes() {
  for (const id of unsent) touched.add(id);
  const { changed, ...rest } = toSave();
  return { ...rest, chats: Object.fromEntries(changed.map((chat) => [chat.id, [...inPieces(chat)].join('')])) };
}

const SLICE = 5; // ms: then the page may draw and take what is typed
const unsent = new Set(); // ids of chats that are being written out

/** The same, with pauses. What changes meanwhile is saved the next time. */
async function changesInPeace() {
  const { changed, ...rest } = toSave();
  for (const chat of changed) unsent.add(chat.id);
  const chats = {};
  let from = performance.now();
  cost = 0;
  for (const chat of changed) {
    const pieces = [];
    for (const piece of inPieces(chat)) {
      pieces.push(piece);
      const took = performance.now() - from;
      if (took < SLICE) continue;
      cost += took;
      await new Promise((resume) => setTimeout(resume));
      from = performance.now();
    }
    chats[chat.id] = pieces.join('');
  }
  cost += performance.now() - from;
  return { ...rest, chats };
}

/** Save soon. Calls close together become one write. */
export function persist(chatId) {
  light = false;
  if (chatId) touched.add(chatId);
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = setTimeout(flush, 350);
}

/** While a reply streams: at most one write a second, none postponed forever. A long chat is saved less often. */
export function persistSoon(chatId) {
  light = false;
  if (chatId) touched.add(chatId);
  if (!saveTimer) saveTimer = setTimeout(flush, Math.max(1000, cost * 40));
}

/** Where a chat is scrolled to; null: at its end. The chats themselves are not written for it. */
export function setPlace(chatId, place) {
  const was = state.places[chatId];
  if (place ? was && was.index === place.index && was.offset === place.offset : !was) return;
  if (place) state.places[chatId] = place;
  else delete state.places[chatId];
  if (!saveTimer) saveTimer = setTimeout(flush, 3000);
}

/** What became of a save: said once when it goes wrong, and once when it is well again. */
function heard(res) {
  const error = res && res.ok === false ? res.error || 'The disk did not take it.' : '';
  if (error && error !== lastError) emit('saveFailed', error);
  if (!error && lastError) emit('saveWorks');
  lastError = error;
}

async function flush() {
  saveTimer = null;
  if (sending) {
    persistSoon();
    return;
  }
  sending = true;
  try {
    const update = await changesInPeace();
    const saving = window.meccha.storeSave(update);
    unsent.clear();
    const res = await saving;
    if (res && res.missing && res.missing.length) {
      for (const id of res.missing) stamps.delete(id);
      persist();
    }
    heard(res);
  } catch {
    stamps.clear(); // nobody knows what arrived
  } finally {
    unsent.clear();
    sending = false;
  }
}

if (typeof window !== 'undefined') {
  // The main process writes later than it answers.
  window.meccha?.onStoreState?.(heard);
  window.addEventListener('beforeunload', () => {
    if (!saveTimer && !sending) return;
    const res = window.meccha.storeSaveNow(changes());
    if (!res || !res.missing || !res.missing.length) return;
    for (const id of res.missing) stamps.delete(id);
    window.meccha.storeSaveNow(changes());
  });
}

// ── Preferences ──────────────────────────────────────────────────────────

export const prefs = () => state.prefs;

export function setPref(key, value) {
  if (state.prefs[key] === value) return;
  state.prefs[key] = value;
  persist();
  emit('prefs', { key, value });
}

export function setPermissionMode(mode) {
  if (!PERMISSION_MODES.some((m) => m.value === mode) || state.permissionMode === mode) return;
  // Whoever picks a mode that asks wants to be asked.
  const ends = autonomyFull(currentChat()) && asks(mode);
  if (ends) setChatAutonomy(currentChat(), 'ask');
  choose({ mode });
  if (ends) emit('autonomy-ends');
}

/** The chat on screen gets it, and every new one. */
function choose(fields) {
  Object.assign(state.chosen, fields);
  const chat = currentChat();
  if (chat) {
    chat.settings = { ...settingsOf(chat), ...fields };
    persist(chat.id);
  } else persist();
  showSettings();
}

/** { mode, model, effort } a chat works with. */
export const settingsOf = (chat) => ({ ...state.chosen, ...(chat && chat.settings) });

// Full autonomy of one chat (autonomy.js): never taken over by the next one.
// What is chosen before there is a chat goes to the one that is then begun.
let forNext = null;
export const chatAutonomy = (chat) => (chat ? (chat.settings && chat.settings.autonomy) || null : forNext);
export function setChatAutonomy(chat, value) {
  if (!chat) {
    forNext = value;
    return;
  }
  chat.settings = { ...settingsOf(chat), autonomy: value };
  persist(chat.id);
}

// Whether it is on in every chat, as Meccha's own configuration says.
let everywhere = false;
export const autonomyEverywhere = () => everywhere;
export const setAutonomyEverywhere = (full) => (everywhere = full);

/** Is it on in this chat, or in the new one? A session that runs knows best. */
export function autonomyFull(chat) {
  const own = chatAutonomy(chat);
  const live = chat?.live?.status === 'ready' ? chat.live.autonomy : null;
  return live ? live === 'full' : own ? own === 'full' : everywhere;
}

/** Nothing is done in them that would have to ask: full autonomy rests there. */
export const holdsBack = (mode) => mode === 'plan' || mode === 'dontAsk';
/** The others, but for the one that lets everything through. A session that is given one of these ends its full autonomy. */
export const asks = (mode) => !holdsBack(mode) && mode !== 'bypassPermissions';

/** The mode the window shows: with full autonomy nothing asks, whatever was chosen. The session is told only what was chosen. */
function shownMode(chat) {
  const { mode } = settingsOf(chat);
  return autonomyFull(chat) && asks(mode) ? 'bypassPermissions' : mode;
}

/** A running session changed them itself, by a command or an approved plan. */
export function takeSettings(chat, fields) {
  chat.settings = { ...settingsOf(chat), ...fields };
  persist(chat.id);
  if (chat === currentChat()) showSettings();
}

/** The pickers show the chat on screen. */
function showSettings() {
  const { model, effort } = settingsOf(currentChat());
  const mode = shownMode(currentChat());
  const [a, b] = [state.permissionMode !== mode, state.model !== model || state.effort !== effort];
  Object.assign(state, { permissionMode: mode, model, effort });
  if (a) emit('mode', mode);
  if (b) emit('model');
}
on('chat', showSettings);
on('autonomy', showSettings);
on('live', (id) => id === (currentChat() || {}).id && showSettings());

/** model or effort for the next messages; null goes back to the default. */
export function setModel({ model, effort }) {
  choose({ ...(model !== undefined ? { model } : {}), ...(effort !== undefined ? { effort } : {}) });
}

// ── Folders ──────────────────────────────────────────────────────────────

export function baseName(p) {
  const parts = String(p || '').split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(p || '');
}

/** A path as people write it: ~ for the home folder. */
export function shortPath(p) {
  const text = String(p || '');
  const home = appInfo.home;
  return home && text.toLowerCase().startsWith(home.toLowerCase()) ? `~${text.slice(home.length)}` : text;
}

/** In the list from now on. */
function listFolder(path) {
  if (state.workspaces.some((w) => w.path === path)) return;
  state.workspaces.push({ path, name: baseName(path) });
  state.removedFolders = state.removedFolders.filter((p) => folderKey(p) !== folderKey(path));
}

/** Add a folder if it is new, and make it the current one. */
export function openWorkspace(path) {
  if (!path) return;
  listFolder(path);
  const changed = state.activeWorkspace !== path;
  state.activeWorkspace = path;
  persist();
  emit('chats');
  if (changed) {
    emit('workspace', path);
    emit('chat', currentChat());
  }
}

export function removeWorkspace(path) {
  const key = folderKey(path); // also under its other names
  state.workspaces = state.workspaces.filter((w) => folderKey(w.path) !== key);
  if (!state.workspaces.length) {
    const home = appInfo.home || '/';
    state.workspaces.push({ path: home, name: baseName(home) || home });
  }
  persist();
  if (folderKey(state.activeWorkspace) === key) openWorkspace(state.workspaces[state.workspaces.length - 1].path);
  else emit('chats');
}

// ── Chats ────────────────────────────────────────────────────────────────

export const newId = (prefix) => `${prefix}-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** The chat on screen, or null on the home screen. */
export function currentChat() {
  const id = state.activeChat[state.activeWorkspace];
  return (id && state.chats[id]) || null;
}

/** The id of the incognito chat on screen, or null. */
export const incognitoHere = () => ((currentChat() || {}).incognito ? currentChat().id : null);

export function chatsIn(path) {
  return Object.values(state.chats)
    .filter((c) => folderKey(c.workspace) === folderKey(path))
    .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
}

export function createChat(fields = {}) {
  const now = Date.now();
  const chat = {
    id: newId('chat'),
    workspace: state.activeWorkspace,
    title: 'New chat',
    sessionId: null,
    model: null,
    messages: [],
    untrusted: false,
    pinned: false,
    unread: false,
    draft: '',
    createdAt: now,
    updatedAt: now,
    queue: [],
    ...unsaved(),
    ...(forNext ? { settings: { ...state.chosen, autonomy: forNext } } : {}),
    ...fields,
  };
  forNext = null;
  state.chats[chat.id] = chat;
  state.activeChat[chat.workspace] = chat.id;
  persist();
  emit('chats');
  emit('chat', chat);
  return chat;
}

/** Back to the home screen of the current (or given) folder. */
export function startNewChat(path = state.activeWorkspace) {
  if (path !== state.activeWorkspace) {
    state.activeChat[path] = null;
    openWorkspace(path);
  } else {
    state.activeChat[path] = null;
    persist();
    emit('chats');
    emit('chat', null);
  }
}

export function openChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  const moved = state.activeWorkspace !== chat.workspace;
  listFolder(chat.workspace);
  state.activeWorkspace = chat.workspace;
  state.activeChat[chat.workspace] = id;
  chat.unread = false;
  persist();
  if (moved) emit('workspace', chat.workspace);
  emit('chats');
  emit('chat', chat);
}

/** Change a chat's title, pinned, draft... and tell the list. */
export function updateChat(id, fields) {
  const chat = state.chats[id];
  if (!chat) return;
  Object.assign(chat, fields);
  persist();
  emit('chats');
}

export function removeChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  delete state.chats[id];
  delete state.places[id];
  const wasOpen = state.activeChat[chat.workspace] === id;
  if (wasOpen) state.activeChat[chat.workspace] = null;
  persist();
  emit('chats');
  if (wasOpen && chat.workspace === state.activeWorkspace) emit('chat', null);
}

/** Put a removed chat back (Undo). */
export function restoreChat(chat) {
  state.chats[chat.id] = chat;
  persist();
  emit('chats');
}
