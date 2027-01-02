// What can be done to a chat, a saved session or a folder. The sidebar,
// the top bar and the palette offer the same things through these.
import { state, appInfo, persist, currentChat, updateChat, removeChat, restoreChat, createChat, removeWorkspace, openWorkspace, openChat, startNewChat, baseName, shortPath } from './state.js';
import { emit, on } from './bus.js';
import { getAction, runAction } from './actions.js';
import { focusComposer } from './composer.js';
import { isRunning, send, stop } from './chat/engine.js';
import { findById, knownIds, openSession, reading, refreshSessions } from './sessions.js';
import { terminalCommand } from './chat-id.js';
import { chatToMarkdown, exportName } from './chat-export.js';
import { folderKey, fullTime, moveItem, sessionTitle } from './chat-list.js';
import { chatGoes, pastedOnlyIn } from './kept-pictures.js';
import { confirmDialog, openDialog } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import { h } from './ui/dom.js';

/** Run another part's action if that part has it. */
export function tryAction(id, ...args) {
  if (getAction(id)) runAction(id, ...args);
}

export const canRun = (id) => {
  const a = getAction(id);
  return !!a && (!a.when || !!a.when());
};

export const folderOf = (path) => state.workspaces.find((w) => w.path === path) || state.workspaces.find((w) => folderKey(w.path) === folderKey(path)) || null;
export const folderName = (path) => (folderOf(path) || {}).name || baseName(path);

const FILES_APP = { darwin: 'Finder', win32: 'Explorer' };
const showLabel = () => `Show in ${FILES_APP[appInfo.platform || document.documentElement.dataset.platform] || 'Files'}`;

// ── Chats ────────────────────────────────────────────────────────────────

export function goToChat(id) {
  openChat(id);
  focusComposer();
}

/** Shows a conversation Meccha saved. Resolves to true when it is open. */
export async function goToSession(id, path) {
  const error = await openSession(id, path).catch((err) => String((err && err.message) || err));
  if (error) {
    toast(error, { tone: 'error' });
    return false;
  }
  focusComposer();
  return true;
}

/** Open the chat with this id, wherever it was begun, also one that was taken off the list. */
export async function goToId(id) {
  if (!findById(id)) await refreshSessions(); // begun a moment ago
  const found = findById(id);
  if (!found) {
    toast(reading.error ? 'Saved chats could not be read. Try again in a moment.' : `No chat with the id ${id} is saved on this computer.`, { tone: 'error' });
    return false;
  }
  bringBack(found.id);
  return goToSession(found.id, found.cwd);
}

export function renameChat(id, title) {
  const chat = state.chats[id];
  const next = String(title || '').replace(/\s+/g, ' ').trim();
  if (chat && next && next !== chat.title) updateChat(id, { title: next });
}

export function togglePin(id) {
  const chat = state.chats[id];
  if (chat) updateChat(id, { pinned: !chat.pinned, pinnedAt: chat.pinned ? null : Date.now() });
}

export async function exportChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  const res = await window.meccha.saveText({ text: chatToMarkdown(chat), name: exportName(chat.title) }).catch((err) => ({ ok: false, error: String((err && err.message) || err) }));
  if (res && res.ok) toast('Chat saved', { tone: 'ok', action: { label: showLabel(), run: () => window.meccha.showItem(res.path) } });
  else if (!res || !res.cancelled) toast((res && res.error) || 'The chat could not be saved.', { tone: 'error' });
}

const stopped = (id) =>
  new Promise((resolve) => {
    if (!isRunning(id)) return resolve();
    const done = () => {
      off();
      clearTimeout(timer);
      resolve();
    };
    const off = on('finished', ({ chatId }) => chatId === id && done());
    const timer = setTimeout(done, 3000);
    return stop(id);
  });

// Deleting a chat here leaves the CLI's own file alone; without this list it
// would come straight back as a saved session.
export const hiddenSessions = () => state.hiddenSessions || [];

function hideSession(id) {
  if (id && !hiddenSessions().includes(id)) state.hiddenSessions = [...hiddenSessions(), id];
}

function unhideSession(id) {
  state.hiddenSessions = hiddenSessions().filter((x) => x !== id);
}

/**
 * The same chat a second time, with all that was said: for one that is busy in
 * a terminal, or to try something else. What could not be sent goes with it.
 */
export function goOnInCopy(id) {
  const chat = state.chats[id];
  if (!chat || !chat.sessionId || isRunning(id)) return;
  const messages = structuredClone(chat.messages);
  const failed = messages[messages.length - 1];
  const refused = failed && failed.failure && !failed.blocks.length ? messages.splice(-2)[0] : null;
  const copy = createChat({ workspace: chat.workspace, title: chat.title, settings: { ...chat.settings }, messages, copyOf: chat.sessionId, untrusted: chat.untrusted });
  if (refused) {
    chat.messages.splice(-2);
    persist(chat.id);
    send(refused.text, { chatId: copy.id, attachments: refused.attachments || [] });
  }
  focusComposer();
}

/** A chat that was taken off the list stands in it again. */
function bringBack(id) {
  if (!hiddenSessions().includes(id)) return;
  unhideSession(id);
  persist();
  emit('sessions');
}

const WHERE = 'Chat removed from the list. Search finds it under “Removed chats”.';

/** An incognito chat goes at once and for good: no list and no Undo has it. */
async function closeIncognito(chat) {
  if (isRunning(chat.id)) {
    const yes = await confirmDialog({
      title: 'Stop the reply and close this chat?',
      body: 'Meccha is still working in this incognito chat. What it has changed in your folders so far stays changed.',
      confirm: 'Stop and close',
      danger: true,
    });
    if (!yes) return;
    await stopped(chat.id);
    if (state.chats[chat.id] !== chat) return;
  }
  removeChat(chat.id);
  const res = await window.meccha.liveForget({ chat: chat.id }).catch((err) => ({ error: String((err && err.message) || err) }));
  if (res && res.ok) toast('Incognito chat closed. Nothing of it is kept.');
  else toast(`The chat is closed, but what it kept could not be deleted: ${(res && res.error) || 'nobody answered'}. It is deleted when Meccha closes.`, { tone: 'error' });
}

export async function deleteChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  if (chat.incognito) return closeIncognito(chat);
  if (isRunning(id)) {
    const yes = await confirmDialog({
      title: `Stop the reply and ${chat.sessionId ? 'remove this chat from the list' : 'delete this chat'}?`,
      body: `Meccha is still working in “\u2068${chat.title}\u2069”. What it has changed so far stays changed.`,
      confirm: chat.sessionId ? 'Stop and remove' : 'Stop and delete',
      danger: !chat.sessionId,
    });
    if (!yes) return;
    await stopped(id);
    if (state.chats[id] !== chat) return;
  }
  const wasOpen = currentChat() === chat;
  hideSession(chat.sessionId);
  removeChat(id);
  toast(chat.sessionId ? WHERE : 'Chat deleted', {
    action: {
      label: 'Undo',
      run: () => {
        unhideSession(chat.sessionId);
        restoreChat(chat);
        if (wasOpen && !currentChat() && state.activeWorkspace === chat.workspace) openChat(chat.id);
      },
    },
  });
}

export function hideFromList(session, path) {
  hideSession(session.id);
  persist();
  emit('sessions', path);
  toast(WHERE, {
    action: {
      label: 'Undo',
      run: () => {
        unhideSession(session.id);
        persist();
        emit('sessions', path);
      },
    },
  });
}

const DELETE = 'Delete chat and its pictures';
let deleting = false; // the program is asked first: a second press meanwhile is the same wish

/** Delete a saved chat from this computer. `chat`: the one here that goes on with it, if any. */
export async function deleteForGood({ id, title, cwd, chat = null }) {
  if (deleting) return;
  deleting = true;
  try {
    const failed = (res) => toast(res && res.old ? 'This version of the Meccha program cannot delete a saved chat. Update it first.' : (res && res.error) || 'The chat could not be deleted.', { tone: 'error' });
    const error = (err) => ({ ok: false, error: String((err && err.message) || err) });
    const sum = await window.meccha.keptPictures({ id, cwd }).catch(error);
    if (!sum.ok) return failed(sum);
    const pasted = chat ? pastedOnlyIn(chat, state.chats) : [];
    const runs = !!chat && isRunning(chat.id);
    const yes = await confirmDialog({
      title: runs ? 'Stop the reply and delete this chat for good?' : 'Delete this chat for good?',
      body: chatGoes(title, sum, pasted.length),
      confirm: runs ? 'Stop and delete' : 'Delete for good',
      danger: true,
      careful: true,
    });
    if (!yes) return;
    if (chat && isRunning(chat.id)) await stopped(chat.id);
    const res = await window.meccha.keptDeleteChat({ id, cwd, chat: chat ? chat.id : null, pasted, told: sum.open === 'unknown' }).catch(error);
    if (!res.ok) return failed(res);
    if (chat && state.chats[chat.id] === chat) removeChat(chat.id);
    unhideSession(id);
    persist();
    refreshSessions();
    toast('Chat deleted');
  } finally {
    deleting = false;
  }
}

export const deleteChatForGood = (id) => {
  const chat = state.chats[id];
  return chat && chat.sessionId ? deleteForGood({ id: chat.sessionId, title: chat.title, cwd: chat.workspace, chat }) : null;
};

const copy = (text, said) => window.meccha.clipboardWrite(text).then(() => toast(said)).catch(() => toast('Could not copy.', { tone: 'error' }));

export const copyCommand = (id, folder) => copy(terminalCommand(id, folder, { platform: appInfo.platform, ids: knownIds() }), 'Command copied. It goes on with this chat in a terminal.');

export function showDetails(id) {
  const chat = state.chats[id];
  if (!chat) return;
  const asked = chat.messages.filter((m) => m.role === 'user').length;
  const row = (name, value, mono = false) => value && [h('dt', name), h('dd.selectable', { class: mono ? 'mono' : '' }, value)];
  openDialog({
    title: 'Chat details',
    className: 'details-dialog',
    body: h(
      'dl.details',
      [h('dt', 'Title'), h('dd.selectable', { dir: 'auto' }, chat.title)],
      row('Folder', shortPath(chat.workspace), true),
      row('Started', fullTime(chat.createdAt)),
      row('Last used', fullTime(chat.updatedAt)),
      row('Messages', `${asked} from you`),
      row('Model', chat.model, true),
      row('Chat id', chat.sessionId, true)
    ),
    actions: [chat.sessionId && { label: 'Copy chat id', run: () => { copy(chat.sessionId, 'Chat id copied'); return false; } }, { label: 'Close', autofocus: true }].filter(Boolean),
  });
}

/**
 * Menu entries for a chat. `rename` starts editing where the menu was;
 * `remove` is given by a list that has to pass the keyboard on.
 */
export function chatMenu(chat, { rename, remove = () => deleteChat(chat.id) }) {
  return [
    { label: 'Rename', icon: 'pencil', keys: 'F2', run: rename },
    !chat.incognito && { label: chat.pinned ? 'Unpin' : 'Pin', icon: chat.pinned ? 'pin-off' : 'pin', run: () => togglePin(chat.id) },
    { label: 'Export as Markdown', icon: 'download', disabled: !chat.messages.length, run: () => exportChat(chat.id) },
    chat.sessionId && { label: 'Copy command for the terminal', icon: 'square-terminal', run: () => copyCommand(chat.sessionId, chat.workspace) },
    { label: 'Details', icon: 'info', run: () => showDetails(chat.id) },
    { separator: true },
    chat.incognito ? { label: 'Close incognito chat', icon: 'x', keys: 'Del', run: remove } : chat.sessionId ? { label: 'Remove from list', icon: 'x', keys: 'Del', run: remove } : { label: 'Delete', icon: 'trash-2', danger: true, keys: 'Del', run: remove },
    chat.sessionId && { label: DELETE, icon: 'trash-2', danger: true, run: () => deleteChatForGood(chat.id) },
  ].filter(Boolean);
}

export function sessionMenu(session, path, { remove = () => hideFromList(session, path) } = {}) {
  return [
    { label: 'Open', icon: 'message-square', run: () => goToSession(session.id, path) },
    { label: 'Copy command for the terminal', icon: 'square-terminal', run: () => copyCommand(session.id, path) },
    { label: 'Copy chat id', icon: 'copy', run: () => copy(session.id, 'Chat id copied') },
    { separator: true },
    { label: 'Remove from list', icon: 'x', keys: 'Del', run: remove },
    { label: DELETE, icon: 'trash-2', danger: true, run: () => deleteForGood({ id: session.id, title: sessionTitle(session), cwd: path }) },
  ];
}

// ── Folders ──────────────────────────────────────────────────────────────

export function newChatIn(path) {
  startNewChat(path);
  focusComposer();
}

/** Answers with the folder that was opened, or null. */
export async function openFolder() {
  const path = await window.meccha.pickFolder().catch(() => null);
  if (!path) return null;
  const known = folderOf(path);
  if (known) known.collapsed = false;
  openWorkspace(path);
  focusComposer();
  return path;
}

export function renameFolder(ws, name) {
  const next = String(name || '').replace(/\s+/g, ' ').trim() || baseName(ws.path);
  if (next === ws.name) return;
  ws.name = next;
  persist();
  emit('chats');
}

export function moveFolder(ws, to) {
  const from = state.workspaces.indexOf(ws);
  if (from < 0 || to === from || to === from + 1) return;
  state.workspaces = moveItem(state.workspaces, from, to);
  persist();
  emit('chats');
}

const busyIn = (path) => Object.values(state.chats).some((c) => folderKey(c.workspace) === folderKey(path) && isRunning(c.id));

export function removeFolder(ws) {
  const before = [...state.workspaces];
  const active = state.activeWorkspace;
  state.removedFolders = [...state.removedFolders, ws.path];
  removeWorkspace(ws.path);
  toast(`“\u2068${ws.name}\u2069” removed from the list`, {
    action: {
      label: 'Undo',
      run: () => {
        // Folders opened since then stay; the home folder that stood in for
        // an empty list goes.
        const since = state.workspaces.filter((w) => !before.some((b) => b.path === w.path) && before.length > 1);
        state.workspaces = [...before, ...since];
        state.removedFolders = state.removedFolders.filter((path) => path !== ws.path);
        if (folderKey(active) === folderKey(ws.path) || !folderOf(state.activeWorkspace)) openWorkspace(ws.path);
        else {
          persist();
          emit('chats');
        }
      },
    },
  });
}

/** Menu entries for a folder; `move` adds the ones that only fit the list. */
export function folderMenu(ws, { rename, remove = () => removeFolder(ws), move = false }) {
  const at = state.workspaces.indexOf(ws);
  const own = at >= 0; // else one that only has chats, begun in a terminal say
  const last = state.workspaces.length - 1;
  const busy = busyIn(ws.path);
  return [
    { label: 'New chat here', icon: 'square-pen', run: () => newChatIn(ws.path) },
    { label: showLabel(), icon: 'folder-open', run: () => window.meccha.showItem(ws.path) },
    { label: 'Copy path', icon: 'copy', run: () => copy(ws.path, 'Path copied') },
    { separator: true },
    own && { label: 'Rename in list', icon: 'pencil', keys: 'F2', run: rename },
    !own && { label: 'Keep with your folders', icon: 'folder-plus', run: () => openWorkspace(ws.path) },
    own && move && at > 0 && { label: 'Move up', icon: 'arrow-up', run: () => moveFolder(ws, at - 1) },
    own && move && at < last && { label: 'Move down', icon: 'arrow-down', run: () => moveFolder(ws, at + 2) },
    { separator: true },
    {
      label: 'Remove from list',
      icon: 'folder-x',
      keys: move ? 'Del' : null,
      detail: busy ? 'Meccha is still working here' : 'Files and chats are kept. Search finds the chats.',
      disabled: busy || (own && last === 0 && ws.path === appInfo.home),
      run: remove,
    },
  ].filter(Boolean);
}

// ── Editing a name where it stands ───────────────────────────────────────

/** Puts a field in place of `label`. Enter and leaving save, Esc does not. */
export function editInPlace(label, value, save, done) {
  let over = false;
  const field = h('input.rename-field', { type: 'text', dir: 'auto', spellcheck: 'false', 'aria-label': 'New name', maxlength: '200' });
  field.value = value;
  const end = (keep, byKey) => {
    if (over) return;
    over = true;
    field.replaceWith(label);
    if (keep) save(field.value);
    if (done) done(byKey);
  };
  field.addEventListener('keydown', (ev) => {
    ev.stopPropagation();
    if (ev.isComposing) return;
    if (ev.key === 'Enter' || ev.key === 'Escape') {
      ev.preventDefault();
      end(ev.key === 'Enter', true);
    }
  });
  field.addEventListener('blur', () => end(true, false));
  for (const name of ['click', 'dblclick', 'pointerdown', 'contextmenu']) field.addEventListener(name, (ev) => ev.stopPropagation());
  label.replaceWith(field);
  field.focus();
  field.select();
  return field;
}
