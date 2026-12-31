// Running replies: sends a message to the CLI, turns its stream of events
// into message blocks, and lets several chats work at the same time. Nothing
// here touches the DOM; the transcript listens to 'message'.
import { state, persist, persistSoon, createChat, currentChat, newId } from '../state.js';
import { emit } from '../bus.js';
import { describeTool } from './describe.js';

const running = new Map(); // request id -> { chatId, msg, subagents, stopping }

const requestOf = (chatId) => {
  for (const [id, ctx] of running) if (ctx.chatId === chatId) return { id, ctx };
  return null;
};

export const isRunning = (chatId) => !!chatId && !!requestOf(chatId);
export const runningChats = () => [...running.values()].map((c) => c.chatId);
export const queued = (chatId) => ((state.chats[chatId] || {}).queue || []);

/**
 * Send a message in a chat (default: the one on screen; none: a new one).
 * While that chat is still answering, the message waits its turn.
 * options: chatId, attachments [{ path, name, kind: 'image' | 'file' | 'folder' }],
 *          allowedTools (rules for this message only).
 */
export async function send(text, options = {}) {
  const prompt = String(text == null ? '' : text).trim();
  const attachments = options.attachments || [];
  if (!prompt && !attachments.length) return { error: 'empty' };
  let chat = options.chatId ? state.chats[options.chatId] : currentChat();
  if (!chat) chat = createChat();
  if (isRunning(chat.id)) {
    chat.queue = [...(chat.queue || []), { id: newId('q'), text: prompt, attachments }];
    persist();
    emit('queue', chat.id);
    return { ok: true, queued: true };
  }
  if (chat.title === 'New chat') chat.title = (prompt || attachments[0].name).split('\n')[0].slice(0, 60);
  const now = Date.now();
  chat.messages.push({ role: 'user', text: prompt, attachments, at: now });
  const msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], meta: null, status: '', startedAt: now };
  chat.messages.push(msg);
  chat.updatedAt = now;
  const id = newId('req');
  running.set(id, { chatId: chat.id, msg, subagents: {}, stopping: false });
  persist();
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
    msg.failure = { title: 'Meccha could not start', detail: result.error };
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

export function stop(chatId = (currentChat() || {}).id) {
  const hit = requestOf(chatId);
  if (!hit) return;
  hit.ctx.stopping = true;
  window.meccha.chatAbort(hit.id);
}

export function unqueue(chatId, queueId) {
  const chat = state.chats[chatId];
  if (!chat) return null;
  const item = (chat.queue || []).find((q) => q.id === queueId) || null;
  chat.queue = (chat.queue || []).filter((q) => q.id !== queueId);
  persist();
  emit('queue', chatId);
  return item;
}

// ── Events from the CLI ──────────────────────────────────────────────────

function appendLive(msg, type, text) {
  const last = msg.blocks[msg.blocks.length - 1];
  if (last && last.type === type && last.live) last.text += text;
  else msg.blocks.push({ type, text, live: true });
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

function handle(id, event) {
  const ctx = running.get(id);
  const chat = ctx && state.chats[ctx.chatId];
  if (!chat) return;
  const msg = ctx.msg;
  if (event.type === 'system') handleSystem(ctx, chat, msg, event);
  else if (event.type === 'stream_event') {
    const delta = event.event && event.event.delta;
    if (delta && delta.type === 'text_delta' && delta.text) appendLive(msg, 'text', delta.text);
    else if (delta && delta.type === 'thinking_delta' && delta.thinking) appendLive(msg, 'thinking', delta.thinking);
    if (msg.status) msg.status = '';
  } else if (event.type === 'assistant') {
    while (msg.blocks.length && msg.blocks[msg.blocks.length - 1].live) msg.blocks.pop();
    for (const block of (event.message && event.message.content) || []) {
      if (!block) continue;
      if (block.type === 'text' && block.text) msg.blocks.push({ type: 'text', text: block.text });
      else if (block.type === 'thinking' && block.thinking) msg.blocks.push({ type: 'thinking', text: block.thinking });
      else if (block.type === 'tool_use') msg.blocks.push(toolBlock(block, 'running'));
    }
  } else if (event.type === 'user') {
    for (const block of (event.message && event.message.content) || []) {
      if (!block || block.type !== 'tool_result') continue;
      const tool = msg.blocks.find((b) => b.type === 'tool' && b.id === block.tool_use_id);
      if (!tool) continue;
      tool.status = block.is_error ? 'error' : 'ok';
      tool.result = resultText(block.content);
      tool.endedAt = Date.now();
    }
  } else if (event.type === 'result') {
    msg.status = '';
    msg.error = !!event.is_error;
    if (event.result && !msg.blocks.some((b) => b.type === 'text')) msg.blocks.push({ type: 'text', text: String(event.result) });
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
  chat.updatedAt = Date.now();
  persistSoon();
  emit('message', { chatId: chat.id, msg });
}

function handleSystem(ctx, chat, msg, event) {
  if (event.subtype === 'init') {
    if (event.session_id) chat.sessionId = event.session_id;
    if (event.model) {
      chat.model = event.model;
      msg.model = event.model;
    }
  } else if (event.subtype === 'api_retry') {
    msg.status = `The model server is not answering. Trying again (${event.attempt || 1}${event.max_retries ? ` of ${event.max_retries}` : ''})`;
  } else if (event.subtype === 'status') {
    if (event.status === 'compacting') msg.status = 'Making room: summarizing the conversation so far';
    else if (event.message) msg.status = String(event.message);
  } else if (event.subtype === 'compact_boundary') {
    msg.status = '';
  } else if (event.subtype === 'subagent_state') {
    const raw = typeof event.state === 'string' ? event.state : event.state && typeof event.state === 'object' ? Object.keys(event.state)[0] : '';
    if (event.agent_id && raw) ctx.subagents[event.agent_id] = String(raw).toLowerCase();
    msg.agents = { ...ctx.subagents }; // agent id -> queued | running | waiting
  }
}

function finish(id, { code = 0, signal = null, failed = false } = {}) {
  const ctx = running.get(id);
  if (!ctx) return;
  running.delete(id);
  const chat = state.chats[ctx.chatId];
  const msg = ctx.msg;
  msg.done = true;
  msg.status = '';
  msg.endedAt = Date.now();
  msg.stopped = ctx.stopping;
  for (const block of msg.blocks) {
    block.live = false;
    if (block.type === 'tool' && block.status === 'running') block.status = 'stopped';
  }
  if (!ctx.stopping && (failed || code !== 0)) {
    msg.error = true;
    if (!msg.failure && !msg.blocks.some((b) => b.type === 'text')) {
      msg.failure = { title: 'The reply ended early', detail: `meccha exited with code ${code}${signal ? ` (${signal})` : ''}.` };
    }
  }
  if (chat) {
    chat.updatedAt = Date.now();
    if (currentChat() !== chat || state.view !== 'chat') chat.unread = true;
  }
  persist();
  emit('message', { chatId: ctx.chatId, msg });
  emit('busy', ctx.chatId);
  emit('chats');
  emit('finished', { chatId: ctx.chatId, msg });
  // The next message that was waiting goes out, unless the person stopped.
  if (chat && (chat.queue || []).length && !ctx.stopping && !msg.error) {
    const [next, ...rest] = chat.queue;
    chat.queue = rest;
    emit('queue', chat.id);
    send(next.text, { chatId: chat.id, attachments: next.attachments });
  }
}

export function installEngine() {
  window.meccha.onChatEvent(({ id, events }) => {
    for (const event of events || []) handle(id, event);
  });
  window.meccha.onChatStderr(({ id, line }) => {
    const ctx = running.get(id);
    const chat = ctx && state.chats[ctx.chatId];
    if (!chat) return;
    if (/restricted folder/i.test(line)) {
      if (!chat.untrusted) {
        chat.untrusted = true;
        persist();
        emit('trust', chat.id);
      }
      return;
    }
    const notes = ctx.msg.notes;
    if (!notes.includes(line)) {
      notes.push(line);
      if (notes.length > 6) notes.splice(0, notes.length - 6);
      emit('message', { chatId: chat.id, msg: ctx.msg });
    }
  });
  window.meccha.onChatDone(({ id, code, signal }) => finish(id, { code, signal }));
}
