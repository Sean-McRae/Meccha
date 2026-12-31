// What the window remembers: folders, chats, preferences. The main process
// keeps it in one file (desktop-state.json); see ARCHITECTURE.md for the shape.
import { emit } from './bus.js';

const OLD_STORE_KEY = 'meccha.desktop.v1'; // localStorage, before the file store

export const PERMISSION_MODES = [
  { value: 'default', label: 'Ask first', detail: 'Reads freely. Edits, and commands that change something, need your yes.', icon: 'hand' },
  { value: 'acceptEdits', label: 'Accept edits', detail: 'Edits files in this folder. Commands that change something need your yes.', icon: 'file-pen' },
  { value: 'sandbox', label: 'Sandbox', detail: 'Commands run without asking, but write only in this folder and have no network.', icon: 'box' },
  { value: 'plan', label: 'Plan only', detail: 'Reads and thinks, changes nothing.', icon: 'notebook-pen' },
  { value: 'dontAsk', label: 'Refuse, don’t ask', detail: 'Reads freely. Whatever would need your yes is refused.', icon: 'shield' },
  { value: 'bypassPermissions', label: 'Full access', detail: 'Changes files and runs commands anywhere without asking.', icon: 'shield-off', warn: true },
];
/** There is no sandbox on Windows; the CLI then works as in Accept edits. */
export function fitModesTo(platform) {
  if (platform === 'win32') PERMISSION_MODES.find((m) => m.value === 'sandbox').detail = 'Not available on Windows. Works like Accept edits.';
}
export const modeInfo = (value) => PERMISSION_MODES.find((m) => m.value === value) || PERMISSION_MODES[1];

export const DEFAULT_PREFS = {
  theme: 'system', // system | light | dark
  textSize: 'default', // small | default | large
  motion: 'system', // system | reduced | full
  sendKey: 'enter', // enter | mod+enter
  notifications: true, // tell me when a reply is ready and the window is not in front
  showThinking: true,
  terminalFontSize: 13,
  sidebarWidth: 272,
  sidebarCollapsed: false,
  panelWidth: 380,
  onboarded: false,
};

const defaults = () => ({
  version: 2,
  workspaces: [], // { path, name, collapsed }
  activeWorkspace: null,
  view: 'chat', // chat | terminal
  chats: {},
  activeChat: {}, // folder path -> chat id
  permissionMode: 'acceptEdits',
  model: null, // null: the model in Meccha's own configuration
  effort: null, // null: the model's default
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
  pty: true,
  ptyError: null,
  home: '',
  cwd: '',
};

export async function loadState({ fresh = false } = {}) {
  let saved = null;
  if (!fresh) {
    try {
      saved = await window.meccha.storeLoad();
    } catch {}
    if (!saved) {
      try {
        saved = JSON.parse(localStorage.getItem(OLD_STORE_KEY) || 'null');
      } catch {}
    }
  }
  const base = defaults();
  Object.assign(state, base, saved || {}, { version: base.version });
  state.prefs = { ...DEFAULT_PREFS, ...((saved && saved.prefs) || {}) };
  state.chats = (saved && saved.chats) || {};
  state.activeChat = (saved && saved.activeChat) || {};
  state.workspaces = Array.isArray(state.workspaces) ? state.workspaces.filter((w) => w && w.path) : [];
  // Someone who already has chats does not need the first-run screens.
  if (saved && !(saved.prefs && 'onboarded' in saved.prefs) && Object.keys(state.chats).length) state.prefs.onboarded = true;
  for (const chat of Object.values(state.chats)) {
    chat.messages = Array.isArray(chat.messages) ? chat.messages : [];
    for (const msg of chat.messages) {
      if (msg.role !== 'assistant' || msg.done) continue;
      // The window closed while this reply was being written.
      msg.done = true;
      msg.stopped = true;
      msg.status = '';
      for (const b of msg.blocks || []) {
        b.live = false;
        if (b.type === 'tool' && b.status === 'running') b.status = 'stopped';
      }
    }
  }
  if (!state.workspaces.length) {
    const home = appInfo.home || appInfo.cwd || '/';
    state.workspaces.push({ path: home, name: baseName(home) || home });
  }
  if (!state.workspaces.some((w) => w.path === state.activeWorkspace)) state.activeWorkspace = state.workspaces[0].path;
}

// ── Saving ───────────────────────────────────────────────────────────────

let saveTimer = null;

/** Save soon. Calls close together become one write. */
export function persist() {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = setTimeout(flush, 350);
}

/** While a reply streams: at most one write a second, none postponed forever. */
export function persistSoon() {
  if (!saveTimer) saveTimer = setTimeout(flush, 1000);
}

function flush() {
  saveTimer = null;
  window.meccha.storeSave(state).catch(() => {});
}

window.addEventListener('beforeunload', () => {
  if (saveTimer) window.meccha.storeSaveNow(state);
});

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
  state.permissionMode = mode;
  persist();
  emit('mode', mode);
}

/** model or effort for the next messages; null goes back to the default. */
export function setModel({ model, effort }) {
  if (model !== undefined) state.model = model;
  if (effort !== undefined) state.effort = effort;
  persist();
  emit('model');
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

/** Add a folder if it is new, and make it the current one. */
export function openWorkspace(path) {
  if (!path) return;
  if (!state.workspaces.some((w) => w.path === path)) state.workspaces.push({ path, name: baseName(path) });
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
  state.workspaces = state.workspaces.filter((w) => w.path !== path);
  if (!state.workspaces.length) {
    const home = appInfo.home || '/';
    state.workspaces.push({ path: home, name: baseName(home) || home });
  }
  persist();
  if (state.activeWorkspace === path) openWorkspace(state.workspaces[state.workspaces.length - 1].path);
  else emit('chats');
}

// ── Chats ────────────────────────────────────────────────────────────────

export const newId = (prefix) => `${prefix}-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** The chat on screen, or null on the home screen. */
export function currentChat() {
  const id = state.activeChat[state.activeWorkspace];
  return (id && state.chats[id]) || null;
}

export function chatsIn(path) {
  return Object.values(state.chats)
    .filter((c) => c.workspace === path)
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
    ...fields,
  };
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
  setView('chat');
}

export function openChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  const moved = state.activeWorkspace !== chat.workspace;
  if (!state.workspaces.some((w) => w.path === chat.workspace)) state.workspaces.push({ path: chat.workspace, name: baseName(chat.workspace) });
  state.activeWorkspace = chat.workspace;
  state.activeChat[chat.workspace] = id;
  chat.unread = false;
  persist();
  if (moved) emit('workspace', chat.workspace);
  emit('chats');
  emit('chat', chat);
  setView('chat');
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

// ── View ─────────────────────────────────────────────────────────────────

export function setView(view) {
  const next = view === 'terminal' ? 'terminal' : 'chat';
  if (state.view === next) return;
  state.view = next;
  persist();
  emit('view', next);
}
