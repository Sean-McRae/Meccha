// What the sidebar and the palette show about chats, worked out without the
// page: times as people say them, which rows a folder has, in what order.

const MINUTE = 60e3;
const HOUR = 60 * MINUTE;
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

/** Whether a time is one: what was never written down reads as 1970. */
export const isKnownTime = (at) => Number(at) > 366 * 24 * HOUR;

const midnight = (at) => new Date(at.getFullYear(), at.getMonth(), at.getDate());

/** "now", "5 min", "3 h", "Yesterday", "Mon", "12 Mar", "Mar 2024"; nothing when it is not known */
export function shortTime(at, now = Date.now()) {
  const when = new Date(at);
  if (!isKnownTime(at)) return '';
  const ago = now - when.getTime();
  if (ago < MINUTE) return 'now';
  if (ago < HOUR) return `${Math.floor(ago / MINUTE)} min`;
  const today = new Date(now);
  // Rounded: a day is 23 or 25 hours long when the clocks change.
  const days = Math.round((midnight(today) - midnight(when)) / (24 * HOUR));
  // Late at night "2 h" says more than "Yesterday".
  if (days === 0 || ago < 6 * HOUR) return `${Math.floor(ago / HOUR)} h`;
  if (days === 1) return 'Yesterday';
  if (days < 7) return DAYS[when.getDay()].slice(0, 3);
  if (when.getFullYear() === today.getFullYear() || days < 180) return `${when.getDate()} ${MONTHS[when.getMonth()]}`;
  return `${MONTHS[when.getMonth()]} ${when.getFullYear()}`;
}

/** The same for the sidebar, where every letter costs the title one: "1 d". */
export function briefTime(at, now = Date.now()) {
  const text = shortTime(at, now);
  if (text === 'Yesterday') return '1 d';
  if (!DAYS.some((d) => d.startsWith(text)) || !text) return text;
  return `${Math.round((midnight(new Date(now)) - midnight(new Date(at))) / (24 * HOUR))} d`;
}

/** "Tuesday 3 March 2026, 14:05" for details, the clock as this computer shows it. */
export function fullTime(at) {
  const when = new Date(at);
  if (!isKnownTime(at)) return '';
  const month = when.toLocaleDateString('en-GB', { month: 'long' });
  return `${DAYS[when.getDay()]} ${when.getDate()} ${month} ${when.getFullYear()}, ${when.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`;
}

let realKeys = new Map();
const keys = new Map(); // what folderKey said: it is asked for every chat and folder, whenever the list is drawn

/** `names`: folders and what the system calls them, [[path, real], …]. */
export function nameFolders(names) {
  realKeys = new Map((names || []).map(([path, real]) => [plainKey(path), plainKey(real)]));
  keys.clear();
}

/** One name for a folder however it is written: C:\\Code\\ and c:/code are the same, and so is a link to it. */
export function folderKey(path) {
  let key = keys.get(path);
  if (key === undefined) keys.set(path, (key = realKeys.get(plainKey(path)) || plainKey(path)));
  return key;
}

/** Folders by their real names, each once: the first of those that are the same. */
export function eachOnce(workspaces) {
  const keys = new Set();
  return workspaces.filter((ws) => !keys.has(folderKey(ws.path)) && keys.add(folderKey(ws.path)));
}

function plainKey(path) {
  let text = String(path || '').replace(/^\\\\\?\\(?=[a-z]:)/i, '');
  if (/^([a-z]:|\\\\)/i.test(text)) text = text.replace(/\//g, '\\').toLowerCase();
  return text.length > 1 ? text.replace(/[\\/]+$/, '') : text;
}

export const PAGE = 5;

/** How many rows a folder shows after "Show more": 5, 10, 20, 40… */
export const nextLimit = (limit) => (limit < PAGE ? PAGE : limit * 2);

export const sessionTitle = (s) => String((s && s.title) || '').trim().replace(/\s+/g, ' ') || 'Untitled chat';

/** What a chat is called on screen: one without words of its own yet says what it is. */
export const shownTitle = (chat) => (chat.title && !(chat.incognito && chat.title === 'New chat') ? chat.title : chat.incognito ? 'Incognito chat' : 'New chat');

export const chatEntry = (chat) => ({ kind: 'chat', key: chat.id, id: chat.id, title: shownTitle(chat), at: chat.updatedAt || 0, path: chat.workspace, chat });

export const sessionEntry = (session, path) => ({ kind: 'session', key: `session:${session.id}`, id: session.id, title: sessionTitle(session), at: Date.parse(session.updated_at || '') || 0, path, session });

const newestFirst = (a, b) => b.at - a.at || (a.key < b.key ? -1 : 1);

// Lists of saved sessions as entries, newest first. There may be tens of
// thousands and the list is drawn often, so each list is sorted once; whoever
// has other sessions gives another list.
const sorted = new WeakMap();

function savedEntries(sessions, path) {
  const had = sorted.get(sessions);
  if (had && had.path === path) return had;
  const entries = sessions.filter(Boolean).map((s) => sessionEntry(s, path)).sort(newestFirst);
  const now = { path, entries, ids: new Set(entries.map((e) => e.id)) };
  sorted.set(sessions, now);
  return now;
}

/** How many of them are not among `gone`. */
function countLeft({ entries, ids }, gone) {
  if (gone.size > entries.length) return entries.filter((e) => !gone.has(e.id)).length;
  let left = entries.length;
  for (const id of gone) if (ids.has(id)) left -= 1;
  return left;
}

/** Chats and saved sessions of one folder as one list, newest first; the first `limit` of it. */
export function mergeEntries(chats, sessions, path, hidden = [], limit = Infinity) {
  const gone = hidden instanceof Set ? hidden : new Set(hidden);
  const own = chats.map(chatEntry).sort(newestFirst);
  const saved = savedEntries(sessions, path).entries;
  const out = [];
  for (let c = 0, s = 0; out.length < limit; ) {
    while (s < saved.length && gone.has(saved[s].id)) s += 1;
    if (c >= own.length && s >= saved.length) break;
    if (s >= saved.length || (c < own.length && newestFirst(own[c], saved[s]) < 0)) out.push(own[c++]);
    else out.push(saved[s++]);
  }
  return out;
}

/**
 * The first `limit` entries. The one on screen is always among them, in its
 * place in time, however old it is. `more` is how many are left out.
 */
export function cutEntries(entries, limit, keepKey = null) {
  const shown = entries.slice(0, limit);
  const kept = keepKey && entries.slice(limit).find((e) => e.key === keepKey);
  if (kept) shown.push(kept);
  return { shown, more: entries.length - shown.length };
}

/**
 * Everything the list shows: { pinned: [entry], folders: [{ ws, chats,
 * count, shown, more, open }], others: [the same] }. Pinned chats are only under
 * "Pinned". `others`: folders nobody opened here that have chats, the last
 * used one first; not those that were taken off the list (`removed`).
 * `count`: how many a folder has, its `chats` among them. `hidden`: ids of
 * sessions that are not listed.
 * `workspaceOf` gives such a folder its lasting object.
 */
export function listModel({ workspaces, chats, sessionsIn, sessionFolders = [], removed = [], workspaceOf = (path) => ({ path, collapsed: true }), hidden = [], limits = new Map(), currentId = null }) {
  const byFolder = new Map(workspaces.map((ws) => [folderKey(ws.path), []]));
  const off = new Set(removed.map(folderKey));
  const others = new Map();
  const meet = (path) => {
    const key = folderKey(path);
    if (byFolder.has(key) || off.has(key)) return;
    byFolder.set(key, []);
    others.set(key, path);
  };
  const pinned = [];
  for (const chat of Object.values(chats)) {
    if (!chat.workspace) continue;
    meet(chat.workspace);
    const folder = byFolder.get(folderKey(chat.workspace));
    if (!folder) continue;
    if (chat.pinned) pinned.push(chatEntry(chat));
    else folder.push(chat);
  }
  sessionFolders.forEach(meet);
  const gone = new Set(hidden);
  pinned.sort((a, b) => (b.chat.pinnedAt || 0) - (a.chat.pinnedAt || 0) || newestFirst(a, b));
  const part = (ws) => {
    const own = byFolder.get(folderKey(ws.path));
    const sessions = sessionsIn(ws.path);
    const shown = mergeEntries(own, sessions, ws.path, gone, limits.get(ws.path) || PAGE);
    const kept = currentId && !shown.some((e) => e.key === currentId) && own.find((c) => c.id === currentId);
    if (kept) shown.push(chatEntry(kept));
    const count = own.length + countLeft(savedEntries(sessions, ws.path), gone);
    return { ws, chats: own, count, open: !ws.collapsed, shown, more: count - shown.length };
  };
  return {
    pinned,
    folders: eachOnce(workspaces).map(part),
    others: [...others.values()].map((path) => part(workspaceOf(path))).filter((f) => f.count).sort((a, b) => newestFirst(a.shown[0], b.shown[0])),
  };
}

/** The chats in the order they are on screen, for "next chat". */
export function chatOrder(model) {
  return [...model.pinned, ...[...model.folders, ...model.others].flatMap((f) => (f.open ? f.shown : []))].filter((e) => e.kind === 'chat').map((e) => e.id);
}

export function neighbour(order, id, by) {
  if (!order.length) return null;
  const at = order.indexOf(id);
  if (at < 0) return order[by > 0 ? 0 : order.length - 1];
  return order[(at + by + order.length) % order.length];
}

/** Move one item of a list to stand before the item now at `to`. */
export function moveItem(list, from, to) {
  const next = [...list];
  const [item] = next.splice(from, 1);
  next.splice(to > from ? to - 1 : to, 0, item);
  return next;
}
