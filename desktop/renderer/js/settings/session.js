// The Meccha program behind the settings: a command is run in a session that
// belongs to no chat, and what it says comes back as words and as data. The
// session starts with the first command and ends with the dialog. What only a
// chat's own session knows (its rules) is asked of that one.
import { state, currentChat } from '../state.js';
import { toSession } from '../chat/engine.js';
import { askDialog } from './ask.js';
import { errorText } from './kit.js';

const NAME = 'settings-';
const waiting = new Map(); // command id -> { chat, markdown, data, resolve }
const asked = new Map(); // ask id -> the dialog on screen
let session = null; // { chat, cwd, trust }
let count = 0;
let listening = false;
let ending = false;

function listen() {
  if (listening) return;
  listening = true;
  window.meccha.onLiveEvent(({ chat, run, events }) => {
    const mine = !!session && session.chat === chat;
    for (const event of events || []) {
      if (event.type === 'output') heard(event);
      else if (!mine) continue;
      else if (event.type === 'state') session.trust = event.trust;
      else if (event.type === 'ask') asked.has(event.id) || answer(chat, run, event); // said again: its dialog is there
      else if (event.type === 'ask_closed' && asked.has(event.id)) asked.get(event.id).close();
    }
  });
  window.meccha.onLiveClosed(({ chat, why, error }) => {
    for (const [id, one] of waiting) if (one.chat === chat) end(id, { ok: false, error: error || (why === 'crash' ? 'The Meccha program stopped unexpectedly.' : 'This was stopped.') });
    if (session && session.chat === chat) session = null;
  });
}

function heard(event) {
  const one = waiting.get(event.id);
  if (!one) return;
  one.markdown += event.markdown || '';
  if (event.data) one.data.push(event.data);
  if (event.done) end(event.id, { ok: event.ok !== false });
}

function end(id, result) {
  const one = waiting.get(id);
  if (!one) return;
  waiting.delete(id);
  one.resolve({ markdown: one.markdown.trim(), data: one.data, error: '', ...result });
  if (ending && !waiting.size) close();
}

async function answer(chat, run, ask) {
  const dialog = askDialog(ask);
  asked.set(ask.id, dialog);
  const given = await dialog.answer;
  asked.delete(ask.id);
  if (given) window.meccha.liveAnswer({ chat, run, id: ask.id, ...given }).catch(() => {});
}

/**
 * Run a line like `/memory` for the open folder, or, with `inChat`, in the
 * session of the chat on screen. → { ok, markdown, data: [facts], error }.
 */
export async function runLine(line, { inChat = false } = {}) {
  listen();
  count += 1;
  const id = `s${Date.now().toString(36)}${count}`;
  const talk = inChat ? currentChat() : null;
  if (inChat && !talk) return { ok: false, markdown: '', data: [], error: 'No chat is open.' };
  if (!talk) {
    ending = false;
    if (session && session.cwd !== state.activeWorkspace) close();
    if (!session) session = { chat: `${NAME}${id}`, cwd: state.activeWorkspace, trust: null };
  }
  const chat = talk ? talk.id : session.chat;
  const said = new Promise((resolve) => waiting.set(id, { chat, markdown: '', data: [], resolve }));
  let res;
  try {
    res = talk ? await toSession('liveCommand', talk, { id, line }) : await window.meccha.liveCommand({ chat, cwd: session.cwd, mode: 'default', id, line });
  } catch (err) {
    res = { error: errorText(err) };
  }
  if (res.error) end(id, { ok: false, error: res.error, failure: res.failure });
  return said;
}

/** The facts of one kind out of an answer: facts(res, 'memory'). */
export const facts = (res, kind) => (res.data || []).find((d) => d && d.kind === kind) || null;

/** 'trusted', 'restricted' or null: as the session read the folder. */
export const folderTrust = () => (session ? session.trust : null);

/** Stop what runs now. */
export const stopLine = () => (session ? window.meccha.liveInterrupt({ chat: session.chat }) : null);

/** Settings that a session reads at its start changed: the chats take them up, this one has them. */
export const chatsAnew = (cwd = null) => window.meccha.liveRefresh({ cwd, except: session ? session.chat : null }).catch(() => {});

function close() {
  const { chat } = session || {};
  session = null;
  if (chat) window.meccha.liveClose({ chat }).catch(() => {});
}

/** The dialog is gone. What still runs (an installation) is let finish. */
export function endSession() {
  ending = true;
  if (!waiting.size) close();
}

/** The program was asked to begin anew: it reads the folder again. */
export function sessionAnew() {
  if (session && !waiting.size) close();
}
