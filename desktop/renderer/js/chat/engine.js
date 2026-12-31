// Running replies: sends a message to the CLI, turns its stream of events
// into message blocks, and lets several chats work at the same time. Nothing
// here touches the DOM; the transcript listens to 'message'.
import { state, persist, persistSoon, createChat, currentChat, newId } from '../state.js';
import { emit, on } from '../bus.js';
import { describeTool } from './describe.js';
import { explainFailure } from './failures.js';
import { rulesFor } from './rules.js';

export { ruleFor, rulesFor } from './rules.js';

const running = new Map(); // request id -> { chatId, msg, subagents, stopping, errors, ended }

const requestOf = (chatId) => {
  for (const [id, ctx] of running) if (ctx.chatId === chatId) return { id, ctx };
  return null;
};

export const isRunning = (chatId) => !!chatId && !!requestOf(chatId);
export const runningChats = () => [...running.values()].map((c) => c.chatId);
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

/**
 * Send a message in a chat (default: the one on screen; none: a new one).
 * While that chat is still answering, the message waits its turn.
 * options: chatId, attachments [{ path, name, kind: 'image' | 'file' | 'folder' }],
 *          allowedTools (rules for this message only).
 * Answers { ok, chatId, queued? } or { error }.
 */
export async function send(text, options = {}) {
  const prompt = String(text == null ? '' : text).trim();
  const attachments = options.attachments || [];
  if (!prompt && !attachments.length) return { error: 'empty' };
  let chat = options.chatId ? state.chats[options.chatId] : currentChat();
  if (!chat) chat = createChat();
  if (isRunning(chat.id)) {
    // Written after Stop was pressed: meant to go out as soon as it has stopped.
    const next = requestOf(chat.id).ctx.stopping;
    chat.queue = [...(chat.queue || []), { id: newId('q'), text: prompt, attachments, ...(options.allowedTools ? { allowedTools: options.allowedTools } : {}), ...(next ? { next } : {}) }];
    persist(chat.id);
    emit('queue', chat.id);
    return { ok: true, chatId: chat.id, queued: true };
  }
  if (chat.title === 'New chat') chat.title = titleOf(prompt || attachments[0].name);
  const now = Date.now();
  chat.messages.push({ role: 'user', text: prompt, attachments, at: now });
  const msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], meta: null, status: '', startedAt: now };
  chat.messages.push(msg);
  chat.updatedAt = now;
  const id = newId('req');
  running.set(id, { chatId: chat.id, msg, subagents: {}, stopping: false, errors: [] });
  persist(chat.id);
  emit('chats');
  emit('busy', chat.id);
  emit('message', { chatId: chat.id, msg, added: true });

  let result;
  try {
    result = await window.meccha.chatSend({
      id,
      cwd: chat.workspace,
      sessionId: chat.sessionId,
      prompt: withAttachments(prompt, attachments),
      permissionMode: state.permissionMode,
      model: state.model,
      effort: state.effort,
      allowedTools: options.allowedTools || [],
    });
  } catch (err) {
    result = { error: String((err && err.message) || err) };
  }
  if (result && result.error) {
    msg.failure = result.failure || { title: 'Meccha could not start', detail: result.error };
    finish(id, { failed: true });
    return { error: result.error };
  }
  return { ok: true, chatId: chat.id };
}

/** The CLI reads files by path: attachments become @paths under the words. */
export function withAttachments(prompt, attachments) {
  if (!attachments.length) return prompt;
  return `${prompt}${prompt ? '\n\n' : ''}${attachments.map((a) => `@${/\s/.test(a.path) ? `"${a.path}"` : a.path}`).join('\n')}`;
}

/**
 * Let refused actions through, exactly those and only for this message, and go
 * on. `denials`: from msg.denials (default: all of the last reply's).
 * Answers { error } when one of them cannot be allowed on its own: ruleFor()
 * says so beforehand by giving null.
 */
export async function allowAndContinue(chatId, denials) {
  const chat = state.chats[chatId];
  const last = chat && [...chat.messages].reverse().find((m) => m.role === 'assistant');
  const wanted = denials || (last && last.denials) || [];
  const rules = rulesFor(wanted);
  if (!rules) return { error: 'This cannot be allowed for one reply only. Change the permissions, or ask for it in Terminal, where Meccha asks you before it acts.' };
  const what = wanted.map((d) => (d.tool === 'Bash' ? `\`${d.input.command.trim()}\`` : `${d.tool}${d.summary ? `: ${d.summary}` : ''}`));
  const list = [...new Set(what)];
  const text = list.length === 1 && !list[0].includes('\n') ? `I allow this: ${list[0]}\nDo exactly that, then go on.` : `I allow these:\n${list.map((w) => `- ${w}`).join('\n')}\nDo exactly that, then go on.`;
  return send(text, { chatId, allowedTools: rules });
}

export function stop(chatId = (currentChat() || {}).id) {
  const hit = requestOf(chatId);
  if (!hit || hit.ctx.stopping) return;
  hit.ctx.stopping = true;
  hit.ctx.msg.status = 'Stopping';
  emit('message', { chatId, msg: hit.ctx.msg });
  window.meccha.chatAbort(hit.id).catch(() => {});
}

/** Send a waiting message now: at once when nothing runs, else as the next one. */
export function sendQueued(chatId, queueId) {
  const chat = state.chats[chatId];
  const item = unqueue(chatId, queueId);
  if (!item) return { error: 'empty' };
  if (!isRunning(chatId)) return send(item.text, { chatId, attachments: item.attachments, allowedTools: item.allowedTools });
  chat.queue = [{ ...item, next: true }, ...chat.queue];
  persist(chatId);
  emit('queue', chatId);
  return { ok: true, chatId, queued: true };
}

export function unqueue(chatId, queueId) {
  const chat = state.chats[chatId];
  if (!chat) return null;
  const item = (chat.queue || []).find((q) => q.id === queueId) || null;
  chat.queue = (chat.queue || []).filter((q) => q.id !== queueId);
  persist(chatId);
  emit('queue', chatId);
  return item;
}

// ── Events from the CLI ──────────────────────────────────────────────────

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

/** Take away what was written live; the whole message follows, or the server starts over. */
function takeLive(msg) {
  const live = [];
  while (msg.blocks.length && msg.blocks[msg.blocks.length - 1].live) live.unshift(msg.blocks.pop());
  endThought(live[live.length - 1]);
  return live;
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

/** Everything that arrived within one frame: one change for whoever draws it. */
function handleAll(id, events) {
  const ctx = running.get(id);
  const chat = ctx && state.chats[ctx.chatId];
  if (!chat) return;
  for (const event of events) if (event && typeof event === 'object') handle(ctx, chat, event);
  if (ctx.stopping) ctx.msg.status = 'Stopping';
  chat.updatedAt = Date.now();
  persistSoon(chat.id);
  emit('message', { chatId: chat.id, msg: ctx.msg });
}

function handle(ctx, chat, event) {
  const { msg } = ctx;
  if (event.type === 'system') handleSystem(ctx, chat, msg, event);
  else if (event.type === 'stream_event') {
    const delta = event.event && event.event.delta;
    if (delta && delta.type === 'text_delta' && delta.text) appendLive(msg, 'text', delta.text);
    else if (delta && delta.type === 'thinking_delta' && delta.thinking) appendLive(msg, 'thinking', delta.thinking);
    if (msg.status) msg.status = '';
  } else if (event.type === 'assistant') {
    const thoughts = takeLive(msg).filter((b) => b.type === 'thinking');
    for (const block of (event.message && event.message.content) || []) {
      if (!block) continue;
      if (block.type === 'text' && block.text) msg.blocks.push({ type: 'text', text: block.text });
      else if (block.type === 'thinking' && block.thinking) {
        const { startedAt, endedAt } = thoughts.shift() || {};
        msg.blocks.push({ type: 'thinking', text: block.thinking, ...(startedAt ? { startedAt, endedAt } : {}) });
      }
      else if (block.type === 'tool_use') msg.blocks.push(toolBlock(block, 'running'));
    }
  } else if (event.type === 'user') {
    for (const block of (event.message && event.message.content) || []) {
      if (block && block.type === 'text' && typeof block.text === 'string') dropAgents(ctx, endedAgents(block.text));
      if (!block || block.type !== 'tool_result') continue;
      const tool = msg.blocks.find((b) => b.type === 'tool' && b.id === block.tool_use_id);
      if (!tool) continue;
      tool.status = block.is_error ? 'error' : 'ok';
      tool.result = resultText(block.content);
      tool.endedAt = Date.now();
      if (/^(Agent|Task|AgentWait)$/.test(tool.name)) dropAgents(ctx, endedAgents(tool.result));
      else if (tool.name === 'TaskStop' && tool.status === 'ok' && tool.input) dropAgents(ctx, [tool.input.task_id]);
    }
  } else if (event.type === 'result') {
    msg.status = '';
    ctx.ended = true;
    msg.error = !!event.is_error;
    if (msg.error) msg.failure = explainFailure(event.result || (event.subtype === 'error_max_turns' ? 'max turns' : ''));
    else if (event.result && !msg.blocks.some((b) => b.type === 'text')) msg.blocks.push({ type: 'text', text: String(event.result) });
    msg.meta = {
      durationMs: event.duration_ms,
      turns: event.num_turns,
      usage: event.usage,
      subtype: event.subtype,
      costUsd: event.total_cost_usd,
    };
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
    }
  }
}

function handleSystem(ctx, chat, msg, event) {
  if (event.subtype === 'init') {
    if (event.session_id) chat.sessionId = event.session_id;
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
    else if (event.message) msg.status = String(event.message);
  } else if (event.subtype === 'compact_boundary') {
    msg.status = '';
  } else if (event.subtype === 'subagent_state') {
    const raw = typeof event.state === 'string' ? event.state : event.state && typeof event.state === 'object' ? Object.keys(event.state)[0] : '';
    if (event.agent_id && raw) ctx.subagents[event.agent_id] = String(raw).toLowerCase();
    msg.agents = { ...ctx.subagents }; // agent id -> queued | running | waiting
  }
}

function finish(id, { code = 0, signal = null, failed = false, stopped = false } = {}) {
  const ctx = running.get(id);
  if (!ctx) return;
  if (stopped) ctx.stopping = true; // the app ended it, for an update say
  running.delete(id);
  const chat = state.chats[ctx.chatId];
  const msg = ctx.msg;
  msg.done = true;
  msg.status = '';
  msg.endedAt = Date.now();
  msg.stopped = ctx.stopping;
  delete msg.agents; // helpers end with the reply
  for (const block of msg.blocks) {
    endThought(block);
    block.live = false;
    if (block.type === 'tool' && block.status === 'running') block.status = 'stopped';
  }
  if (!ctx.stopping && (failed || (code !== 0 && !ctx.ended))) {
    msg.error = true;
    if (!msg.failure) msg.failure = explainFailure(ctx.errors.join('\n') || `Meccha stopped unexpectedly (${signal || `code ${code}`}).`);
    // The CLI no longer knows this conversation: the next message starts one.
    if (chat && /^session .*was not found/i.test(msg.failure.raw || '')) chat.sessionId = null;
  }
  if (!chat) {
    // Deleted while it was writing.
    emit('busy', ctx.chatId);
    return;
  }
  chat.updatedAt = Date.now();
  if (currentChat() !== chat || state.view !== 'chat') chat.unread = true;
  persist(chat.id);
  emit('message', { chatId: ctx.chatId, msg });
  emit('busy', ctx.chatId);
  emit('chats');
  emit('finished', { chatId: ctx.chatId, msg });
  // The next message that was waiting goes out; after a stop or an error only
  // one the person asked for since.
  const waiting = chat.queue || [];
  const next = waiting.find((q) => q.next) || (ctx.stopping || msg.error ? null : waiting[0]);
  if (!next || isRunning(chat.id)) return;
  chat.queue = waiting.filter((q) => q !== next);
  emit('queue', chat.id);
  send(next.text, { chatId: chat.id, attachments: next.attachments, allowedTools: next.allowedTools });
}

// What the CLI writes for a terminal and the window shows in its own way.
const SHOWN_ELSEWHERE = /\bactions? (was|were) not allowed\b|^Denied: \d+ action/i;

function note(id, raw) {
  const ctx = running.get(id);
  const chat = ctx && state.chats[ctx.chatId];
  // eslint-disable-next-line no-control-regex
  const line = String(raw || '').replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '').trim();
  if (!chat || !line || SHOWN_ELSEWHERE.test(line)) return;
  if (/restricted folder/i.test(line)) {
    if (!chat.untrusted) {
      chat.untrusted = true;
      persist(chat.id);
      emit('trust', chat.id);
    }
    return;
  }
  if (line.startsWith('✗')) {
    ctx.errors.push(line.slice(1).trim()); // becomes the failure when the reply ends
    return;
  }
  const { notes } = ctx.msg;
  if (notes.includes(line)) return;
  notes.push(line);
  if (notes.length > 6) notes.splice(0, notes.length - 6);
  emit('message', { chatId: chat.id, msg: ctx.msg });
}

export function installEngine() {
  window.meccha.onChatEvent(({ id, events }) => handleAll(id, events || []));
  window.meccha.onChatStderr(({ id, line }) => note(id, line));
  window.meccha.onChatDone(({ id, code, signal, stopped }) => finish(id, { code, signal, stopped }));
  // Nobody waits for the reply of a deleted chat.
  on('chats', () => {
    for (const { chatId } of running.values()) if (!state.chats[chatId]) stop(chatId);
  });
}
