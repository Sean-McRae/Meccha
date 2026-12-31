// Conversations the CLI saved for a folder (from the terminal, from scripts,
// from this app). The CLI is the source of truth; the list shows those that
// no chat here continues yet, and opening one loads its history.
import { state, createChat, setView, currentChat, openChat } from './state.js';
import { emit } from './bus.js';
import { resultText, toolBlock } from './chat/engine.js';

const byFolder = new Map(); // folder path -> [{ id, title, updated_at, last_reply }]

/** Sessions of a folder that are not open as a chat here. */
export function sessionsIn(path) {
  const linked = new Set(Object.values(state.chats).filter((c) => c.sessionId).map((c) => c.sessionId));
  return (byFolder.get(path) || []).filter((s) => s && s.id && !linked.has(s.id));
}

export const allSessionsIn = (path) => byFolder.get(path) || [];

export async function refreshSessions(path = state.activeWorkspace) {
  if (!path) return;
  const res = await window.meccha.sessionsList(path).catch(() => null);
  byFolder.set(path, res && res.ok ? res.sessions : byFolder.get(path) || []);
  emit('sessions', path);
}

let timer = null;
export function refreshSessionsSoon(path) {
  clearTimeout(timer);
  timer = setTimeout(() => refreshSessions(path), 1200);
}

/** Load a saved session into a chat and show it. Returns an error text or null. */
export async function openSession(id, path = state.activeWorkspace) {
  const existing = Object.values(state.chats).find((c) => c.sessionId === id);
  if (existing) {
    openChat(existing.id);
    return null;
  }
  const res = await window.meccha.sessionsShow(id, path).catch(() => null);
  if (!res || !res.ok || !res.session) return (res && res.error) || 'This session could not be read.';
  const meta = res.session.meta || {};
  const at = Date.parse(meta.updated_at || '') || Date.now();
  if (state.activeWorkspace !== path) {
    state.activeWorkspace = path;
    emit('workspace', path);
  }
  createChat({
    workspace: path,
    title: meta.title || `Session ${String(id).slice(0, 8)}`,
    sessionId: meta.id || id,
    model: meta.model || null,
    messages: messagesFromCli(res.session),
    fromCli: true,
    updatedAt: at,
  });
  setView('chat');
  return currentChat() ? null : 'This session could not be shown.';
}

export function messagesFromCli(detail) {
  const out = [];
  const lastAssistant = () => {
    for (let i = out.length - 1; i >= 0; i -= 1) if (out[i].role === 'assistant') return out[i];
    return null;
  };
  for (const raw of (detail && detail.messages) || []) {
    if (!raw) continue;
    const content = Array.isArray(raw.content) ? raw.content : typeof raw.content === 'string' ? [{ type: 'text', text: raw.content }] : [];
    if (raw.role === 'user') {
      for (const r of content.filter((c) => c && c.type === 'tool_result')) {
        const msg = lastAssistant();
        const tool = msg && msg.blocks.find((b) => b.type === 'tool' && b.id === r.tool_use_id);
        if (!tool) continue;
        tool.status = r.is_error ? 'error' : 'ok';
        tool.result = resultText(r.content);
      }
      const texts = content
        .filter((c) => c && c.type === 'text' && typeof c.text === 'string' && !c.text.trim().startsWith('<environment>'))
        .map((c) => c.text);
      const said = typeof raw.said === 'string' && raw.said.trim() ? raw.said : texts.join('\n\n').trim();
      if (said) out.push({ role: 'user', text: said, attachments: [] });
    } else if (raw.role === 'assistant') {
      const blocks = [];
      for (const c of content) {
        if (!c) continue;
        if (c.type === 'text' && c.text) blocks.push({ type: 'text', text: c.text });
        else if (c.type === 'thinking' && c.thinking) blocks.push({ type: 'thinking', text: c.thinking });
        else if (c.type === 'tool_use') blocks.push({ ...toolBlock(c, 'ok'), startedAt: null });
      }
      if (!blocks.length) continue;
      // The CLI stores one message per model call; one reply here is all of
      // them up to the next thing the person said.
      const last = out[out.length - 1];
      if (last && last.role === 'assistant') last.blocks.push(...blocks);
      else out.push({ role: 'assistant', blocks, done: true, error: false, notes: [], meta: null, model: (detail.meta && detail.meta.model) || null });
    }
  }
  return out;
}
