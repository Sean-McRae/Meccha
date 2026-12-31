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
  if (!res || !res.ok || !res.session) return (res && res.error) || 'This chat could not be read.';
  const meta = res.session.meta || {};
  const at = Date.parse(meta.updated_at || '') || Date.now();
  if (state.activeWorkspace !== path) {
    state.activeWorkspace = path;
    emit('workspace', path);
  }
  createChat({
    workspace: path,
    title: meta.title || `Chat ${String(id).slice(0, 8)}`,
    sessionId: meta.id || id,
    model: meta.model || null,
    messages: messagesFromCli(res.session),
    fromCli: true,
    updatedAt: at,
  });
  setView('chat');
  return currentChat() ? null : 'This chat could not be shown.';
}

/**
 * Add what was said in a chat's session elsewhere (in the drawer). What the
 * window has already stays as it is: it knows more, times and pictures.
 * Answers whether there was anything new.
 */
export async function catchUp(chat) {
  if (!chat.sessionId) {
    // A session the terminal began: the newest of this folder that no chat has.
    await refreshSessions(chat.workspace);
    const [newest] = sessionsIn(chat.workspace).sort((a, b) => Date.parse(b.updated_at || 0) - Date.parse(a.updated_at || 0));
    if (!newest || Date.parse(newest.updated_at || 0) < (chat.updatedAt || 0)) return false;
    chat.sessionId = newest.id;
    if (chat.title === 'New chat' && newest.title) chat.title = newest.title;
  }
  const res = await window.meccha.sessionsShow(chat.sessionId, chat.workspace);
  if (!res || !res.ok || !res.session) return false;
  const all = messagesFromCli(res.session);
  const said = chat.messages.flatMap((m) => (m.role === 'user' ? [m] : (m.blocks || []).filter((b) => b.type === 'user'))).map((m) => m.text);
  let from = 0;
  for (let i = said.length - 1; i >= 0 && !from; i -= 1) {
    const at = all.findLastIndex((m) => m.role === 'user' && (said[i] ? m.text.startsWith(said[i]) : false));
    // Its reply is here too.
    if (at >= 0) from = at + (all[at + 1] && all[at + 1].role === 'assistant' ? 2 : 1);
  }
  const more = all.slice(from);
  if (!more.length) return false;
  chat.messages.push(...more);
  chat.updatedAt = Date.now();
  return true;
}

/** What a helper did, as its session keeps it: one list of steps. */
function messagesOfHelper({ entries, prompt, report }) {
  const blocks = [];
  for (const [i, e] of entries.entries()) {
    if (!e) continue;
    if (e.kind === 'text' || e.kind === 'thinking') blocks.push({ type: e.kind, text: String(e.text || '') });
    else if (e.kind === 'tool') blocks.push({ ...toolBlock({ id: `h${i}`, name: e.name || '', input: e.input || {} }, 'running'), summary: String(e.text || ''), startedAt: null });
    else if (e.kind === 'tool_result') {
      const tool = blocks.find((b) => b.type === 'tool' && b.status === 'running' && b.name === e.name) || blocks.find((b) => b.type === 'tool' && b.status === 'running');
      if (tool) Object.assign(tool, { status: e.is_error ? 'error' : 'ok', result: String(e.text || '') });
    }
  }
  if (report && !blocks.some((b) => b.type === 'text' && b.text.trim() === String(report).trim())) blocks.push({ type: 'text', text: String(report) });
  return [
    ...(prompt ? [{ role: 'user', text: String(prompt), attachments: [] }] : []),
    ...(blocks.length ? [{ role: 'assistant', blocks, done: true, error: false, notes: [], meta: null }] : []),
  ];
}

/** Messages of the window from a session, or a helper's record, of the CLI. */
export function messagesFromCli(detail) {
  if (detail && Array.isArray(detail.entries)) return messagesOfHelper(detail);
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
