// Conversations the CLI saved, in every folder: from the terminal, from
// scripts, from this app. The CLI is the source of truth; the lists show
// those that no chat here continues yet, and opening one loads all of it.
import { state, createChat, currentChat, openChat, openWorkspace, persist } from './state.js';
import { emit, on } from './bus.js';
import { idMeant } from './chat-id.js';
import { folderKey, nameFolders, sessionTitle } from './chat-list.js';
import { isRunning, runningChats } from './chat/engine.js';
import { isOwn, joinWhole, messagesFromCli } from './chat/saved.js';

let byFolder = new Map(); // folderKey -> [{ id, cwd, title, updated_at, last_reply, unfinished? }]
let byId = new Map();

/** What is known of the reading: `done` once it worked, `error` while it does not. */
export const reading = { done: false, error: '' };

const linked = () => new Set(Object.values(state.chats).filter((c) => c.sessionId).map((c) => c.sessionId));

export const allSessionsIn = (path) => byFolder.get(folderKey(path)) || [];

/** Sessions of a folder that are not a chat here. */
export function sessionsIn(path) {
  const here = linked();
  return allSessionsIn(path).filter((s) => !here.has(s.id));
}

/** The same of every folder. */
export function sessionsEverywhere() {
  const here = linked();
  return [...byId.values()].filter((s) => !here.has(s.id));
}

/** Folders that have sessions, as the program writes them. */
export const sessionFolders = () => [...byFolder.values()].map((list) => list[0].cwd);

/** Every id a chat has, here or in the program's keeping. */
export const knownIds = () => [...new Set([...linked(), ...byId.keys()])];

/** The chat with this id, or with one that begins so: { id, title, cwd }, or null. */
export function findById(id) {
  const whole = idMeant(id, knownIds());
  if (!whole) return null;
  const chat = Object.values(state.chats).find((c) => c.sessionId === whole);
  const session = byId.get(whole);
  return { id: whole, title: chat ? chat.title : sessionTitle(session), cwd: chat ? chat.workspace : session.cwd, session: session || null, chat: chat || null };
}

/** A terminal, a script or another window works in this chat now. */
export const worksElsewhere = (chat) => !!chat && !isRunning(chat.id) && !!(sessionOf(chat) || {}).elsewhere;

export const sessionOf = (chat) => (chat && chat.sessionId && byId.get(chat.sessionId)) || null;

/** `ours`: sessions this window worked in while they were read; the program cannot tell them from others. */
function take(list, ours) {
  byFolder = new Map();
  byId = new Map();
  for (const s of list) {
    if (!s || !s.id || !s.cwd) continue;
    s.elsewhere = !!s.working && !ours.has(s.id);
    const key = folderKey(s.cwd);
    if (!byFolder.has(key)) byFolder.set(key, []);
    byFolder.get(key).push(s);
    byId.set(s.id, s);
  }
}

const ourFolders = () => [...new Set([...state.workspaces.map((w) => w.path), ...Object.values(state.chats).map((c) => c.workspace)])].filter(Boolean);
const working = () => runningChats().map((id) => (state.chats[id] || {}).sessionId);

let now = null; // the reading that runs
let again = false;
const named = new Set(); // folders whose real names were asked for

// One opened under a name nobody has seen: whether it has chats is known with its real one.
on('workspace', (path) => { if ((reading.done || now) && !named.has(path)) refreshSessions(); });

/** Read them all. One reading at a time: what is asked meanwhile gets the next one. */
export function refreshSessions() {
  if (now) {
    again = true;
    return now;
  }
  now = (async () => {
    do {
      again = false;
      ourFolders().forEach((path) => named.add(path));
      const ours = new Set(working());
      const res = await window.meccha.sessionsList({ folders: ourFolders() }).catch((err) => ({ ok: false, error: String((err && err.message) || err) }));
      const ok = !!(res && res.ok);
      if (ok) {
        nameFolders(res.names);
        take(res.sessions, new Set([...ours, ...working()]));
      }
      Object.assign(reading, { done: reading.done || ok, error: ok ? '' : (res && res.error) || 'The program did not answer.' });
      emit('sessions');
    } while (again);
    now = null;
    catchUp();
  })();
  return now;
}

let timer = null;
export function refreshSessionsSoon() {
  clearTimeout(timer);
  timer = setTimeout(refreshSessions, 1200);
}

const read = (id, path) => window.meccha.sessionsShow(id, path).catch(() => null);

/** Load a saved session into a chat and show it. Returns an error text or null. */
export async function openSession(id, path = state.activeWorkspace) {
  const existing = () => Object.values(state.chats).find((c) => c.sessionId === id);
  if (existing()) {
    openChat(existing().id);
    return null;
  }
  const res = await read(id, path);
  if (!res || !res.ok || !res.session) return (res && res.error) || 'This chat could not be read.';
  if (existing()) {
    openChat(existing().id); // pressed twice
    return null;
  }
  const meta = res.session.meta || {};
  const known = byId.get(id) || {};
  const messages = messagesFromCli(res.session);
  const asked = messages.find((m) => m.role === 'user');
  const at = Date.parse(known.updated_at || meta.updated_at || '') || Date.now();
  const folder = state.workspaces.find((w) => folderKey(w.path) === folderKey(path));
  openWorkspace(folder ? folder.path : path);
  createChat({
    title: sessionTitle({ title: known.title || meta.title || (asked && asked.text.slice(0, 80)) }),
    sessionId: meta.id || id,
    model: meta.model || null,
    messages,
    fromCli: true,
    whole: !!res.whole,
    seenAt: known.updated_at || null,
    createdAt: Date.parse(meta.created_at || '') || at,
    updatedAt: at,
  });
  return currentChat() ? null : 'This chat could not be shown.';
}

let catching = false;
let older = false; // the program gives only what comes after the last summary

/**
 * The chat on the screen, when the program has more of it than the window:
 * somebody went on with it in a terminal, or it was opened by a window that
 * read only what came after the last summary.
 */
export async function catchUp() {
  const chat = currentChat();
  const session = sessionOf(chat);
  if (catching || !session || isRunning(chat.id)) return;
  const part = chat.fromCli && !chat.whole && !older;
  const at = Date.parse(session.updated_at || '') || 0;
  // The window went while this one was being written: the program may have more of it.
  const last = chat.messages[chat.messages.length - 1];
  const cut = !!last && last.stopped && !last.endedAt;
  const seen = { seenAt: session.updated_at, seenCount: session.message_count, seenFor: chat.updatedAt };
  const same = session.updated_at === chat.seenAt && session.message_count === chat.seenCount;
  if (!part && !cut && (same || isOwn(chat, session))) {
    Object.assign(chat, seen);
    return;
  }
  if (!part && same) return;
  catching = true;
  const res = await read(chat.sessionId, chat.workspace);
  catching = false;
  if (res && res.ok && !res.whole) older = true;
  if (!res || !res.ok || !res.whole || state.chats[chat.id] !== chat || isRunning(chat.id)) return;
  Object.assign(chat, seen, { whole: true });
  const joined = joinWhole(chat.messages, messagesFromCli(res.session));
  if (joined) {
    chat.messages = joined.messages;
    // What runs for this chat has not read that: the next message starts it anew.
    if (['starting', 'ready'].includes(chat.live.status)) window.meccha.liveClose({ chat: chat.id });
    chat.updatedAt = Math.max(chat.updatedAt || 0, at);
    chat.seenFor = chat.updatedAt;
    emit('joined', { chatId: chat.id, before: joined.before });
    emit('chats');
  }
  persist(chat.id);
}
