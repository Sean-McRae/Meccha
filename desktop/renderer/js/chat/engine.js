// The chats at work. Each has one live session of the CLI (docs/LIVE.md) held
// by the main process: this turns its lines into messages, blocks, questions
// and state, and what the person does into calls. Nothing here touches the
// DOM; the parts listen to 'message', 'ask', 'live' and 'view'.
import { state, noLive, persist, persistSoon, createChat, currentChat, newId, settingsOf, takeSettings, chatAutonomy, setChatAutonomy, autonomyFull, asks } from '../state.js';
import { emit, on } from '../bus.js';
import { jobStep, tasksOf, withoutCost } from '../activity.js';
import { describeTool } from './describe.js';
import { explainFailure } from './failures.js';
import { afterAnswer, checkWords } from './working.js';
import { webWith } from './web.js';
import { takeWords, withWord, writerIn } from './words.js';
import { megabytes, takenApart } from '../composer/words.js';

export { ruleFor, rulesFor } from './rules.js';

// chat id -> the turn that runs: { id, chatId, msg, subagents, stopping, begun,
// slow: the clock after a stop, skipping: only a check is stopped, the answer stands }
const turns = new Map();
// chat id -> what is known of its process: { sent: settings it has, reset: those
// set back to the configuration, runs: which process has a message or command,
// closed: the last one that ended, errors, gone: messages taken back, sending:
// the last message on its way there, jumping: waiting messages are being taken
// back so that one can go first, jumped: that one's id, ends: the background
// commands whose end stands with their step }
const lives = new Map();
const lifeOf = (chatId) => {
  if (!lives.has(chatId)) lives.set(chatId, { chat: null, sent: {}, reset: new Set(), session: null, first: true, check: null, runs: new Map(), closed: null, errors: [], gone: new Map(), title: null, missing: null, sending: null, jumping: false, jumped: null, ends: new Set(), abilities: 0, skills: new Set() });
  return lives.get(chatId);
};

const openCommands = (chat) => (chat ? chat.messages.filter((m) => m.role === 'command' && !m.done) : []);

/** `what`: entries, notes, brains, skills, short, chat, brain:ID. */
export function memoryCleared(what = []) {
  for (const chat of Object.values(state.chats)) {
    const brain = chat.live && chat.live.brain;
    if (!brain || !['brains', `brain:${brain.id}`].some((one) => what.includes(one))) continue;
    chat.live.brain = null;
    emit('live', chat.id);
  }
  emit('memory-cleared', what);
}

/** A reply is being written, or a command runs. */
export const isRunning = (chatId) => !!chatId && (turns.has(chatId) || openCommands(state.chats[chatId]).length > 0);
export const runningChats = () => [...new Set([...turns.keys(), ...Object.keys(state.chats).filter((id) => openCommands(state.chats[id]).length)])];
export const queued = (chatId) => ((state.chats[chatId] || {}).queue || []);

const TITLE = 60;

/** What a chat is called: the first sentence, cut at a word when it is long. */
export function titleOf(text) {
  const line = (String(text).split('\n').find((l) => l.trim()) || '').replace(/\s+/g, ' ').trim();
  // "Hi." or "1." alone says nothing: a sentence has some length.
  const end = /^.{12,}?(?:[.!?…](?=\s)|[。！？])/u.exec(line);
  const sentence = (end ? end[0] : line).replace(/(?<!\.)\.$/, '');
  const letters = [...sentence];
  if (letters.length <= TITLE) return sentence;
  const cut = letters.slice(0, TITLE).join('');
  const space = letters[TITLE] === ' ' ? cut.length : cut.lastIndexOf(' ');
  // Some languages have no spaces, and a long path has none either.
  return `${(space > 20 ? cut.slice(0, space) : cut).replace(/[\s,;:.]+$/, '')}…`;
}

// The session of an incognito chat is in no list of saved ones, and nothing
// that looks there may look for it: it stands under a name of its own.
const sessionIn = (chat) => (chat.incognito ? chat.ownSession : chat.sessionId);
function keepSession(chat, id) {
  if (chat.incognito) chat.ownSession = id;
  else chat.sessionId = id;
}

/** A copy has no session of its own until its first message: it begins with what the other holds. */
const sessionFor = (chat) => (chat && chat.incognito ? { sessionId: chat.ownSession || null, copy: false, incognito: true } : chat && !chat.sessionId && chat.copyOf ? { sessionId: chat.copyOf, copy: true } : { sessionId: chat ? chat.sessionId : null, copy: false });

/** What the main process needs to start the chat's session, or to start it again. */
function startOf(chat) {
  if (!chat.settings) chat.settings = settingsOf(chat);
  const { mode, model, effort } = settingsOf(chat);
  return { chat: chat.id, cwd: chat.workspace, ...sessionFor(chat), mode, model, effort, autonomy: chatAutonomy(chat) };
}

const call = async (name, payload) => {
  try {
    return (await window.meccha[name](payload)) || {};
  } catch (err) {
    return { error: String((err && err.message) || err) };
  }
};

let started = ''; // what was started ahead last
let startedAt = 0;

/** The session of the chat on the screen, or of the new one that would be made. */
export function sessionHere() {
  const chat = currentChat();
  const { mode, model, effort } = settingsOf(chat);
  return { chat: chat ? chat.id : null, cwd: chat ? chat.workspace : state.activeWorkspace, ...sessionFor(chat), mode, model, effort, autonomy: chatAutonomy(chat) };
}

/**
 * The person writes: the program starts meanwhile, so that Enter finds it there.
 * first: the empty box got its first content, which a running session is told too.
 */
export function startAhead(first = false) {
  const chat = currentChat();
  const runs = chat && !['none', 'closed'].includes(chat.live.status);
  if (runs ? !first : !chat && !state.activeWorkspace) return;
  const start = sessionHere();
  if (!runs) {
    // One that waited too long is closed: now and then it is asked for again.
    if (!first && started === JSON.stringify(start) && Date.now() - startedAt < 60000) return;
    started = JSON.stringify(start);
    startedAt = Date.now();
  }
  call('liveAhead', { ...start, first });
}

/** Something is sent to a chat's session: from now on it has these settings. */
export async function toSession(name, chat, payload) {
  const life = lifeOf(chat.id);
  life.chat = chat;
  started = '';
  const start = startOf(chat);
  if (chat.live.status === 'none' || chat.live.status === 'closed') {
    life.sent = { mode: start.mode, model: start.model, effort: start.effort, autonomy: start.autonomy };
    chat.live.status = 'starting';
    emit('live', chat.id);
  }
  const res = await call(name, { ...start, ...payload });
  if (res.error && chat.live.status === 'starting') {
    chat.live.status = 'closed';
    emit('live', chat.id);
  }
  if (res.ok && res.full === false) chat.live.full = false;
  if (res.run && payload.id) {
    life.runs.set(payload.id, res.run);
    // It ended before it was known who had this.
    if (life.closed && life.closed.run === res.run) closed(life.closed);
  }
  return res;
}

/** A command of Meccha's, or one for the shell. A path is neither. */
const isCommand = (text) => /^(\/[A-Za-z][\w:.-]*(\s|$)|!\s*\S)/.test(text);

/**
 * Send a message in a chat (default: the one on screen; none: a new one).
 * While that chat is still answering, it goes into the reply (when: 'now'), or
 * waits for its end ('next'), or ends it and is the next turn ('first'). options: chatId, when, plain (never a command),
 * attachments [{ path, name, kind: 'image' | 'file' | 'folder' }].
 * Answers { ok, chatId, queued?, command? } or { error }.
 */
export async function send(text, options = {}) {
  const prompt = String(text == null ? '' : text).trim();
  const attachments = options.attachments || [];
  if (!prompt && !attachments.length) return { error: 'empty' };
  if (!options.plain && !attachments.length && isCommand(prompt)) return command(prompt, options);
  let chat = options.chatId ? state.chats[options.chatId] : currentChat();
  if (!chat) chat = createChat();
  const id = options.id || newId('m');
  const files = attachments.map((a) => a.path);
  const turn = turns.get(chat.id);
  if (turn) {
    // Before one that is to go first, or after an answer that is only checked,
    // the session does not get it: here is known when it begins.
    const jumps = options.when === 'first' || (options.when !== 'next' && afterAnswer(turn.msg));
    if (jumps || queued(chat.id).some((q) => q.first || q.again)) {
      chat.queue = [...queued(chat.id), { id, text: prompt, attachments, when: 'next', sent: false, ...(jumps ? {} : { again: true }) }];
      persist(chat.id);
      emit('queue', chat.id);
      if (jumps) await interruptWith(chat.id, id);
      return { ok: true, chatId: chat.id, queued: true };
    }
    // Written after Stop was pressed: meant to go out as soon as it has stopped.
    const when = options.when === 'next' || turn.stopping ? 'next' : 'now';
    chat.queue = [...(chat.queue || []), { id, text: prompt, attachments, when, sent: true }];
    persist(chat.id);
    emit('queue', chat.id);
    const res = await (lifeOf(chat.id).sending = toSession('liveSend', chat, { id, text: prompt, files, when }));
    if (!res.error) return { ok: true, chatId: chat.id, queued: true };
    forget(chat, id);
    return { error: res.error };
  }
  const ctx = beginTurn(chat, { id, text: prompt, attachments });
  const res = await toSession('liveSend', chat, { id, text: prompt, files, when: 'now' });
  if (!res.error) return { ok: true, chatId: chat.id };
  if (turns.get(chat.id) !== ctx) return { error: res.error };
  ctx.msg.failure = res.failure || { title: 'Meccha could not start', detail: res.error };
  finish(chat.id, { failed: true });
  return { error: res.error };
}

/** `/memory`, `!dir` or `#lesson`, as in the program itself. What it says becomes an entry of the chat. */
export async function command(text, { chatId } = {}) {
  const line = String(text || '').trim();
  if (!/^[/!#]\s*\S/.test(line)) return { error: 'This is not a command.' };
  let chat = chatId ? state.chats[chatId] : currentChat();
  if (!chat) chat = createChat();
  const now = Date.now();
  if (chat.title === 'New chat') nameIt(chat, titleOf(line));
  const entry = { role: 'command', id: newId('c'), line, markdown: '', data: null, done: false, ok: null, at: now };
  chat.messages.push(entry);
  chat.updatedAt = now;
  persist(chat.id);
  emit('chats');
  emit('busy', chat.id);
  emit('message', { chatId: chat.id, msg: entry, added: true });
  const res = await toSession('liveCommand', chat, { id: entry.id, line });
  if (!res.error) return { ok: true, chatId: chat.id, command: true };
  endCommand(chat, entry, { ok: false, markdown: res.failure ? `${res.failure.title}. ${res.failure.detail}` : res.error });
  return { error: res.error };
}

function endCommand(chat, entry, { ok, markdown = '', data = null }) {
  delete entry.tail;
  entry.markdown += markdown;
  if (data !== null) entry.data = data;
  Object.assign(entry, { done: true, ok, endedAt: Date.now() });
  persist(chat.id);
  emit('message', { chatId: chat.id, msg: entry });
  emit('busy', chat.id);
}

/**
 * Answer what a session asks. permission and plan: { choice: 'allow' |
 * 'always' | 'deny' | 'stop', note? }; question: { answers: [{ labels, other? }] }
 * or { choice: 'deny' }; input: { text } or { choice: 'deny' }. What is typed may
 * be a key: it goes to the process and is kept nowhere here.
 */
export async function answer(chatId, askId, given) {
  const chat = state.chats[chatId];
  const ask = chat && chat.asks.find((a) => a.id === askId);
  if (!ask || ask.answering) return { error: 'This question is no longer open.' };
  ask.answering = true;
  emit('ask', chatId);
  const { choice, note, answers, text } = given || {};
  if (choice) ask.given = { choice, ...(note ? { note } : {}) };
  const res = await call('liveAnswer', { chat: chatId, run: ask.run, id: askId, choice, note, answers, text });
  if (!res.error) {
    // The first of the three ways sends the clearer words beside the person's own.
    const [first] = ((ask.questions[0] || {}).options) || [];
    if (ask.about === 'polish' && ask.polished && first && answers && answers[0].labels.includes(first.label)) reworded(chat, ask.polished);
    return { ok: true };
  }
  ask.answering = false;
  delete ask.given;
  emit('ask', chatId);
  return { error: res.error };
}

/** They want it to end, and it has not yet. */
export const isStopping = (chatId) => !!(turns.get(chatId) || {}).stopping;

const stopWords = (turn) => (turn.skipping ? 'Keeping the answer' : 'Stopping');
const SLOW = 4000; // a step that has not ended by then is spoken of

/** End the turn, or the command that runs. The session stays. */
export function stop(chatId = (currentChat() || {}).id) {
  if (!isRunning(chatId)) return;
  const turn = turns.get(chatId);
  if (turn && !turn.stopping) {
    turn.stopping = true;
    turn.skipping = afterAnswer(turn.msg);
    turn.msg.status = stopWords(turn);
    turn.slow = setTimeout(() => {
      turn.msg.slow = true;
      emit('message', { chatId, msg: turn.msg });
    }, SLOW);
    emit('message', { chatId, msg: turn.msg });
  }
  call('liveInterrupt', { chat: chatId });
}

/** End what is heard, watched along and filmed. It goes on between replies, and ends with the one that runs. */
export const stopListening = async (chatId) => (isRunning(chatId) ? stop(chatId) : call('liveInterrupt', { chat: chatId }));

/** The person's own click, and nothing else: it opens their camera, or closes it. */
export const setCamera = (chatId, on) => call('liveCamera', { chat: chatId, on: !!on });

/** One of the things that are watched along ends; the others go on. */
export const stopWatching = (chatId, id) => call('liveUnwatch', { chat: chatId, id });

export const stopTask = (chatId, taskId) => call('liveStopTask', { chat: chatId, id: taskId });

/** What a session can tell: 'commands' (also without a chat, for a folder), 'state', 'models', 'agent', 'output' of a background command. */
export async function get(chatId, what, { agent, task, before, cwd = state.activeWorkspace } = {}) {
  const chat = state.chats[chatId];
  const res = await call('liveGet', { chat: chat ? chatId : null, cwd: chat ? chat.workspace : cwd, what, agent, task, before });
  return res.ok ? res : { ok: false, error: res.error || 'Meccha gave no answer.' };
}

/** Everything a helper does from now on, or a background command prints: 'helper' and 'job' tell it. `on` false ends it. */
export const watch = (chat, { agent, task, on = true }) => call('liveWatch', { chat: chat.id, session: chat.sessionId, cwd: chat.workspace, agent, task, on });

/** Say something to a helper that works: it reads it before its next step. */
export const tell = (chatId, agent, text) => call('liveTell', { chat: chatId, agent, text });

const askedFor = new Set(); // chat and run whose earlier helpers were asked for

/**
 * Helpers of an earlier run of this chat, which the session that runs does not
 * list, and all they ever wrote to each other: both from the session's files.
 * `again`: another program went on with it.
 */
export async function readHelpers(chat, { again = false } = {}) {
  const key = `${chat.id} ${chat.run || ''}`;
  if (!chat.sessionId || (askedFor.has(key) && !again) || !chat.messages.some((m) => (m.blocks || []).some((b) => /^(Agent|Task)$/.test(b.name)))) return;
  askedFor.add(key);
  const get = async (what) => {
    const res = await call('liveGet', { chat: chat.id, session: chat.sessionId, cwd: chat.workspace, what });
    return res.ok && Array.isArray(res.data) ? res.data : [];
  };
  const [agents, words] = await Promise.all([get('agents'), get('words')]);
  if (state.chats[chat.id] !== chat) return;
  listEarlier(chat, agents);
  for (const word of words) withWord(chat, word);
  emit('words', { chatId: chat.id });
}

function listEarlier(chat, agents) {
  const known = new Set(chat.live.agents.map((a) => a.id));
  const saved = agents.filter((a) => a && a.id && !known.has(a.id)).map((a) => agentOf(chat, ofSession(chat, a, chat.sessionId)));
  if (!saved.length) return;
  chat.live.agents = [...saved.map((a) => ({ ...a, running: false, old: true })), ...chat.live.agents];
  emit('live', chat.id);
}

/** A step does not listen to the stop: its process ends, with everything it started. The next message starts it again. */
export const endByForce = (chatId) => call('liveClose', { chat: chatId, force: true });

/**
 * Stop the turn and begin the next one with this waiting message; the others
 * keep their order behind it. The session gives back all that waits before it
 * is told to stop: so it cannot begin with another, or have one twice.
 */
export async function interruptWith(chatId, queueId) {
  const chat = state.chats[chatId];
  const item = chat && queued(chatId).find((q) => q.id === queueId);
  if (!item) return { error: 'empty' };
  if (!isRunning(chatId)) return sendQueued(chatId, queueId);
  if (item.first) return { ok: true };
  const others = queued(chatId).filter((q) => q !== item);
  for (const other of others) delete other.first;
  item.first = true;
  chat.queue = [item, ...others];
  persist(chatId);
  emit('queue', chatId);
  const life = lifeOf(chatId);
  if (life.jumping) return { ok: true }; // whichever is first when that is done
  life.jumping = true;
  await takeAllBack(chat);
  life.jumping = false;
  // Taken in at this very moment: the model reads it as its next step.
  if (isRunning(chatId) && queued(chatId).some((q) => q.first)) stop(chatId);
  goOn(chat);
  return { ok: true };
}

/** What waits in the session waits here again. One it has begun with, or taken in, stays its own: a line says so. */
async function takeAllBack(chat) {
  await lifeOf(chat.id).sending;
  const ids = queued(chat.id).filter((q) => q.sent).map((q) => q.id);
  if (!ids.length) return;
  const { free = [], taken = [] } = await call('liveTakeBack', { chat: chat.id, ids });
  for (const item of queued(chat.id)) {
    if (free.includes(item.id)) Object.assign(item, { sent: false, known: false, again: true });
    else if (taken.includes(item.id)) delete item.first;
  }
  persist(chat.id);
  emit('queue', chat.id);
}

/** Nothing runs any more: begin with the message that was to go first. */
async function goOn(chat) {
  const life = lifeOf(chat.id);
  const first = () => queued(chat.id).find((q) => q.first);
  if (!first() || life.jumping || turns.has(chat.id) || !state.chats[chat.id]) return;
  if (first().sent) {
    // The session was too busy to give it back before.
    life.jumping = true;
    await takeAllBack(chat);
    life.jumping = false;
  }
  const item = first();
  if (!item || item.sent || turns.has(chat.id)) return;
  forget(chat, item.id);
  life.jumped = item.id;
  send(item.text, { chatId: chat.id, attachments: item.attachments, plain: true, id: item.id });
}

/** The message that went first has its turn: the others wait behind it, in their order. */
async function sendAgain(chat) {
  for (let item; (item = queued(chat.id).find((q) => q.again)); ) {
    delete item.again;
    if (!turns.has(chat.id)) continue;
    Object.assign(item, { sent: true, when: 'next' });
    const sending = toSession('liveSend', chat, { id: item.id, text: item.text, files: (item.attachments || []).map((a) => a.path), when: 'next' });
    lifeOf(chat.id).sending = sending;
    if ((await sending).error) item.sent = false;
  }
  persist(chat.id);
  emit('queue', chat.id);
}

/** A turn has a message: is it the one the others waited behind? */
function wentFirst(chat, id) {
  const life = lifeOf(chat.id);
  if (!id || id !== life.jumped) return;
  life.jumped = null;
  Promise.resolve().then(() => sendAgain(chat));
}

/** Send a waiting message now: into the reply that runs, or as the next turn. */
export function sendQueued(chatId, queueId) {
  const item = unqueue(chatId, queueId);
  if (!item) return { error: 'empty' };
  return send(item.text, { chatId, attachments: item.attachments, plain: true });
}

/** Take back a message that waits. Gives it, or null when it is gone already. */
export function unqueue(chatId, queueId) {
  const chat = state.chats[chatId];
  const item = chat && queued(chatId).find((q) => q.id === queueId);
  if (!item) return null;
  if (item.sent) {
    // The session may have begun with it at this very moment.
    lifeOf(chatId).gone.set(queueId, item);
    call('liveUnqueue', { chat: chatId, id: queueId });
  }
  forget(chat, queueId);
  return item;
}

function forget(chat, queueId) {
  chat.queue = queued(chat.id).filter((q) => q.id !== queueId);
  persist(chat.id);
  emit('queue', chat.id);
}

/** The message a turn or a reply took in, out of those that wait. */
function takeWaiting(chat, id) {
  const { gone } = lifeOf(chat.id);
  const item = queued(chat.id).find((q) => q.id === id) || gone.get(id) || null;
  gone.delete(id);
  if (queued(chat.id).some((q) => q.id === id)) forget(chat, id);
  return item;
}

// ── Turns ────────────────────────────────────────────────────────────────

function nameIt(chat, title) {
  chat.title = title;
  lifeOf(chat.id).title = title;
}

/** `said`: the person's message, or null when Meccha begins by itself. */
function beginTurn(chat, said, { id = said && said.id, why = null } = {}) {
  if (turns.has(chat.id)) finish(chat.id);
  const now = Date.now();
  if (said) {
    if (chat.title === 'New chat') nameIt(chat, titleOf(said.text || said.attachments[0].name));
    chat.messages.push({ role: 'user', id: said.id, text: said.text, attachments: said.attachments || [], at: now });
  }
  const msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], meta: null, status: '', startedAt: now, heardAt: now, ...(why ? { why } : {}) };
  chat.messages.push(msg);
  chat.updatedAt = now;
  const ctx = { id, chatId: chat.id, msg, run: 0, subagents: {}, stopping: false, begun: false };
  turns.set(chat.id, ctx);
  lifeOf(chat.id).errors = [];
  persist(chat.id);
  emit('chats');
  emit('busy', chat.id);
  emit('message', { chatId: chat.id, msg, added: true });
  return ctx;
}

/** The turn drawn for the message just sent is that of one that waited. */
function giveWay(chat, ctx, id) {
  const at = chat.messages.findIndex((m) => m.role === 'user' && m.id === ctx.id);
  const said = takeWaiting(chat, id);
  const now = Date.now();
  const message = { role: 'user', id, text: said.text, attachments: said.attachments || [], at: now };
  if (at >= 0) {
    const [own] = chat.messages.splice(at, 1, message);
    chat.queue = [...queued(chat.id), { id: own.id, text: own.text, attachments: own.attachments, when: 'now', sent: true }];
  } else chat.messages.splice(chat.messages.indexOf(ctx.msg), 0, message);
  Object.assign(ctx, { id, begun: true });
  persist(chat.id);
  emit('chat', currentChat());
  emit('queue', chat.id);
}

function finish(chatId, { failed = false, stopped = false } = {}) {
  const ctx = turns.get(chatId);
  if (!ctx) return;
  if (stopped) ctx.stopping = true; // the app ended it, for an update say
  turns.delete(chatId);
  clearTimeout(ctx.slow);
  const chat = state.chats[chatId];
  const { msg } = ctx;
  if (ctx.skipping && msg.checking) msg.notes.push('The check was skipped.');
  closeReply(msg);
  msg.stopped = ctx.stopping && !ctx.skipping;
  if (failed && !ctx.stopping) {
    msg.error = true;
    if (!msg.failure) msg.failure = explainFailure('');
    // The CLI no longer knows this conversation: the next message starts one.
    if (chat && /^session .*was not found/i.test(msg.failure.raw || '')) chat.sessionId = chat.ownSession = chat.copyOf = null;
  }
  if (!chat) {
    // Deleted while it was writing.
    emit('busy', chatId);
    return;
  }
  chat.updatedAt = Date.now();
  if (currentChat() !== chat) chat.unread = true;
  persist(chatId);
  emit('message', { chatId, msg });
  emit('busy', chatId);
  emit('chats');
  emit('finished', { chatId, msg });
  // Not before whoever ends it here is done: its process may be gone as well.
  Promise.resolve().then(() => goOn(chat));
}

// ── Lines of the session ─────────────────────────────────────────────────

function appendLive(msg, type, text) {
  const last = msg.blocks[msg.blocks.length - 1];
  if (last && last.type === type && last.live) {
    last.text += text;
    return;
  }
  endThought(last);
  msg.blocks.push({ type, text, live: true, ...(type === 'thinking' ? { startedAt: Date.now() } : {}) });
}

function endThought(block) {
  if (block && block.type === 'thinking' && block.startedAt && !block.endedAt) block.endedAt = Date.now();
}

/**
 * Take away what was written live; the whole message follows, or the server
 * starts over. `at`: where it stood, before anything the person said since.
 */
function takeLive(msg) {
  const live = msg.blocks.filter((b) => b.live);
  const at = live.length ? msg.blocks.indexOf(live[0]) : msg.blocks.length;
  msg.blocks = msg.blocks.filter((b) => !b.live);
  endThought(live[live.length - 1]);
  return { live, at };
}

/**
 * Ids of helpers that a text of the CLI says have ended: their report, or the
 * result of a helper that was waited for. One that was only started goes on.
 */
export function endedAgents(text) {
  const ended = [...text.matchAll(/<agent-report id="([^"]+)"[^>]*\bstatus="/g)].map((m) => m[1]);
  const last = /\[agent_id: ([^\]\s]+)\]\s*$/.exec(text);
  if (last && !/^(Started|Queued) background agent/.test(text)) ended.push(last[1]);
  return ended;
}

/** A helper's own helpers carry its id in front, and end with it. */
function dropAgents(ctx, ids) {
  if (!ids.length || !ctx.msg.agents) return;
  for (const id of Object.keys(ctx.subagents)) if (ids.some((e) => id === e || id.startsWith(`${e}-sub-`))) delete ctx.subagents[id];
  ctx.msg.agents = { ...ctx.subagents };
}

export const resultText = (content) =>
  typeof content === 'string'
    ? content
    : Array.isArray(content)
      ? content.map((x) => (x && x.text) || '').join('\n')
      : content == null
        ? ''
        : JSON.stringify(content);

export function toolBlock(block, status) {
  return {
    type: 'tool',
    id: block.id,
    name: block.name,
    summary: describeTool(block.name, block.input),
    input: block.input,
    status, // running | ok | error | denied | stopped
    result: '',
    startedAt: Date.now(),
  };
}

const LIVE_LINES = {
  ready(chat, event) {
    const life = lifeOf(chat.id);
    life.first = true;
    life.session = event.session_id || null;
    chat.live = { ...chat.live, status: 'ready', full: event.protocol !== 0, autonomy: null };
    emit('live', chat.id);
  },
  turn(chat, event) {
    wentFirst(chat, event.id);
    // Before anything was said there is nothing to go on with.
    keepSession(chat, lifeOf(chat.id).session || sessionIn(chat));
    const now = turns.get(chat.id);
    const entry = event.id && chat.messages.find((m) => m.role === 'command' && m.id === event.id && !m.done);
    // What the command had to say is said: the rest is a reply, for hours perhaps.
    if (entry) endCommand(chat, entry, { ok: true });
    if (now && !now.begun && now.id !== event.id && queued(chat.id).some((q) => q.id === event.id)) {
      // One that waited since a stop goes first, and the one just sent goes into its reply.
      giveWay(chat, now, event.id);
      return;
    }
    if (now && !now.begun && (now.id === event.id || !now.msg.blocks.length)) {
      // The second: Meccha had just begun by itself, and takes the message into that.
      now.begun = true;
      return;
    }
    const said = event.id ? takeWaiting(chat, event.id) : null;
    // A command that begins a turn (a skill) stands in the chat already.
    beginTurn(chat, said, { id: event.id || null, why: said ? null : event.why || null }).begun = true;
    turns.get(chat.id).run = chat.run;
  },
  steered(chat, event) {
    wentFirst(chat, event.id);
    const ctx = turns.get(chat.id);
    const said = takeWaiting(chat, event.id);
    if (!ctx || !said) return;
    ctx.msg.blocks.push({ type: 'user', id: said.id, text: said.text, attachments: said.attachments || [], at: Date.now() });
  },
  queue(chat, event) {
    const life = lifeOf(chat.id);
    const ids = new Set(Array.isArray(event.ids) ? event.ids : []);
    for (const item of queued(chat.id)) if (ids.has(item.id)) item.known = true;
    clearTimeout(life.missing);
    // One that is no longer there went into a turn (a line says so), or was
    // dropped after a stop: then the person decides.
    life.missing = setTimeout(() => {
      const lost = queued(chat.id).filter((q) => q.sent && q.known && !ids.has(q.id));
      if (!lost.length) return;
      for (const item of lost) Object.assign(item, { sent: false, known: false });
      persist(chat.id);
      emit('queue', chat.id);
    }, 1000);
  },
  state: takeState,
  ask(chat, event) {
    const { type, tool_use_id: toolUseId = null, ...rest } = event;
    for (const name of Object.keys(rest)) if (rest[name] === null && name !== 'always' && name !== 'agent') delete rest[name];
    const ask = { agent: null, tool: '', input: {}, title: '', warnings: [], said: '', reason: '', always: null, text: '', questions: [], prompt: '', secret: false, ...rest, id: String(event.id), run: chat.run, toolUseId, at: Date.now(), answering: false };
    // Helpers of one kind are told apart by what they do.
    const helper = ask.agent_id && chat.live.agents.find((a) => a.id === ask.agent_id);
    if (helper && helper.description) ask.agent = { type: ask.agent, description: helper.description };
    // Said again, as when another mode changes what would become of it: the same
    // ask, with its place, and with the answer that may be on its way.
    const before = chat.asks.find((a) => a.id === ask.id && a.run === ask.run);
    if (before) {
      const { at, answering } = before;
      Object.assign(before, ask, { at, answering, autonomy: ask.autonomy });
      emit('ask', chat.id);
      return;
    }
    chat.asks = [...chat.asks.filter((a) => a.id !== ask.id), ask];
    if (currentChat() !== chat) chat.unread = true;
    emit('ask', chat.id);
    emit('chats');
  },
  ask_closed(chat, event) {
    const ask = chat.asks.find((a) => a.id === String(event.id));
    if (!ask) return;
    chat.asks = chat.asks.filter((a) => a !== ask);
    const tool = ask.toolUseId && toolOf(chat, ask.toolUseId);
    // Closed by full autonomy the call was judged again: that is no yes of the person's.
    if (tool && ask.given && event.why !== 'autonomy') tool.decision = ask.given;
    emit('ask', chat.id);
    emit('chats');
  },
  output(chat, event) {
    const entry = chat.messages.find((m) => m.role === 'command' && m.id === event.id);
    if (!entry) return;
    if (entry.done) {
      // It began a turn, which had its own end.
      if (event.done && event.ok === false && entry.ok) endCommand(chat, entry, { ok: false, markdown: event.markdown || '' });
      return;
    }
    if (event.done) endCommand(chat, entry, { ok: event.ok !== false, markdown: event.markdown || '', data: event.data ?? null });
    else {
      entry.markdown += event.markdown || '';
      if (event.data !== undefined) entry.data = event.data;
      persistSoon(chat.id);
      emit('message', { chatId: chat.id, msg: entry });
    }
  },
  progress(chat, event) {
    if (event.id) {
      const entry = chat.messages.find((m) => m.role === 'command' && m.id === event.id && !m.done);
      if (!entry) return;
      entry.tail = Array.isArray(event.tail) ? event.tail : [];
      return void emit('message', { chatId: chat.id, msg: entry });
    }
    const tool = toolOf(chat, event.tool_use_id);
    if (tool && tool.status === 'running') tool.tail = Array.isArray(event.tail) ? event.tail : [];
    emit('progress', chat.id);
  },
  /** The speech model that `/voice` fetches. What is spoken goes to the message box, not here. */
  dictation(chat, { event }) {
    const entry = chat.messages.findLast((m) => m.role === 'command' && !m.done && /^\/voice\b/.test(m.line));
    if (!entry || !event || event.type !== 'progress' || !event.total) return;
    entry.tail = [`Downloading the speech model: ${Math.floor(event.done / 1e6)} of ${megabytes(event.total)}`];
    emit('message', { chatId: chat.id, msg: entry });
  },
  /** Voice mode. What was said is a message of theirs that is on its way; the rest is for its view. */
  talk(chat, { id, event }) {
    if (!event) return;
    if (event.type === 'said' && event.message) {
      chat.queue = [...queued(chat.id), { id: event.message, text: String(event.text || ''), attachments: [], when: 'now', sent: true }];
      persist(chat.id);
      emit('queue', chat.id);
    }
    emit('talk-event', { chatId: chat.id, id, event });
  },
  /** The model says nothing yet: it reads what it was sent, for minutes on a slow computer. The first word ends it. */
  reading(chat, { read, of }) {
    const ctx = turns.get(chat.id);
    if (!ctx) return;
    if (!(of > 0) || !(read >= 0)) ctx.msg.status = 'Reading your question';
    else ctx.msg.status = read >= of ? '' : `The model is reading, ${Math.floor((100 * read) / of)} % done`;
  },
  agent(chat, event) {
    const before = chat.live.agents.find((a) => a.id === event.id);
    const agent = agentOf(chat, ofSession(chat, { ...event, running: event.kind !== 'end' }), before);
    chat.live.agents = before ? chat.live.agents.map((a) => (a === before ? agent : a)) : [...chat.live.agents, agent];
    emit('live', chat.id);
  },
  /** Somebody cleared the memory, here or elsewhere: every page that shows it begins anew. */
  memory_cleared: (chat, { what }) => memoryCleared(what),
  /** What a helper does that somebody looks at (look.js). */
  helper: (chat, { agent_id: id, whole, error, event }) => emit('helper', { chat, id, whole, error, event }),
  /** What a background command prints that somebody looks at. */
  job: (chat, { type, ...said }) => emit('job', { chat, ...said }),
  view(chat, event) {
    // What a helper sees stands at the step that sent the helper out.
    const own = toolOf(chat, event.tool_use_id);
    const tool = own || toolOf(chat, event.in_call);
    const agent = !own && event.agent_id ? chat.live.agents.find((a) => a.id === event.agent_id) : null;
    // A line may say only what is new: the picture and the window are then those of before.
    const before = ((tool && tool.views) || []).findLast((v) => v.source === event.source && (v.agentId || null) === (own ? null : event.agent_id || null)) || {};
    const picture = event.path ? event : before;
    const view = {
      source: event.source, path: picture.path || null, width: picture.width, height: picture.height,
      pointer: Array.isArray(event.pointer) ? event.pointer : null, click: !!event.click, what: event.what || '',
      app: event.app ?? before.app ?? '', window: event.window ?? before.window ?? null,
      wait: ['pause', 'window'].includes(event.wait) ? event.wait : '', at: Date.now(),
      ...(!own && event.agent_id ? { agentId: event.agent_id, helper: (agent && agent.description) || 'A helper' } : {}),
    };
    if (tool) tool.views = [...(tool.views || []), view];
    const msg = chat.messages.findLast((m) => m.role === 'assistant') || null;
    emit('view', { chatId: chat.id, msg, toolId: tool ? tool.id : null, view });
  },
  web(chat, event) {
    const own = toolOf(chat, event.tool_use_id);
    const tool = own || toolOf(chat, event.in_call);
    const msg = chat.messages.findLast((m) => m.role === 'assistant') || null;
    // What Meccha looks up beside its steps belongs to the reply.
    const holder = tool || msg;
    if (!holder || !event.id) return;
    // Its first line can come before the step does: then it moves there, and is not there twice.
    const early = tool && msg && (msg.web || []).find((it) => it.id === event.id);
    if (early) {
      msg.web = msg.web.filter((it) => it !== early);
      tool.web = [...(tool.web || []), early];
    }
    const agent = !own && event.agent_id ? chat.live.agents.find((a) => a.id === event.agent_id) : null;
    holder.web = webWith(holder.web || [], event, !own && event.agent_id ? { agentId: event.agent_id, helper: (agent && agent.description) || 'A helper' } : {});
    emit('web', { chatId: chat.id, msg, toolId: tool ? tool.id : null });
  },
  /** An agent at work wrote to another one. */
  word(chat, event) {
    if (withWord(chat, event)) emit('words', { chatId: chat.id });
  },
  draft(chat, event) {
    const text = String(event.text || '');
    // Its message, with those that went into the same prompt.
    const said = (i) => [chat.messages[i], ...((chat.messages[i + 1] || {}).blocks || []).filter((b) => b.type === 'user')];
    const at = chat.messages.findLastIndex((m, i) => m.role === 'user' && (m.text ? text.startsWith(m.text) : takenApart(text, said(i))));
    const own = at >= 0 && takenApart(text, said(at));
    if (at >= 0) {
      // What was said since is no longer part of the session. Commands are not a part of it.
      const from = chat.messages[at].at || Infinity;
      chat.words = chat.words.filter((w) => w.at < from);
      chat.messages = chat.messages.filter((m, i) => i < at || m.role === 'command');
      emit('chat', currentChat());
    }
    persist(chat.id);
    const turn = turns.get(chat.id);
    if (turn) turn.drafted = true;
    emit('draft', { chatId: chat.id, text, ...(own && own.files.length ? own : {}) });
  },
};

const toolOf = (chat, id) => {
  for (let i = chat.messages.length - 1; i >= 0; i -= 1) {
    const tool = (chat.messages[i].blocks || []).find((b) => b.type === 'tool' && b.id === id);
    if (tool) return tool;
  }
  return null;
};

/** The helpers of the chat itself name its session as what they belong to. */
const ofSession = (chat, agent, session = lifeOf(chat.id).session) => (agent.parent_id && agent.parent_id === session ? { ...agent, parent_id: null } : agent);

/** What a helper is at, by its last line: { doing, step }. A step is a tool and what it is used on. */
function doingOf(chat, { what, name, now, doing }, before) {
  if (what === 'tool_start') return { doing: [name, now].filter(Boolean).join(' '), step: { name: name || '', target: now || '' } };
  if (what === 'writing') return { doing: 'Writing', step: null };
  const writer = what === 'notice' && writerIn(chat, now || '');
  if (writer) return { doing: `Reading what ${writer} wrote to it`, step: null };
  if (what === 'notice' && now) return { doing: now, step: null };
  if (what) return { doing: 'Thinking', step: null };
  if (doing !== undefined && doing !== null && doing !== before.doing) return { doing, step: null };
  return { doing: before.doing ?? '', step: before.step ?? null };
}

/** A helper as the window keeps it. Lines about it may leave out what was said before. */
function agentOf(chat, from, before = {}) {
  const pick = (...names) => names.map((n) => from[n]).find((v) => v !== undefined && v !== null);
  const now = from.status || from.state || '';
  const over = from.running === undefined ? !!now && !/^(running|queued|pending|starting|waiting)$/i.test(now) : !from.running;
  const how = over ? (/fail|error/i.test(now) ? 'error' : /stop|kill|cancel/i.test(now) ? 'stopped' : now ? 'ok' : before.ended || 'ok') : null;
  return {
    id: from.id,
    parentId: pick('parent_id', 'parentId') ?? before.parentId ?? null,
    // `type` of a line is the line's own.
    type: pick('agent_type', 'subagent_type') ?? (from.type === 'agent' ? undefined : from.type) ?? before.type ?? '',
    description: pick('description') ?? before.description ?? '',
    model: pick('model') ?? before.model ?? null,
    called: pick('called') ?? before.called ?? '', // by the other agents
    ...(over ? { doing: '', step: null } : doingOf(chat, from, before)),
    // Waits for a turn, or for its own helpers.
    waits: over || from.what ? '' : before.waits || '',
    steps: pick('tool_calls') ?? (before.steps || 0) + (from.what === 'tool_start' ? 1 : 0),
    ended: how,
    tokens: pick('tokens') ?? before.tokens ?? 0,
    summary: pick('summary') ?? before.summary ?? '',
    durationMs: pick('duration_ms', 'durationMs') ?? before.durationMs ?? null,
    running: !over,
    // One that works once more begins anew.
    startedAt: (from.kind === 'start' ? null : before.startedAt) || Date.parse(from.started_at) || (from.running || from.kind ? Date.now() : null),
  };
}

function takeState(chat, event) {
  const { live } = chat;
  const life = lifeOf(chat.id);
  if (event.session_id && event.session_id !== life.session) {
    // /clear or /resume: another session, empty perhaps until something is said in it.
    if (life.session) keepSession(chat, turns.has(chat.id) ? event.session_id : null);
    life.session = event.session_id;
  }
  const has = (name) => event[name] !== undefined;
  // Only a change of the session's own: an older line may cross what the person just chose.
  const own = {};
  // What the first line says is what it was started with, except that a mode may not be possible here.
  const names = life.first ? [] : ['mode', 'model', 'effort'];
  if (life.first && life.sent.mode && has('mode') && event.mode !== life.sent.mode) own.mode = event.mode;
  life.first = false;
  for (const name of names) if (has(name) && live[name] !== null && event[name] !== live[name] && event[name] !== life.sent[name] && !life.reset.delete(name)) own[name] = event[name];
  // It ended there, by a mode that asks: it must not come back with the next start.
  const ended = live.autonomy === 'full' && event.autonomy === 'ask' && !life.waits;
  for (const name of ['mode', 'modes', 'model', 'effort', 'context', 'todos', 'mission', 'trust', 'autonomy']) if (has(name)) live[name] = event[name] ?? noLive()[name];
  if (live.context) chat.context = live.context; // for when the chat is opened again
  if (has('autonomy')) life.told = event.autonomy;
  const needs = has('needs') ? Number(event.needs) || 0 : live.needs;
  const waits = needs !== live.needs;
  if (has('brain')) live.brain = event.brain || null;
  if (has('listening')) live.listening = (Array.isArray(event.listening) ? event.listening : []).filter((name) => typeof name === 'string' && name);
  for (const name of ['watching', 'recording']) if (has(name)) live[name] = (Array.isArray(event[name]) ? event[name] : []).filter((w) => w && typeof w === 'object');
  if (has('camera')) live.camera = event.camera ? { on: event.camera.on === true, asked: event.camera.asked === true } : null;
  live.needs = needs;
  if (Array.isArray(event.tasks)) {
    live.tasks = event.tasks.map((t) => ({ ...t, tail: Array.isArray(t.tail) ? t.tail : String(t.tail || '').split('\n').filter(Boolean) }));
    keepEnds(chat);
  }
  if (Array.isArray(event.agents)) {
    const listed = new Set(event.agents.map((a) => a.id));
    live.agents = [...live.agents.filter((a) => !listed.has(a.id)), ...event.agents.map((a) => agentOf(chat, ofSession(chat, a), live.agents.find((b) => b.id === a.id)))];
  }
  if (Object.keys(own).length) {
    Object.assign(life.sent, own);
    takeSettings(chat, own);
  }
  if (ended) {
    life.sent.autonomy = 'ask';
    setChatAutonomy(chat, 'ask');
    emit('autonomy-ended', chat.id);
  }
  if (event.title && event.title !== chat.title && (chat.title === 'New chat' || chat.title === life.title)) {
    nameIt(chat, String(event.title));
    persist(chat.id);
    emit('chats');
  }
  if (has('trust')) setUntrusted(chat, event.trust === false || (!!event.trust && event.trust.trusted === false) || /^(restricted|untrusted)/i.test(String(event.trust)));
  if (waits) emit('chats');
  if (has('abilities') && event.abilities !== life.abilities) {
    life.abilities = event.abilities;
    emit('abilities', chat.workspace);
  }
  if (Array.isArray(event.new_skills)) madeSkills(chat, life, event.new_skills);
  emit('live', chat.id);
}

/** A skill Meccha made stands under the reply it was made in: what it is called, and that it can be used. */
function madeSkills(chat, life, names) {
  const fresh = names.filter((name) => typeof name === 'string' && name && !life.skills.has(name));
  const turn = turns.get(chat.id);
  const msg = turn ? turn.msg : chat.messages.findLast((m) => m.role === 'assistant');
  if (!fresh.length || !msg) return;
  fresh.forEach((name) => life.skills.add(name));
  msg.skills = [...new Set([...(msg.skills || []), ...fresh])];
  persist(chat.id);
  emit('message', { chatId: chat.id, msg });
}

/** The program forgets its background commands when it ends: how each ended stays with the step that started it. */
function keepEnds(chat, gone = false) {
  // The life of a deleted chat is over: it must not begin again here.
  const { ends } = lives.get(chat.id) || { ends: new Set() };
  let kept = false;
  for (const task of tasksOf(chat.live)) {
    const key = `${task.id} ${task.startedAt} ${task.code}`;
    const running = task.status === 'running';
    if (ends.has(key) || (running && !gone)) continue;
    const block = jobStep(chat.messages, task);
    if (!block) continue;
    ends.add(key);
    block.job = { status: running ? 'ended' : task.status, exit: task.exit, ms: task.ms };
    kept = true;
  }
  if (kept) persist(chat.id);
}

function setUntrusted(chat, untrusted) {
  if (!!chat.untrusted === untrusted) return;
  chat.untrusted = untrusted;
  persist(chat.id);
  emit('trust', chat.id);
}

/** Lines that add words to the end of a reply, or change nothing in it. */
const ADDS = new Set(['stream_event', 'agent', 'helper', 'job']);

function take(chat, event) {
  if (Object.hasOwn(LIVE_LINES, event.type)) {
    LIVE_LINES[event.type](chat, event);
    // What a helper sees is a part of its own session as well.
    if (event.agent_id && !['helper', 'ask'].includes(event.type)) emit('helper', { chat, id: event.agent_id, event });
  } else if (!event.parent_tool_use_id) handle(chat, event); // what helpers write is their own
}

/** Everything that arrived within one frame: one change for whoever draws it. */
function handleAll({ chat: chatId, run, events }) {
  const chat = state.chats[chatId];
  if (!chat) return;
  chat.run = run;
  const running = turns.get(chatId);
  if (running && !running.run) running.run = run;
  let changed = null;
  let tail = true;
  for (const event of events || []) {
    if (!event || typeof event !== 'object') continue;
    if (!ADDS.has(event.type)) tail = false;
    try {
      take(chat, event);
    } catch (err) {
      // What came with it still counts: an end among it would be missed.
      console.error(`A line of the session failed: ${event.type}`, err);
    }
    changed = turns.get(chatId) || changed;
  }
  if (!changed || changed.msg.done) return;
  changed.msg.heardAt = Date.now();
  if (changed.stopping) changed.msg.status = stopWords(changed);
  chat.updatedAt = Date.now();
  persistSoon(chatId);
  emit('message', { chatId, msg: changed.msg, tail });
}

function handle(chat, event) {
  let ctx = turns.get(chat.id);
  if (!ctx) {
    if (event.type === 'system' && event.subtype === 'status' && event.status === 'notice') addNote(chat, event.message);
    if (event.type !== 'assistant' && event.type !== 'stream_event') return;
    ctx = beginTurn(chat, null);
  }
  if (event.type === 'result') endTurn(chat, ctx, event);
  else write(ctx, chat, event);
  // A background command can be over before its step has said which one it is.
  if (event.type === 'user') keepEnds(chat);
}

/** A line of the model's work goes into the reply of `ctx`: { msg, subagents }. */
export function write(ctx, chat, event) {
  const { msg } = ctx;
  if (event.type === 'assistant' && event.message && event.message.model) msg.model = event.message.model;
  if (['stream_event', 'assistant', 'user'].includes(event.type)) {
    // It works on: with what the check found, or with what the person said.
    delete msg.checking;
    delete msg.answeredAt;
    ctx.skipping = false;
  }
  if (event.type === 'system') handleSystem(ctx, chat, msg, event);
  else if (event.type === 'stream_event') {
    const delta = event.event && event.event.delta;
    if (delta && delta.type === 'text_delta' && delta.text) appendLive(msg, 'text', delta.text);
    else if (delta && delta.type === 'thinking_delta' && delta.thinking) appendLive(msg, 'thinking', delta.thinking);
    if (msg.status) msg.status = '';
  } else if (event.type === 'assistant') {
    msg.status = '';
    const { live, at } = takeLive(msg);
    const thoughts = live.filter((b) => b.type === 'thinking');
    const blocks = [];
    for (const block of (event.message && event.message.content) || []) {
      if (!block) continue;
      if (block.type === 'text' && block.text) blocks.push({ type: 'text', text: block.text });
      else if (block.type === 'thinking' && block.thinking) {
        const { startedAt, endedAt } = thoughts.shift() || {};
        blocks.push({ type: 'thinking', text: block.thinking, ...(startedAt ? { startedAt, endedAt } : {}) });
      } else if (block.type === 'tool_use') blocks.push(toolBlock(block, 'running'));
    }
    msg.blocks.splice(at, 0, ...blocks);
    if (blocks.some((b) => b.type === 'text') && !blocks.some((b) => b.type === 'tool')) msg.answeredAt = Date.now();
  } else if (event.type === 'user') {
    for (const block of (event.message && event.message.content) || []) {
      if (block && block.type === 'text' && typeof block.text === 'string') {
        dropAgents(ctx, endedAgents(block.text));
        // Only what Meccha itself put there: the person may write anything.
        if (!event.message.said) msg.blocks.push(...takeWords(block.text, Date.now()).words);
      }
      if (!block || block.type !== 'tool_result') continue;
      const tool = msg.blocks.find((b) => b.type === 'tool' && b.id === block.tool_use_id);
      if (!tool) continue;
      tool.status = block.is_error ? (tool.decision && /^(deny|stop)$/.test(tool.decision.choice) ? 'denied' : 'error') : 'ok';
      tool.result = withoutCost(resultText(block.content));
      tool.endedAt = Date.now();
      delete tool.tail;
      if (tool.name === 'Tell') {
        const { words, rest } = takeWords(tool.result, tool.endedAt);
        tool.result = rest;
        msg.blocks.push(...words);
      }
      if (/^(Agent|Task|AgentWait)$/.test(tool.name)) dropAgents(ctx, endedAgents(tool.result));
      else if (tool.name === 'TaskStop' && tool.status === 'ok' && tool.input) dropAgents(ctx, [tool.input.task_id]);
    }
  }
}

/** One of the session's own lines, in another chat than its own: a helper's. */
export const hear = (chat, event) => Object.hasOwn(LIVE_LINES, event.type) && LIVE_LINES[event.type](chat, event);

/** Nothing is written into this reply any more. */
export function closeReply(msg) {
  for (const name of ['slow', 'checking', 'answeredAt', 'heardAt']) delete msg[name];
  msg.done = true;
  msg.status = '';
  msg.endedAt = Date.now();
  delete msg.agents; // what goes on is in chat.live.agents
  for (const block of msg.blocks) {
    endThought(block);
    delete block.tail;
    if (block.type === 'text' || block.type === 'thinking') block.live = false;
    if (block.type === 'tool' && block.status === 'running') block.status = 'stopped';
  }
}

function endTurn(chat, ctx, event) {
  const { msg } = ctx;
  takeResult(msg, event);
  keepSession(chat, event.session_id || lifeOf(chat.id).session || sessionIn(chat));
  if (event.subtype === 'interrupted') ctx.stopping = true;
  finish(chat.id);
  if (event.subtype === 'not_sent') takeBack(chat, ctx);
}

/** The message never reached the model: it is no part of the chat, and its words are in the message box. */
function takeBack(chat, ctx) {
  const said = chat.messages.find((m) => m.role === 'user' && m.id === ctx.id);
  chat.messages = chat.messages.filter((m) => m !== ctx.msg && m !== said);
  persist(chat.id);
  emit('chat', currentChat());
  emit('chats');
  if (said && !ctx.drafted) emit('draft', { chatId: chat.id, text: said.text, files: said.attachments || [] });
}

/** What a result says beyond what was written: the report of a mission stands only there. */
function addRest(msg, result) {
  const written = msg.blocks.findLast((b) => b.type === 'text');
  const said = written ? written.text.trim() : '';
  if (written && !result.startsWith(said)) return;
  const rest = result.slice(said.length).trim();
  if (rest) msg.blocks.push({ type: 'text', text: rest });
}

/** What this reply took: the totals of a session count every reply before it too. */
function spent(event) {
  const models = Object.values(event.modelUsage || {});
  if (!models.length) return { usage: event.usage, costUsd: event.total_cost_usd };
  const sum = (name) => models.reduce((all, m) => all + (Number(m[name]) || 0), 0);
  return {
    usage: { input_tokens: sum('inputTokens'), output_tokens: sum('outputTokens'), cache_read_input_tokens: sum('cacheReadInputTokens'), cache_creation_input_tokens: sum('cacheCreationInputTokens') },
    costUsd: sum('costUSD'),
  };
}

function takeResult(msg, event) {
  // One that was stopped has not failed, whatever stopped it.
  msg.error = !!event.is_error && !['interrupted', 'not_sent'].includes(event.subtype);
  if (msg.error) msg.failure = explainFailure(event.result || (event.subtype === 'error_max_turns' ? 'max turns' : ''));
  else addRest(msg, String(event.result || ''));
  msg.meta = {
    durationMs: event.duration_ms,
    turns: event.num_turns,
    ...spent(event),
    subtype: event.subtype,
  };
  if (event.account && typeof event.account === 'object') msg.account = event.account;
  if (Array.isArray(event.rests_on) && event.rests_on.length) msg.restsOn = event.rests_on;
  msg.denials = (Array.isArray(event.permission_denials) ? event.permission_denials : []).map((d) => ({
    tool: d.tool_name,
    input: d.tool_input,
    reason: d.reason || '',
    summary: describeTool(d.tool_name, d.tool_input),
    toolUseId: d.tool_use_id,
  }));
  for (const d of msg.denials) {
    const tool = msg.blocks.find((b) => b.type === 'tool' && b.id === d.toolUseId);
    if (tool) tool.status = 'denied';
    if (tool && tool.decision) d.decided = true; // the person's own no
  }
}

function handleSystem(ctx, chat, msg, event) {
  if (event.subtype === 'init') {
    if (event.session_id) keepSession(chat, event.session_id);
    if (event.model) {
      chat.model = event.model;
      msg.model = event.model;
    }
  } else if (event.subtype === 'api_retry') {
    if (event.discarded_partial) takeLive(msg);
    const why = explainFailure(`${event.error_status ? `HTTP ${event.error_status}: ` : ''}${event.error || ''}`);
    msg.status = `${why.title === 'The reply ended early' ? 'The model server is not answering' : why.title}. Trying again (${event.attempt || 1}${event.max_retries ? ` of ${event.max_retries}` : ''})`;
  } else if (event.subtype === 'status') {
    if (event.status === 'compacting') msg.status = 'Making room: summarizing the chat so far';
    else if (event.status === 'notice' && (event.checking || /^Checking the (result|goal)\b/.test(event.message))) msg.checking = { what: checkWords(event.message), at: Date.now() };
    else if (event.status === 'notice') addNote(chat, event.message);
    else if (event.message) msg.status = String(event.message);
  } else if (event.subtype === 'compact_boundary') {
    msg.status = '';
    // What stands above it stays on the page; the model goes on with a summary of it.
    msg.blocks.push({ type: 'summary', text: '', at: Date.now() });
  } else if (event.subtype === 'subagent_state') {
    const raw = typeof event.state === 'string' ? event.state : event.state && typeof event.state === 'object' ? Object.keys(event.state)[0] : '';
    if (event.agent_id && raw) ctx.subagents[event.agent_id] = String(raw).toLowerCase();
    const waits = /^(queued|waiting)$/i.test(raw) ? raw.toLowerCase() : '';
    const at = chat.live.agents.findIndex((a) => a.id === event.agent_id && a.running);
    if (at >= 0 && chat.live.agents[at].waits !== waits) {
      chat.live.agents = chat.live.agents.with(at, { ...chat.live.agents[at], waits });
      emit('live', chat.id);
    }
    msg.agents = { ...ctx.subagents }; // agent id -> queued | running | waiting
  }
}

/** The process of a chat is gone. The next message starts it again, and nobody has to know unless something was lost. */
function closed(gone) {
  const { chat: chatId, run, why, code, signal, error } = gone;
  const chat = state.chats[chatId];
  if (!chat) return;
  const life = lifeOf(chatId);
  life.closed = gone;
  const crashed = why === 'crash';
  const said = life.errors.join('\n') || error || '';
  // What was sent since is with the next process already, or on its way there.
  const lost = (id) => !run || life.runs.get(id) === run;
  const turn = turns.get(chatId);
  if (turn && (lost(turn.id) || turn.run === run)) {
    if (crashed && !turn.stopping) {
      turn.msg.failure = said ? explainFailure(said) : { title: 'Meccha stopped unexpectedly', detail: 'What was said so far is kept. Your next message goes on from here.', raw: signal || `code ${code}` };
      finish(chatId, { failed: true });
    } else finish(chatId, { stopped: true });
  }
  if (/session .*was not found/i.test(said)) chat.sessionId = chat.ownSession = chat.copyOf = null;
  letGo(chat, { lost, text: crashed ? said || 'Meccha stopped unexpectedly.' : '' });
  emit('live', chatId);
}

/** Nothing of a chat runs any more: questions, commands and waiting messages say so. */
function letGo(chat, { lost = () => true, text = '' } = {}) {
  const life = lives.get(chat.id);
  if (life) {
    clearTimeout(life.missing);
    life.errors = [];
    life.gone.clear();
  }
  for (const entry of openCommands(chat)) if (lost(entry.id)) endCommand(chat, entry, { ok: false, markdown: text });
  keepEnds(chat, true);
  chat.live = { ...chat.live, status: 'closed', needs: 0, tasks: [], listening: [], watching: [], recording: [], camera: null, agents: chat.live.agents.map((a) => ({ ...a, running: false, doing: '' })) };
  if (chat.asks.length) {
    chat.asks = [];
    emit('ask', chat.id);
    emit('chats');
  }
  const waiting = (chat.queue || []).filter((q) => q.sent && lost(q.id));
  if (!waiting.length) return;
  for (const item of waiting) Object.assign(item, { sent: false, known: false });
  persist(chat.id);
  emit('queue', chat.id);
}

/**
 * What the person chose reaches the session that runs. A mode that asks would
 * end its full autonomy, so it waits until that is off (`setPermissionMode`).
 */
function pushSettings() {
  const chat = currentChat();
  if (!chat || !['starting', 'ready'].includes(chat.live.status)) return;
  const { sent, reset } = lifeOf(chat.id);
  const now = settingsOf(chat);
  const changes = {};
  for (const name of ['mode', 'model', 'effort']) if (now[name] !== sent[name]) changes[name] = now[name];
  if (changes.mode && asks(changes.mode) && autonomyFull(chat)) delete changes.mode;
  if (!Object.keys(changes).length) return;
  Object.assign(sent, changes);
  for (const name of Object.keys(changes)) if (changes[name] === null) reset.add(name);
  call('liveSet', { chat: chat.id, ...changes });
  if (changes.mode) checkMode(chat);
}

/** The mode is what the session says it is: a sandbox may be missing here. */
function checkMode(chat) {
  const life = lifeOf(chat.id);
  clearTimeout(life.check);
  life.check = setTimeout(() => {
    const { mode, status } = chat.live;
    if (status !== 'ready' || !mode || mode === life.sent.mode) return;
    life.sent.mode = mode;
    takeSettings(chat, { mode });
  }, 1500);
}

/**
 * Full autonomy reaches the sessions that run: `null` is what the configuration
 * says. `again`: that has changed, to `now`. What a session then says of itself
 * is what holds: it may refuse. The mode stays as it is, there and here.
 */
export function pushAutonomy({ again = false, now = 'ask' } = {}) {
  for (const [chatId, life] of lives) {
    const chat = state.chats[chatId];
    if (!chat || !['starting', 'ready'].includes(chat.live.status)) continue;
    const own = chatAutonomy(chat);
    if (own === (life.sent.autonomy || null) && !(again && !own)) continue;
    life.sent.autonomy = own;
    const before = chat.live.autonomy;
    const wish = own || now;
    chat.live.autonomy = wish; // until it answers
    life.told = null;
    call('liveSet', { chat: chatId, autonomy: own });
    emit('live', chatId);
    clearTimeout(life.waits);
    life.waits = setTimeout(() => {
      life.waits = null;
      if (chat.live.status !== 'ready') return;
      chat.live.autonomy = life.told || (before === wish ? wish : 'ask');
      const refused = wish === 'full' && chat.live.autonomy === 'ask';
      if (refused && own) setChatAutonomy(chat, life.sent.autonomy = null);
      emit('live', chatId);
      if (refused && chat === currentChat()) emit('autonomy-refused');
    }, 1500);
  }
}

// What the CLI writes for a terminal and the window shows in its own way.
const SHOWN_ELSEWHERE = /\bactions? (was|were) not allowed\b|^Denied: \d+ action/i;

function note({ chat: chatId, line: raw }) {
  const chat = state.chats[chatId];
  // eslint-disable-next-line no-control-regex
  const line = String(raw || '').replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '').trim();
  if (!chat || !line || SHOWN_ELSEWHERE.test(line)) return;
  if (/restricted folder/i.test(line)) {
    setUntrusted(chat, true);
    return;
  }
  if (line.startsWith('✗')) {
    lifeOf(chatId).errors.push(line.slice(1).trim()); // becomes the failure if the process ends
    return;
  }
  if (turns.has(chatId)) addNote(chat, line);
}

/** Something worth a line, under the reply that runs or the last one. */
function addNote(chat, text) {
  const line = String(text || '').trim();
  if (/^Steer [▸·] /.test(line)) return; // it stands in the reply, where it was taken in
  if (line === 'Sent polished') return; // the words stand under the message
  if (writerIn(chat, line)) return; // so do those of another agent, among the steps
  const [, clearer] = /^Polished [▸·] ([\s\S]+)$/.exec(line) || [];
  if (clearer) return reworded(chat, clearer);
  const msg = chat.messages.findLast((m) => m.role === 'assistant');
  if (!msg || !line || msg.notes.includes(line)) return;
  msg.notes.push(line);
  if (msg.notes.length > 6) msg.notes.splice(0, msg.notes.length - 6);
  emit('message', { chatId: chat.id, msg });
}

/** What was sent beside the person's own words stands under them. */
function reworded(chat, text) {
  const ctx = turns.get(chat.id);
  const said = ctx && ((ctx.msg.blocks || []).findLast((b) => b.type === 'user') || chat.messages.find((m) => m.role === 'user' && m.id === ctx.id));
  if (!said) return;
  said.clearer = text;
  persist(chat.id);
  emit('message', { chatId: chat.id, msg: said.role ? said : ctx.msg });
}

export function installEngine() {
  window.meccha.onLiveEvent(handleAll);
  window.meccha.onLiveStderr(note);
  window.meccha.onLiveClosed(closed);
  on('mode', pushSettings);
  on('model', pushSettings);
  // Nobody waits for the session of a deleted chat.
  on('chats', () => {
    for (const [chatId, { chat }] of lives) {
      if (state.chats[chatId]) continue;
      lives.delete(chatId);
      call('liveClose', { chat: chatId });
      finish(chatId, { stopped: true });
      if (chat) letGo(chat); // whole again if it is brought back
    }
  });
}
