// What the person looks at in place of the chat: the whole session of a
// helper, as a chat of its own, or everything a background command printed.
// It lives in the window only: the program has all of it, tells it once, and
// then each thing as it comes (docs/LIVE.md, `watch`).
import { currentChat, noLive } from './state.js';
import { on, emit } from './bus.js';
import * as engine from './chat/engine.js';
import { messagesFromCli } from './chat/saved.js';
import { helpersIn, isGoing, jobsIn } from './crew.js';

let at = null;
const STEER = 'Said while it worked';

/**
 * Null, or { kind: 'agent' | 'task' | 'words', id, parent, error, reads } and with it
 * `chat` (the helper's session: messages as any chat has them, `helper`: its
 * id) or `out` ({ parts: [text], from, to, size, status }).
 */
export const looking = () => (at && at.parent === currentChat() ? at : null);

/** The chat on the page: the helper's that is looked at, else the open one. */
export const pageChat = () => (looking() && at.chat) || currentChat();

const listOf = (here) => (here.kind === 'words' ? [] : here.kind === 'agent' ? helpersIn(here.parent).filter((a) => a.session) : jobsIn(here.parent));
const idOf = (one) => one.session || one.id;

/** What the session says of it now; null when it does not list it. */
export const subject = (here = looking()) => (here && listOf(here).find((one) => idOf(one) === here.id)) || null;

/** The one before and the one after, in the order of the panel, and which it is of how many. */
export function neighbours(here = looking()) {
  if (!here) return { before: null, after: null, index: 0, total: 0 };
  const list = listOf(here);
  const index = list.findIndex((one) => idOf(one) === here.id);
  return { before: index > 0 ? idOf(list[index - 1]) : null, after: index >= 0 && list[index + 1] ? idOf(list[index + 1]) : null, index, total: list.length };
}

function leave() {
  if (!at) return;
  const { parent, kind, id } = at;
  at = null;
  if (kind !== 'words') engine.watch(parent, { [kind]: id, on: false });
}

/** Look at a helper ('agent') or a background command ('task') of the open chat, or at what they write to each other ('words'). */
export function look(kind, id) {
  const parent = currentChat();
  if (!parent || !id || (looking() && at.kind === kind && at.id === id)) return;
  leave();
  at = { kind, id, parent, error: '', reads: true, runs: false };
  // The chat has them itself: nothing is asked for.
  if (kind === 'words') {
    at.reads = false;
    emit('look', 'open');
    return;
  }
  if (kind === 'agent') at.chat = { id: `${parent.id}/${id}`, helper: id, parent, title: '', workspace: parent.workspace, sessionId: null, messages: [], live: noLive(), asks: [], queue: [], untrusted: false };
  else at.out = { parts: [], from: 0, to: 0, size: 0, status: 'running' };
  follow(at);
  emit('look', 'open');
}

/** Back to the chat. */
export function lookAway() {
  if (!at) return;
  leave();
  emit('look', 'closed');
}

async function follow(here) {
  const res = await engine.watch(here.parent, { [here.kind]: here.id });
  if (at !== here || (res.ok && !res.whole)) return;
  if (res.ok) begin(here, res.whole);
  else fail(here, res.error);
}

function fail(here, error) {
  Object.assign(here, { reads: false, error: error || 'Meccha gave no answer.' });
  // Its session is over: the last lines are what is left of it here.
  const { tail = [], status } = (here.out && !here.out.parts.length && subject(here)) || {};
  if (tail.some((l) => l.trim())) Object.assign(here.out, { parts: [`${tail.join('\n')}\n`], status });
  emit('look', 'whole');
}

// ── A helper ─────────────────────────────────────────────────────────────

const lastReply = (chat) => {
  const last = chat.messages[chat.messages.length - 1];
  return last && last.role === 'assistant' ? last : null;
};

/** The reply that is being written: the last, or a new one. */
function reply(here) {
  const { chat } = here;
  let msg = lastReply(chat);
  if (!msg) {
    msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], status: '', meta: null, model: null, startedAt: Date.now() };
    chat.messages.push(msg);
  }
  if (here.runs && msg.done) Object.assign(msg, { done: false, stopped: false, endedAt: undefined });
  if (here.runs) msg.heardAt = Date.now();
  return msg;
}

function begin(here, whole) {
  const { chat } = here;
  here.reads = false;
  here.error = '';
  here.runs = whole.status === 'running';
  chat.title = whole.description || '';
  chat.messages = messagesFromCli({ ...whole, meta: { model: whole.model } }, { runs: here.runs });
  // What it was told stands in front of what Meccha adds to it for the model.
  const [first] = chat.messages;
  const asked = String(whole.prompt || '').trim();
  if (first && first.role === 'user') {
    first.brief = true;
    if (asked && first.text.startsWith(asked)) first.text = asked;
  } else if (asked) chat.messages.unshift({ role: 'user', brief: true, text: asked, attachments: [] });
  for (const msg of chat.messages) for (const block of msg.blocks || []) if (block.type === 'user') block.note = STEER;
  if (here.runs) {
    const msg = reply(here);
    for (const block of whole.writing || []) {
      const kind = block.type === 'thinking' ? 'thinking' : 'text';
      engine.write({ msg, subagents: {} }, chat, { type: 'stream_event', event: { delta: { type: `${kind}_delta`, [kind]: block[kind] || '' } } });
    }
  }
  facts(here);
  emit('look', 'whole');
}

/** One line of its own session. */
function hears(here, event) {
  const { chat } = here;
  if (['progress', 'view', 'web'].includes(event.type)) {
    if (!lastReply(chat)) return;
    // Here it is its own step, not one of a helper for somebody else's.
    const { in_call: _, agent_id: __, ...own } = event;
    engine.hear(chat, own);
  } else if (event.type === 'system' && event.subtype === 'init') return;
  else if (['stream_event', 'assistant', 'user', 'system'].includes(event.type)) {
    const message = event.message || {};
    const said = event.type === 'user' && typeof message.said === 'string' ? message.said.trim() : '';
    const msg = reply(here);
    engine.write({ msg, subagents: {} }, chat, event);
    if (said) {
      msg.blocks.push({ type: 'user', text: said, attachments: [], at: Date.parse(message.at || '') || Date.now(), note: STEER });
      here.said = (here.said || []).filter((text) => text !== said);
      emit('look', 'changed');
    }
    if (!here.runs) engine.closeReply(msg);
  } else return;
  emit('look-message', { chat, msg: lastReply(chat) });
}

/** Whether it works, what waits for the person, and its own helpers, as the chat knows them. */
function facts(here) {
  const { parent, chat } = here;
  if (!chat) return;
  const mine = parent.live.agents.find((a) => a.id === here.id);
  chat.asks = (parent.asks || []).filter((a) => a.agent_id === here.id);
  chat.live.agents = parent.live.agents.filter((a) => a.parentId === here.id);
  if (!mine || here.reads) return;
  if (mine.running && !here.runs) {
    // It works once more: its session went on in the meantime.
    here.reads = true;
    follow(here);
  } else if (!mine.running && here.runs) {
    here.runs = false;
    const msg = lastReply(chat);
    if (!msg) return;
    engine.closeReply(msg);
    msg.stopped = mine.ended === 'stopped';
    msg.model = msg.model || mine.model;
    emit('look-message', { chat, msg });
  }
}

/** Say something to the helper that is looked at. */
export async function sayTo(here, text) {
  const res = await engine.tell(here.parent.id, here.id, text);
  if (res.ok) {
    here.said = [...(here.said || []), text.trim()];
    emit('look', 'changed');
  }
  return res;
}

// ── A background command ─────────────────────────────────────────────────

function prints(here, { text = '', from = 0, to = 0, size = 0, status, error }) {
  if (error) return fail(here, error);
  const { out } = here;
  here.reads = false;
  // What does not follow is a new beginning.
  if (!out.parts.length || from !== out.to) {
    Object.assign(out, { parts: [], from });
    emit('look', 'whole');
  }
  if (text) out.parts.push(text);
  Object.assign(out, { to, size, status: status || out.status });
  emit('look-output', { text });
}

/** What stands before the part that is there; false when that was the beginning. */
export async function readBefore(here) {
  const { out } = here;
  if (!out || !out.from || here.earlier) return false;
  here.earlier = true;
  const { from } = out;
  const res = await engine.get(here.parent.id, 'output', { task: here.id, before: from });
  here.earlier = false;
  if (at !== here || out.from !== from) return false;
  if (!res.ok || !(res.data.from < from)) {
    here.cut = res.ok ? '' : res.error;
    return false;
  }
  out.parts.unshift(res.data.text);
  out.from = res.data.from;
  emit('look-output', { text: res.data.text, before: true });
  return true;
}

export function installLook() {
  on('chat', () => at && !looking() && lookAway());
  on('helper', ({ chat, id, whole, error, event }) => {
    const here = looking();
    if (!here || here.kind !== 'agent' || here.id !== id || here.parent !== chat) return;
    if (whole) begin(here, whole);
    else if (error) fail(here, error);
    else if (event && !here.reads) hears(here, event);
  });
  on('job', ({ chat, task_id: id, ...said }) => {
    const here = looking();
    if (here && here.kind === 'task' && here.id === id && here.parent === chat) prints(here, said);
  });
  for (const name of ['live', 'ask']) on(name, (chatId) => {
    const here = looking();
    if (!here || here.parent.id !== chatId) return;
    facts(here);
    emit('look', 'changed');
  });
}
