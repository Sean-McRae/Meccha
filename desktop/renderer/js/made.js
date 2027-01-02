// The files of a chat: what Meccha made in it and where it lies. The chat says
// when Meccha worked and which paths it spoke of, the disk says what came into
// being then (main/made.js). Nothing of it is saved: it is asked for anew.
import { currentChat } from './state.js';
import { on, emit } from './bus.js';
import { filesOf, pathInfo, tasksOf, toolCalls } from './activity.js';

// ── What the chat says (pure, for scripts/made.test.js) ──────────────────

// The disk's clock goes in steps, and what lay there before is the person's.
const EARLY = 50;

/** When Meccha worked: each reply, and each command that went on behind it. */
export function spansOf(chat, now = Date.now()) {
  const spans = [];
  for (const msg of chat.messages || []) {
    if (msg.role !== 'assistant' || !msg.startedAt) continue;
    spans.push([msg.startedAt - EARLY, (msg.endedAt || (msg.done ? msg.startedAt : now)) + 3000]);
  }
  for (const task of tasksOf(chat.live)) if (task.startedAt) spans.push([task.startedAt - EARLY, (task.at || now) + 3000]);
  return spans;
}

// From a drive, the home folder or the root, with an ending; in quotes also with spaces.
const WHOLE = /(?<![\w/\\.:~-])(?:[a-z]:[\\/]|~[\\/]|\/)[^\s"'`<>|*?,;()[\]{}]{1,400}/gi;
const QUOTED = /(["'`])((?:[a-z]:[\\/]|~[\\/]|\/)[^"'`<>|*?\n]{1,400})\1/gi;
const ENDS = /\.[a-z0-9]{1,8}$/i;

/** The whole paths of files in a text. */
export function pathsIn(text) {
  const out = new Set();
  const add = (path) => {
    const name = path.replace(/(?::\d+)*[.:,;!]*$/, '');
    if (ENDS.test(name) && !/^\/\//.test(name)) out.add(name.replace(/\\\\/g, '\\'));
  };
  for (const m of String(text || '').matchAll(QUOTED)) add(m[2]);
  for (const m of String(text || '').matchAll(WHOLE)) add(m[0]);
  return [...out];
}

const LONGEST = 200000; // of one result: a log of many megabytes names no file of theirs
const known = new WeakMap(); // block -> { stamp, paths }

function pathsOfBlock(block) {
  const stamp = `${(block.text || '').length}:${(block.result || '').length}:${block.status || ''}`;
  const had = known.get(block);
  if (had && had.stamp === stamp) return had.paths;
  const words = [];
  const walk = (value, depth = 0) => {
    if (typeof value === 'string') words.push(value.slice(0, LONGEST));
    else if (value && typeof value === 'object' && depth < 5) Object.values(value).forEach((v) => walk(v, depth + 1));
  };
  walk(block.text);
  walk(block.input);
  walk(block.result);
  const paths = [...new Set(words.flatMap(pathsIn))].slice(0, 500);
  known.set(block, { stamp, paths });
  return paths;
}

/** Every path its replies and steps speak of. */
export const namedIn = (messages) => [...new Set((messages || []).filter((m) => m.role === 'assistant').flatMap((m) => (m.blocks || []).flatMap(pathsOfBlock)))];

const KINDS = [
  ['film', /\.(mp4|m4v|webm|mov|mkv|avi|ogv)$/i],
  ['image', /\.(png|jpe?g|gif|webp|bmp|avif|svg|ico|tiff?|heic)$/i],
  ['document', /\.(pdf|docx?|odt|rtf|md|markdown|txt|html?|epub|pptx?|odp)$/i],
  ['table', /\.(csv|tsv|xlsx?|ods)$/i],
  ['sound', /\.(mp3|wav|flac|ogg|opus|m4a|aac)$/i],
  ['archive', /\.(zip|7z|tar|gz|tgz|rar|exe|msi|dmg|deb|appimage)$/i],
  ['code', /\.[a-z0-9]{1,8}$/i],
];
export const ICONS = { folder: 'folder', film: 'play', image: 'image', document: 'file-text', table: 'table', sound: 'volume-2', archive: 'package', code: 'file-code', other: 'file' };
export const sortOf = (file) => (file.kind === 'folder' ? 'folder' : (KINDS.find(([, ends]) => ends.test(file.path)) || ['other'])[0]);

/** What the disk told and what the steps say, as one list: { path, key, name, dir, sort, at, born, size, state }. */
export function joinFiles(told, steps, cwd) {
  const byStep = new Map(steps.map((f) => [f.key, f]));
  return told.map((file) => {
    const info = pathInfo(file.path, cwd);
    const step = byStep.get(info.key);
    return { ...file, ...info, path: file.path, sort: sortOf(file), state: step && step.kind === 'changed' ? 'changed' : 'new' };
  });
}

/** By the folder they lie in, the one something happened in last first. */
export function byFolder(files) {
  const groups = new Map();
  for (const file of files) {
    if (!groups.has(file.dir)) groups.set(file.dir, []);
    groups.get(file.dir).push(file);
  }
  return [...groups].map(([dir, list]) => ({ dir, files: list.sort((a, b) => b.at - a.at || a.name.localeCompare(b.name)) })).sort((a, b) => b.files[0].at - a.files[0].at);
}

const RANK = ['film', 'document', 'image', 'table', 'sound', 'archive', 'folder', 'other', 'code'];
/** Those a reply made, what the person most likely looks for first. */
export function filesOfReply(files, msg) {
  if (!msg.startedAt || !msg.done) return [];
  const [from, to] = [msg.startedAt - EARLY, (msg.endedAt || msg.startedAt) + 3000];
  return files.filter((f) => f.state === 'new' && f.born >= from && f.born <= to).sort((a, b) => RANK.indexOf(a.sort) - RANK.indexOf(b.sort) || b.at - a.at);
}

// ── What is known of each chat ───────────────────────────────────────────

const NONE = { files: [], whole: true, asked: false, error: '' };
const all = new Map(); // chat id -> { files, whole, asked, error, signature, pending, again }

export const madeIn = (chat) => (chat && all.get(chat.id)) || NONE;

/** Look on the disk again. One look at a time for each chat; who asks meanwhile gets one more after it. */
export function lookForFiles(chat) {
  if (!chat || chat.helper) return Promise.resolve();
  if (!all.has(chat.id)) {
    all.set(chat.id, { ...NONE, signature: '', pending: null, again: false });
    if (all.size > 20) all.delete(all.keys().next().value);
  }
  const mine = all.get(chat.id);
  if (mine.pending) {
    mine.again = true;
    return mine.pending;
  }
  const cwd = chat.workspace || '';
  const steps = filesOf(toolCalls(chat.messages), cwd);
  const ask = { cwd, spans: spansOf(chat), named: namedIn(chat.messages), kept: steps.filter((f) => f.kind !== 'deleted' && !f.running).map((f) => f.path) };
  mine.pending = window.meccha
    .filesMade(ask)
    .catch((err) => ({ ok: false, error: String((err && err.message) || err) }))
    .then((res) => {
      mine.pending = null;
      const first = !mine.asked;
      mine.asked = true;
      mine.error = res && res.ok ? '' : (res && res.error) || 'The files could not be read.';
      if (!mine.error) {
        mine.files = joinFiles(res.files, steps, cwd);
        mine.whole = res.whole;
      }
      const signature = mine.error || mine.files.map((f) => `${f.path}|${f.at}|${f.size}|${f.state}`).join('\n');
      if (first || signature !== mine.signature) {
        mine.signature = signature;
        emit('made', chat.id);
      }
      if (mine.again) {
        mine.again = false;
        return lookForFiles(chat);
      }
    });
  return mine.pending;
}

/** Show a file, or open a folder: every name of one in the window leads here. */
export const showFile = (path) => emit('panel', { open: true, file: path });

export function installMade() {
  let timer = null;
  const soon = (ms) => {
    clearTimeout(timer);
    timer = setTimeout(() => lookForFiles(currentChat()), ms);
  };
  on('finished', ({ chatId }) => chatId === (currentChat() || {}).id && soon(100));
  // After the chat is on the page: drawing it comes first.
  on('chat', () => {
    const chat = currentChat();
    if (chat && chat.messages.length && !madeIn(chat).asked) soon(700);
  });
  soon(1000); // the chat that is there from the start
}
