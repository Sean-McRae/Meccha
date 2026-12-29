'use strict';

// Renderer for the Meccha desktop client. Two views share one workspace:
// Chat (the same engine through `meccha -p --output-format stream-json`) and
// Terminal (the real `meccha` TUI in a PTY through xterm.js). Chats, folders
// and settings live in the userData folder (localStorage is the fallback).

const STORE_KEY = 'meccha.desktop.v1';

const PERMISSION_MODES = [
  { value: 'default', label: 'Default' },
  { value: 'acceptEdits', label: 'Accept edits' },
  { value: 'sandbox', label: 'Sandbox' },
  { value: 'plan', label: 'Plan only' },
  { value: 'dontAsk', label: "Don't ask" },
  { value: 'bypassPermissions', label: 'Bypass (full access)' },
];
const MODE_LABELS = Object.fromEntries(PERMISSION_MODES.map((m) => [m.value, m.label]));

const $ = (id) => document.getElementById(id);
const IS_MAC = /Mac/i.test((typeof navigator !== 'undefined' && (navigator.platform || navigator.userAgent)) || '');

// With the application menu removed on Windows and Linux, Electron no longer
// gives text fields the usual Ctrl+C/Ctrl+V/Ctrl+X/Ctrl+A shortcuts. Handle
// them here so they work in the chat box, search field and message text.
function isEditableElement(el) {
  if (!el) return false;
  if (el.tagName === 'TEXTAREA') return !el.readOnly && !el.disabled;
  if (el.tagName === 'INPUT') {
    const type = String(el.type || 'text').toLowerCase();
    return !el.readOnly && !el.disabled && ['text', 'search', 'url', 'tel', 'password', 'email', 'number'].includes(type);
  }
  return !!el.isContentEditable;
}

function installClipboardShortcuts() {
  if (IS_MAC) return; // the Edit menu already gives Cmd+C/Cmd+V/Cmd+A
  document.addEventListener(
    'keydown',
    (ev) => {
      if (!(ev.ctrlKey || ev.metaKey) || ev.altKey) return;
      if (ev.target && ev.target.closest && ev.target.closest('#terminal-host')) return;
      const active = document.activeElement;
      const field = isEditableElement(active) ? active : null;
      const key = String(ev.key || '').toLowerCase();
      if (key === 'c' && !ev.shiftKey) {
        let text = '';
        if (field && typeof field.selectionStart === 'number') {
          text = String(field.value || '').slice(field.selectionStart, field.selectionEnd);
        } else {
          const sel = window.getSelection();
          text = sel ? sel.toString() : '';
        }
        if (text) {
          window.meccha.clipboardWrite(text).catch(() => {});
          ev.preventDefault();
        }
        return;
      }
      if (key === 'x' && !ev.shiftKey && field && typeof field.selectionStart === 'number') {
        const text = String(field.value || '').slice(field.selectionStart, field.selectionEnd);
        if (!text) return;
        window.meccha.clipboardWrite(text).catch(() => {});
        ev.preventDefault();
        if (!document.execCommand('delete')) field.setRangeText('', field.selectionStart, field.selectionEnd, 'end');
        return;
      }
      if (key === 'v' && !ev.shiftKey && field) {
        ev.preventDefault();
        window.meccha.clipboardRead()
          .then((text) => {
            if (!text) return;
            field.focus();
            if (!document.execCommand('insertText', false, text)) {
              const start = typeof field.selectionStart === 'number' ? field.selectionStart : String(field.value || '').length;
              const end = typeof field.selectionEnd === 'number' ? field.selectionEnd : start;
              field.setRangeText(text, start, end, 'end');
              field.dispatchEvent(new Event('input', { bubbles: true }));
            }
          })
          .catch(() => {});
        return;
      }
      if (key === 'a' && !ev.shiftKey && field) {
        ev.preventDefault();
        field.select();
      }
    },
    true
  );
}

let appInfo = null;
let state = loadState();
let pendingRequests = new Map(); // request id -> { chatId, msg, subagents }
let renderQueued = false;
let toastTimer = null;
let saveTimer = null;
let cliSessions = [];
let sessionsTimer = null;
let chatSearch = '';

const terms = new Map(); // workspace -> { id, term, fit, el, ws, mode }

const update = {
  status: 'idle', // idle | checking | current | available | downloading | ready | installing | error
  latest: null,
  assetName: '',
  path: '',
  percent: null,
  message: '',
  url: '',
};

const voice = {
  active: false,
  busy: false,
  stopping: false,
  id: null,
  before: '',
  after: '',
  live: '',
  lastError: '',
};
let voiceStatusTimer = null;

window.meccha.onCliUpdated((info) => {
  if (!info || !info.cliVersion) return;
  appInfo = { ...(appInfo || {}), cliVersion: info.cliVersion };
  renderUpdate();
});

function defaultState() {
  return {
    workspaces: [],
    activeWorkspace: null,
    view: 'chat',
    chats: {},
    activeChat: {},
    permissionMode: 'acceptEdits',
  };
}

function loadState() {
  const base = defaultState();
  try {
    const raw = localStorage.getItem(STORE_KEY);
    if (!raw) return base;
    const parsed = JSON.parse(raw);
    return { ...base, ...parsed, chats: parsed.chats || {}, activeChat: parsed.activeChat || {} };
  } catch {
    return base;
  }
}

let persistTimer = null;

function persist() {
  if (persistTimer) {
    clearTimeout(persistTimer);
    persistTimer = null;
  }
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(state));
  } catch {}
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    window.meccha.storeSave(state).catch(() => {});
  }, 350);
}

// While a reply streams, events arrive 50-200 times a second. The full-state
// JSON copy and the disk save wait for a short pause or the end of the turn.
function persistSoon() {
  if (persistTimer) return;
  persistTimer = setTimeout(() => {
    persistTimer = null;
    persist();
  }, 500);
}

function toast(text) {
  const node = $('toast');
  node.textContent = text;
  node.classList.remove('hidden');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => node.classList.add('hidden'), 3400);
}

function escapeHtml(text) {
  return String(text == null ? '' : text)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function baseName(p) {
  const parts = String(p || '').split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(p || '');
}

function activeWorkspace() {
  return state.activeWorkspace;
}

function ensureWorkspace(path) {
  if (!path) return;
  let found = state.workspaces.find((w) => w.path === path);
  if (!found) {
    found = { path, name: baseName(path) };
    state.workspaces.push(found);
  }
  const changed = state.activeWorkspace !== path;
  state.activeWorkspace = path;
  persist();
  if (changed) {
    renderAll();
    refreshSessions();
  }
  if (state.view === 'terminal') activateTerminal();
}

async function removeWorkspace(path) {
  const ok = await window.meccha.confirm({
    message: 'Remove this folder from the sidebar?',
    detail: `${path}\n\nIts chats stay saved and come back if you open the folder again. Files on disk are not touched.`,
    confirmLabel: 'Remove',
  });
  if (!ok) return;
  state.workspaces = state.workspaces.filter((w) => w.path !== path);
  if (state.activeWorkspace === path) {
    state.activeWorkspace = state.workspaces.length ? state.workspaces[state.workspaces.length - 1].path : null;
  }
  if (!state.workspaces.length) {
    const home = (appInfo && (appInfo.home || appInfo.cwd)) || '/';
    state.workspaces.push({ path: home, name: baseName(home) || home });
    state.activeWorkspace = home;
  }
  persist();
  if (state.view === 'terminal') activateTerminal();
  renderAll();
  refreshSessions();
}

// ── Permission mode ────────────────────────────────────────────────────────

function setPermissionMode(mode) {
  if (!MODE_LABELS[mode]) return;
  state.permissionMode = mode;
  persist();
  renderTopbar();
  updateTerminalModeHint();
}

function onPermissionPicked(mode) {
  setPermissionMode(mode);
  const ws = activeWorkspace();
  const entry = ws ? terms.get(ws) : null;
  if (entry && entry.id && entry.mode !== mode && state.view === 'terminal') {
    toast(`Chat uses ${MODE_LABELS[mode]}. Press Restart to use it in Terminal.`);
  } else if (mode === 'bypassPermissions') {
    toast('Bypass selected: Chat tools run without asking.');
  }
}

// ── Chats ──────────────────────────────────────────────────────────────────

function chatsForWorkspace(ws) {
  return Object.values(state.chats)
    .filter((chat) => chat.workspace === ws)
    .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
}

function activeChat(create) {
  const ws = state.activeWorkspace;
  if (!ws) return null;
  const id = state.activeChat[ws];
  let chat = id ? state.chats[id] : null;
  if (!chat && create) {
    const newId = `chat-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    chat = {
      id: newId,
      workspace: ws,
      title: 'New chat',
      sessionId: null,
      model: null,
      messages: [],
      untrusted: false,
      createdAt: Date.now(),
      updatedAt: Date.now(),
    };
    state.chats[newId] = chat;
    state.activeChat[ws] = newId;
  }
  return chat || null;
}

function newChat() {
  const ws = state.activeWorkspace;
  if (!ws) return;
  state.activeChat[ws] = null;
  if (state.view !== 'chat') switchView('chat');
  persist();
  renderAll();
  $('input').focus();
}

function openChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  state.activeWorkspace = chat.workspace;
  state.activeChat[chat.workspace] = id;
  persist();
  if (state.view !== 'chat') switchView('chat');
  renderAll();
  if (chat.workspace !== lastSessionsWorkspace) refreshSessions();
}

async function deleteChat(id) {
  const chat = state.chats[id];
  if (!chat) return;
  for (const ctx of pendingRequests.values()) {
    if (ctx.chatId === id) {
      toast('Stop the reply first, then delete the chat.');
      return;
    }
  }
  const ok = await window.meccha.confirm({
    message: 'Delete this chat?',
    detail: `"${chat.title}" is removed from this app. The CLI session file on disk stays.`,
    confirmLabel: 'Delete',
  });
  if (!ok) return;
  delete state.chats[id];
  for (const ws of Object.keys(state.activeChat)) {
    if (state.activeChat[ws] === id) delete state.activeChat[ws];
  }
  persist();
  renderSidebar();
  renderChat(true);
}

// ── CLI sessions (the CLI is the source of truth for session files) ────────

let lastSessionsWorkspace = null;

async function refreshSessions() {
  const ws = activeWorkspace();
  if (!ws) {
    cliSessions = [];
    renderSidebar();
    return;
  }
  lastSessionsWorkspace = ws;
  const res = await window.meccha.sessionsList(ws);
  if (activeWorkspace() !== ws) return;
  cliSessions = res && res.ok ? res.sessions : [];
  renderSidebar();
}

function scheduleSessionsRefresh() {
  clearTimeout(sessionsTimer);
  sessionsTimer = setTimeout(refreshSessions, 1200);
}

function shortTime(iso) {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const now = new Date();
  return d.toDateString() === now.toDateString()
    ? d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    : d.toLocaleDateString([], { month: 'short', day: 'numeric' });
}

function messagesFromCli(detail) {
  const out = [];
  const lastAssistant = () => {
    for (let i = out.length - 1; i >= 0; i -= 1) if (out[i].role === 'assistant') return out[i];
    return null;
  };
  for (const raw of (detail && detail.messages) || []) {
    if (!raw) continue;
    const content = Array.isArray(raw.content)
      ? raw.content
      : typeof raw.content === 'string'
        ? [{ type: 'text', text: raw.content }]
        : [];
    if (raw.role === 'user') {
      const results = content.filter((c) => c && c.type === 'tool_result');
      if (results.length) {
        const msg = lastAssistant();
        for (const r of results) {
          const tool = msg && (msg.blocks || []).find((b) => b.type === 'tool' && b.id === r.tool_use_id);
          if (tool) {
            tool.status = r.is_error ? 'error' : 'ok';
            const c = r.content;
            tool.result =
              typeof c === 'string' ? c : Array.isArray(c) ? c.map((x) => (x && x.text) || '').join('\n') : JSON.stringify(c == null ? '' : c);
          }
        }
      }
      const texts = content
        .filter((c) => c && c.type === 'text' && typeof c.text === 'string' && !c.text.trim().startsWith('<environment>'))
        .map((c) => c.text);
      const said = typeof raw.said === 'string' && raw.said.trim() ? raw.said : texts.join('\n\n').trim();
      if (said) out.push({ role: 'user', text: said });
    } else if (raw.role === 'assistant') {
      const blocks = [];
      for (const c of content) {
        if (!c) continue;
        if (c.type === 'text' && c.text) blocks.push({ type: 'text', text: c.text });
        else if (c.type === 'thinking' && c.thinking) blocks.push({ type: 'thinking', text: c.thinking });
        else if (c.type === 'tool_use') {
          blocks.push({
            type: 'tool',
            id: c.id,
            name: c.name,
            summary: describeTool(c.name, c.input),
            input: c.input,
            status: 'ok',
            result: '',
            expanded: false,
          });
        }
      }
      if (blocks.length) {
        out.push({
          role: 'assistant',
          blocks,
          done: true,
          error: false,
          notes: [],
          meta: null,
          model: (detail.meta && detail.meta.model) || null,
        });
      }
    }
  }
  return out;
}

async function openCliSession(id) {
  const ws = activeWorkspace();
  if (!ws || !id) return false;
  const res = await window.meccha.sessionsShow(id, ws);
  if (!res || !res.ok || !res.session) {
    toast((res && res.error) || 'Could not open the session.');
    return false;
  }
  const detail = res.session;
  const meta = detail.meta || {};
  const chat = {
    id: `chat-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
    workspace: ws,
    title: meta.title || `Session ${String(id).slice(0, 8)}`,
    sessionId: meta.id || id,
    model: meta.model || null,
    messages: messagesFromCli(detail),
    untrusted: false,
    fromCli: true,
    createdAt: Date.now(),
    updatedAt: Date.now(),
  };
  state.chats[chat.id] = chat;
  state.activeChat[ws] = chat.id;
  persist();
  if (state.view !== 'chat') switchView('chat');
  renderAll();
  return true;
}

// ── Chat streaming ─────────────────────────────────────────────────────────

function describeTool(name, input) {
  if (!input || typeof input !== 'object') return '';
  const pick = (...keys) => {
    for (const k of keys) {
      if (typeof input[k] === 'string' && input[k].trim()) return input[k];
    }
    return '';
  };
  let text = '';
  if (/^(Bash|Terminal|Shell)$/i.test(name)) text = input.command || input.text || '';
  else if (/^(Read|Edit|Write|MultiEdit|NotebookEdit)$/i.test(name)) text = pick('file_path', 'notebook_path', 'path');
  else if (/^(Grep|Glob)$/i.test(name)) text = [input.pattern, input.path].filter(Boolean).join(' · ');
  else if (name === 'Agent') text = input.description || pick('prompt');
  else if (/^(WebFetch|WebSearch)$/i.test(name)) text = input.url || input.query || '';
  else if (name === 'Skill') text = input.skill || '';
  else if (name === 'AskUserQuestion') text = pick('question');
  else text = pick('description', 'query', 'url', 'path', 'file_path', 'command', 'pattern', 'prompt', 'text', 'title');
  text = String(text || '').replace(/\s+/g, ' ').trim();
  return text.length > 140 ? `${text.slice(0, 140)}…` : text;
}

function appendLive(msg, type, text) {
  const last = msg.blocks[msg.blocks.length - 1];
  if (last && last.type === type && last.live) {
    last.text += text;
  } else {
    msg.blocks.push({ type, text, live: true });
  }
}

async function sendChat(text) {
  const prompt = String(text == null ? '' : text).trim();
  if (!prompt) return { error: 'empty' };
  if (pendingRequests.size) {
    toast('Meccha is still answering. Stop it or wait.');
    return { error: 'busy' };
  }
  const ws = activeWorkspace();
  if (!ws) return { error: 'no workspace' };
  const chat = activeChat(true);
  const retitled = chat.title === 'New chat';
  if (retitled) chat.title = prompt.split('\n')[0].slice(0, 60);
  chat.messages.push({ role: 'user', text: prompt });
  const msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], meta: null, status: '' };
  chat.messages.push(msg);
  chat.updatedAt = Date.now();
  const id = `req-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  pendingRequests.set(id, { chatId: chat.id, msg, subagents: {} });
  persist();
  updateBusy();
  if (retitled) renderSidebar();
  renderChat(true);

  const result = await window.meccha.chatSend({
    id,
    cwd: ws,
    sessionId: chat.sessionId,
    prompt,
    permissionMode: state.permissionMode,
  });
  if (result && result.error) {
    msg.blocks.push({ type: 'text', text: `Could not start meccha: ${result.error}` });
    msg.done = true;
    msg.error = true;
    pendingRequests.delete(id);
    updateBusy();
    persist();
    renderChat(true);
    return { error: result.error };
  }
  return { ok: true };
}

function abortChat() {
  for (const id of pendingRequests.keys()) window.meccha.chatAbort(id);
}

function updateBusy() {
  const busy = pendingRequests.size > 0;
  $('send').classList.toggle('hidden', busy);
  $('stop').classList.toggle('hidden', !busy);
}

window.meccha.onChatEvent(({ id, events, event }) => {
  if (Array.isArray(events)) {
    for (const one of events) handleChatEvent(id, one);
  } else if (event) {
    handleChatEvent(id, event);
  }
});

function handleChatEvent(id, event) {
  const ctx = pendingRequests.get(id);
  if (!ctx) return;
  const chat = state.chats[ctx.chatId];
  if (!chat) return;
  const msg = ctx.msg;
  if (event.type === 'system') {
    if (event.subtype === 'init') {
      if (event.session_id) chat.sessionId = event.session_id;
      if (event.model) {
        chat.model = event.model;
        msg.model = event.model;
      }
    } else if (event.subtype === 'api_retry') {
      msg.status = `Retrying (try ${event.attempt || 1}${event.max_retries ? ` of ${event.max_retries}` : ''})…`;
    } else if (event.subtype === 'status') {
      if (event.status === 'compacting') msg.status = 'Compacting the conversation…';
      else if (event.message) msg.status = String(event.message);
    } else if (event.subtype === 'compact_boundary') {
      msg.status = '';
    } else if (event.subtype === 'subagent_state') {
      const raw =
        typeof event.state === 'string'
          ? event.state.toLowerCase()
          : event.state && typeof event.state === 'object'
            ? String(Object.keys(event.state)[0] || '').toLowerCase()
            : '';
      if (event.agent_id && raw) ctx.subagents[event.agent_id] = raw;
      const states = Object.values(ctx.subagents);
      const running = states.filter((s) => s === 'running').length;
      const queued = states.filter((s) => s === 'queued').length;
      msg.status = `Subagents: ${running} running${queued ? `, ${queued} queued` : ''}`;
    }
  } else if (event.type === 'stream_event') {
    const delta = event.event && event.event.delta;
    if (delta && delta.type === 'text_delta' && delta.text) appendLive(msg, 'text', delta.text);
    else if (delta && delta.type === 'thinking_delta' && delta.thinking) appendLive(msg, 'thinking', delta.thinking);
  } else if (event.type === 'assistant') {
    const content = (event.message && event.message.content) || [];
    while (msg.blocks.length && msg.blocks[msg.blocks.length - 1].live) msg.blocks.pop();
    for (const block of content) {
      if (!block) continue;
      if (block.type === 'text' && block.text) msg.blocks.push({ type: 'text', text: block.text });
      else if (block.type === 'thinking' && block.thinking) msg.blocks.push({ type: 'thinking', text: block.thinking });
      else if (block.type === 'tool_use') {
        msg.blocks.push({
          type: 'tool',
          id: block.id,
          name: block.name,
          summary: describeTool(block.name, block.input),
          input: block.input,
          status: 'running',
          result: '',
          expanded: false,
        });
      }
    }
  } else if (event.type === 'user') {
    const content = (event.message && event.message.content) || [];
    for (const block of content) {
      if (block && block.type === 'tool_result') {
        const tool = msg.blocks.find((b) => b.type === 'tool' && b.id === block.tool_use_id);
        if (tool) {
          tool.status = block.is_error ? 'error' : 'ok';
          const c = block.content;
          tool.result =
            typeof c === 'string' ? c : Array.isArray(c) ? c.map((x) => (x && x.text) || '').join('\n') : JSON.stringify(c == null ? '' : c);
        }
      }
    }
  } else if (event.type === 'result') {
    msg.done = true;
    msg.error = !!event.is_error;
    msg.status = '';
    if (event.result && !msg.blocks.some((b) => b.type === 'text')) {
      msg.blocks.push({ type: 'text', text: String(event.result) });
    }
    if (msg.blocks.length === 0) {
      msg.blocks.push({ type: 'text', text: event.is_error ? 'The turn ended with an error.' : 'No reply.' });
    }
    msg.meta = {
      durationMs: event.duration_ms,
      turns: event.num_turns,
      usage: event.usage,
      subtype: event.subtype,
      costUsd: event.total_cost_usd,
      denials: Array.isArray(event.permission_denials) ? event.permission_denials.length : 0,
    };
    if (msg.meta.denials) {
      msg.notes.push(`Denied: ${msg.meta.denials} action(s). Use the Terminal view or change Permissions.`);
    }
  }
  chat.updatedAt = Date.now();
  if (event.type === 'result') persist();
  else persistSoon();
  scheduleChatRender();
}

window.meccha.onChatStderr(({ id, line }) => {
  const ctx = pendingRequests.get(id);
  const chat = ctx ? state.chats[ctx.chatId] : activeChat(false);
  if (!chat) return;
  if (/restricted folder/i.test(line)) {
    if (!chat.untrusted) {
      chat.untrusted = true;
      persist();
    }
    scheduleChatRender();
    return;
  }
  let msg = ctx && ctx.msg;
  if (!msg) {
    msg = [...chat.messages].reverse().find((m) => m.role === 'assistant');
    if (!msg) return;
  }
  msg.notes = msg.notes || [];
  if (!msg.notes.includes(line)) {
    msg.notes.push(line);
    if (msg.notes.length > 6) msg.notes = msg.notes.slice(-6);
  }
  scheduleChatRender();
});

window.meccha.onChatDone(({ id, code, signal }) => {
  const ctx = pendingRequests.get(id);
  if (!ctx) return;
  pendingRequests.delete(id);
  const chat = state.chats[ctx.chatId];
  const msg = ctx.msg;
  msg.done = true;
  msg.status = '';
  for (const block of msg.blocks) block.live = false;
  if (code !== 0) {
    msg.error = true;
    if (!msg.blocks.some((b) => b.type === 'text')) {
      msg.blocks.push({ type: 'text', text: `meccha exited with code ${code}${signal ? ` (${signal})` : ''}.` });
    }
  }
  if (msg.blocks.length === 0) {
    msg.blocks.push({ type: 'text', text: `meccha exited with code ${code}.` });
  }
  if (chat) chat.updatedAt = Date.now();
  persist();
  updateBusy();
  scheduleChatRender();
  scheduleSessionsRefresh();
});

function scheduleChatRender() {
  if (renderQueued) return;
  renderQueued = true;
  requestAnimationFrame(() => {
    renderQueued = false;
    renderChat(false);
  });
}

// ── Chat rendering ─────────────────────────────────────────────────────────

function buildToolBlock(block) {
  const wrap = document.createElement('div');
  wrap.className = `block tool ${block.status === 'ok' ? 'ok' : block.status === 'error' ? 'error' : 'running'}`;
  const head = document.createElement('div');
  head.className = 'tool-head';
  const dot = document.createElement('span');
  dot.className = 'tool-status';
  const name = document.createElement('span');
  name.className = 'tool-name';
  name.textContent = block.name || 'Tool';
  const summary = document.createElement('span');
  summary.className = 'tool-summary';
  summary.textContent = block.summary || '';
  const chevron = document.createElement('span');
  chevron.className = 'tool-chevron';
  chevron.textContent = block.expanded ? '▾' : '▸';
  head.append(dot, name, summary, chevron);
  wrap.appendChild(head);
  if (block.expanded) {
    const hasInput = block.input && typeof block.input === 'object' && Object.keys(block.input).length > 0;
    if (hasInput) {
      const input = document.createElement('div');
      input.className = 'tool-input';
      let pretty = '';
      try {
        pretty = JSON.stringify(block.input, null, 2);
      } catch {
        pretty = String(block.input);
      }
      if (pretty.length > 4000) pretty = `${pretty.slice(0, 4000)}\n…`;
      const label = document.createElement('span');
      label.className = 'tool-body-label';
      label.textContent = 'Input';
      input.append(label, document.createTextNode(pretty));
      wrap.appendChild(input);
    }
    const body = document.createElement('div');
    body.className = 'tool-result';
    const label = document.createElement('span');
    label.className = 'tool-body-label';
    label.textContent = 'Result';
    body.append(label, document.createTextNode(block.result || '(no output yet)'));
    wrap.appendChild(body);
  }
  head.addEventListener('click', () => {
    block.expanded = !block.expanded;
    scheduleChatRender();
  });
  return wrap;
}

function buildAssistantMessage(msg) {
  const root = document.createElement('div');
  root.className = `msg assistant${msg.error ? ' error' : ''}`;
  const avatar = document.createElement('div');
  avatar.className = 'avatar';
  avatar.textContent = 'M';
  const body = document.createElement('div');
  body.className = 'msg-body';
  const who = document.createElement('div');
  who.className = 'who';
  who.textContent = 'Meccha';
  if (msg.model) {
    const model = document.createElement('span');
    model.className = 'model';
    model.textContent = msg.model;
    who.appendChild(model);
  }
  const hasText = (msg.blocks || []).some((b) => b.type === 'text' && b.text);
  if (hasText) {
    const copy = document.createElement('button');
    copy.className = 'msg-action';
    copy.type = 'button';
    copy.textContent = 'Copy';
    copy.title = 'Copy the reply';
    copy.addEventListener('click', () => {
      const text = (msg.blocks || []).filter((b) => b.type === 'text').map((b) => b.text).join('\n\n');
      window.meccha.clipboardWrite(text);
      copy.textContent = 'Copied';
      setTimeout(() => {
        copy.textContent = 'Copy';
      }, 1200);
    });
    who.appendChild(copy);
  }
  body.appendChild(who);
  const blocks = document.createElement('div');
  blocks.className = 'blocks';
  for (const block of msg.blocks || []) {
    if (block.type === 'text') {
      const node = document.createElement('div');
      node.className = 'block text';
      node.innerHTML = window.Markdown.render(block.text || '');
      blocks.appendChild(node);
    } else if (block.type === 'thinking') {
      const details = document.createElement('details');
      details.className = 'block thinking';
      const summary = document.createElement('summary');
      summary.textContent = block.live ? 'Thinking…' : 'Thought';
      const thinkBody = document.createElement('div');
      thinkBody.className = 'think-body';
      thinkBody.textContent = block.text || '';
      details.append(summary, thinkBody);
      blocks.appendChild(details);
    } else if (block.type === 'tool') {
      blocks.appendChild(buildToolBlock(block));
    }
  }
  if (msg.status) {
    const status = document.createElement('div');
    status.className = 'status-line';
    status.textContent = msg.status;
    blocks.appendChild(status);
  }
  if (!msg.done) {
    const typing = document.createElement('div');
    typing.className = 'typing';
    typing.innerHTML = '<span></span><span></span><span></span>';
    blocks.appendChild(typing);
  }
  body.appendChild(blocks);
  const notes = (msg.notes || []).filter((line) => !/restricted folder/i.test(line));
  if (notes.length) {
    const note = document.createElement('div');
    note.className = 'note';
    note.textContent = notes.slice(-3).join('\n');
    body.appendChild(note);
  }
  if (msg.meta) {
    const meta = document.createElement('div');
    meta.className = 'meta';
    const parts = [];
    if (msg.meta.durationMs) parts.push(`${(msg.meta.durationMs / 1000).toFixed(1)}s`);
    if (msg.meta.turns) parts.push(`${msg.meta.turns} turn${msg.meta.turns === 1 ? '' : 's'}`);
    if (msg.meta.usage && msg.meta.usage.output_tokens) {
      parts.push(`${Number(msg.meta.usage.input_tokens || 0).toLocaleString()} in · ${Number(msg.meta.usage.output_tokens).toLocaleString()} out`);
    }
    if (msg.meta.costUsd > 0) parts.push(`$${Number(msg.meta.costUsd).toFixed(3)}`);
    if (msg.meta.subtype && msg.meta.subtype !== 'success') parts.push(msg.meta.subtype);
    for (const part of parts) {
      const span = document.createElement('span');
      span.textContent = part;
      meta.appendChild(span);
    }
    if (parts.length) body.appendChild(meta);
  }
  root.append(avatar, body);
  return root;
}

function renderTrustBanner() {
  const chat = activeChat(false);
  const show = !!(chat && chat.untrusted);
  $('trust-banner').classList.toggle('hidden', !show);
}

async function trustCurrentFolder() {
  const ws = activeWorkspace();
  if (!ws) return false;
  const res = await window.meccha.folderTrust(ws);
  if (res && res.ok) {
    for (const chat of Object.values(state.chats)) {
      if (chat.workspace === ws) chat.untrusted = false;
    }
    persist();
    renderTrustBanner();
    renderChat(false);
    toast('Folder trusted. Its skills, settings and hooks load in the next turn.');
    return true;
  }
  toast((res && res.error) || 'Could not trust the folder.');
  return false;
}

const messageDom = new WeakMap();

// What a rendered message depends on. A token that only makes the live block
// longer changes this; nothing else in the chat has to be built again.
function messageSignature(msg) {
  if (msg.role === 'user') return `u\u0000${msg.text}`;
  const blocks = (msg.blocks || [])
    .map((b) => {
      if (b.type === 'tool') {
        return `t:${b.status}:${b.expanded ? 1 : 0}:${b.summary || ''}:${b.result ? b.result.length : 0}:${b.input ? JSON.stringify(b.input).length : 0}`;
      }
      const text = b.text || '';
      return `${b.type === 'thinking' ? 'k' : 'x'}:${text.length}:${b.live ? 1 : 0}`;
    })
    .join('|');
  return `${blocks}#${msg.done ? 1 : 0}#${msg.error ? 1 : 0}#${msg.status || ''}#${(msg.notes || []).join('\n')}#${msg.meta ? JSON.stringify(msg.meta) : ''}#${msg.model || ''}`;
}

function renderChat(forceScroll) {
  const container = $('messages');
  const chat = activeChat(false);
  const empty = $('chat-empty');
  const hasMessages = !!(chat && chat.messages.length);
  empty.classList.toggle('hidden', hasMessages);
  container.classList.toggle('hidden', !hasMessages);
  renderTrustBanner();
  const nearBottom = container.scrollHeight - container.scrollTop - container.clientHeight < 140;
  container.textContent = '';
  if (!hasMessages) return;
  for (const msg of chat.messages) {
    const sig = messageSignature(msg);
    const cached = messageDom.get(msg);
    if (cached && cached.sig === sig) {
      container.appendChild(cached.el);
      continue;
    }
    let el;
    if (msg.role === 'user') {
      el = document.createElement('div');
      el.className = 'msg user';
      const body = document.createElement('div');
      body.className = 'msg-body';
      body.textContent = msg.text;
      el.appendChild(body);
    } else {
      el = buildAssistantMessage(msg);
    }
    messageDom.set(msg, { sig, el });
    container.appendChild(el);
  }
  if (forceScroll || nearBottom) container.scrollTop = container.scrollHeight;
}

// ── Updates ────────────────────────────────────────────────────────────────

function updateButtonLabel() {
  switch (update.status) {
    case 'checking':
      return 'Checking…';
    case 'available':
      return `Update to v${update.latest}`;
    case 'downloading':
      return update.percent != null ? `Downloading ${update.percent}%` : 'Downloading…';
    case 'ready':
      return 'Restart to update';
    case 'installing':
      return 'Installing…';
    case 'current':
      return 'Up to date';
    case 'error':
      return 'Retry update';
    default:
      return 'Check for updates';
  }
}

function renderUpdate() {
  if (!$('update-btn')) return;
  const versionLine = `Meccha v${appInfo ? appInfo.appVersion : '?'}${appInfo && appInfo.cliVersion ? ` · CLI ${appInfo.cliVersion}` : ''}`;
  $('version-line').textContent = versionLine;
  const btn = $('update-btn');
  btn.textContent = updateButtonLabel();
  btn.disabled = ['checking', 'downloading', 'installing'].includes(update.status);
  btn.classList.toggle('accent', update.status === 'available' || update.status === 'ready');
  btn.title = update.status === 'ready' ? 'Quit and install the downloaded version' : 'Check GitHub for a newer version of Meccha desktop';
  const detail = $('update-detail');
  detail.classList.toggle('error', update.status === 'error');
  let text = '';
  if (update.status === 'checking') text = 'Checking GitHub releases…';
  else if (update.status === 'available') text = `v${update.latest} is out (you have v${appInfo ? appInfo.appVersion : '?'}).`;
  else if (update.status === 'downloading') text = update.percent != null ? `Downloading ${update.assetName}… ${update.percent}%` : `Downloading ${update.assetName}…`;
  else if (update.status === 'ready') text = `v${update.latest} is downloaded. Restart to install.`;
  else if (update.status === 'installing') text = update.message || 'Installing and restarting…';
  else if (update.status === 'error' || update.status === 'current') text = update.message || '';
  detail.textContent = text;
  const prog = $('update-progress');
  const active = update.status === 'downloading' || update.status === 'ready';
  prog.classList.toggle('hidden', !active);
  $('update-bar').style.width = `${update.status === 'ready' ? 100 : update.percent || 0}%`;
  $('update-show').classList.toggle('hidden', !(update.status === 'ready' && update.path));
}

async function checkForUpdates(manual) {
  if (['checking', 'downloading', 'installing', 'ready'].includes(update.status)) return update;
  update.status = 'checking';
  update.message = '';
  renderUpdate();
  let res;
  try {
    res = await window.meccha.updateCheck();
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  if (res && res.error) {
    update.status = 'error';
    update.message = res.error;
    renderUpdate();
    if (manual) toast(res.error);
    return update;
  }
  update.latest = res.latest;
  update.url = res.htmlUrl || '';
  if (res.updateAvailable) {
    update.status = 'available';
    update.assetName = res.asset.name;
    renderUpdate();
    if (manual) toast(`Version ${res.latest} is ready to download.`);
  } else if (res.versionIsNewer) {
    update.status = 'error';
    update.message = `v${res.latest} is out, but it has no build for this system yet.`;
    renderUpdate();
    if (manual) toast(update.message);
  } else {
    update.status = 'current';
    update.message = `You have the latest version (v${res.current}).`;
    renderUpdate();
    if (manual) toast(update.message);
  }
  return update;
}

async function downloadUpdate() {
  if (update.status !== 'available') return;
  update.status = 'downloading';
  update.percent = 0;
  renderUpdate();
  let res;
  try {
    res = await window.meccha.updateDownload(update.assetName);
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (!res || !res.ok) {
    update.status = 'error';
    update.message = (res && res.error) || 'The download failed.';
    renderUpdate();
    toast(update.message);
    return;
  }
  update.status = 'ready';
  update.path = res.path;
  update.assetName = res.name;
  update.percent = 100;
  renderUpdate();
  toast(`Version ${res.version} is downloaded. Restart to install.`);
}

async function installUpdate() {
  if (update.status !== 'ready') return;
  update.status = 'installing';
  update.message = '';
  renderUpdate();
  let res;
  try {
    res = await window.meccha.updateInstall();
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (!res || !res.ok) {
    update.status = 'error';
    update.message = (res && res.error) || 'The install failed.';
    renderUpdate();
    toast('Could not install. Read the note under the update button.');
    return;
  }
  update.status = 'installing';
  update.message = 'Restarting into the new version…';
  renderUpdate();
}

function updateButtonClick() {
  switch (update.status) {
    case 'available':
      return downloadUpdate();
    case 'ready':
      return installUpdate();
    case 'checking':
    case 'downloading':
    case 'installing':
      return undefined;
    case 'current':
    case 'error':
    default:
      return checkForUpdates(true);
  }
}

window.meccha.onUpdateProgress((p) => {
  if (update.status !== 'downloading') return;
  if (p && p.percent != null) update.percent = p.percent;
  renderUpdate();
});

// ── Voice input for Chat ───────────────────────────────────────────────────

function setVoiceStatus(text, tone) {
  const node = $('voice-status');
  if (!node) return;
  node.classList.remove('error', 'warn');
  clearTimeout(voiceStatusTimer);
  if (!text) {
    node.textContent = '';
    node.classList.add('hidden');
    return;
  }
  if (tone === 'error') node.classList.add('error');
  else if (tone === 'warn') node.classList.add('warn');
  node.textContent = text;
  node.classList.remove('hidden');
  if (tone === 'info') {
    voiceStatusTimer = setTimeout(() => {
      if (node.textContent === text) setVoiceStatus('');
    }, 6000);
  }
}

function updateVoiceUi() {
  const mic = $('mic');
  if (!mic) return;
  mic.classList.toggle('listening', voice.active);
  mic.classList.toggle('busy', voice.busy);
  mic.disabled = voice.busy;
  mic.textContent = voice.active ? '■' : '🎤';
  mic.title = voice.busy
    ? 'Voice is busy…'
    : voice.active
      ? 'Finish voice input (Enter)'
      : 'Voice input (Ctrl+Shift+M)';
  const select = $('voice-mic');
  if (select) select.disabled = voice.busy || voice.active;
}

/** Fill the microphone list from the CLI's voice status. */
function renderVoiceMics(status) {
  const select = $('voice-mic');
  if (!select) return;
  const mics = status && Array.isArray(status.microphones) ? status.microphones : [];
  const current = (status && typeof status.microphone === 'string' && status.microphone) || '';
  if (!mics.length) {
    select.classList.add('hidden');
    return;
  }
  const html = ['<option value="default">System default microphone</option>'];
  for (const mic of mics) {
    const tag = `${mic.name}${mic.default ? ' (system default)' : ''}${mic.muted ? ' (muted)' : ''}`;
    html.push(`<option value="mic:${escapeHtml(mic.id)}">${escapeHtml(tag)}</option>`);
  }
  if (current && !mics.some((mic) => mic.id === current)) {
    html.push(`<option value="mic:${escapeHtml(current)}">Saved microphone (not connected)</option>`);
  }
  select.innerHTML = html.join('');
  const wanted = current ? `mic:${current}` : 'default';
  select.value = wanted;
  if (select.value !== wanted) select.value = 'default';
  select.title = 'Microphone for voice input';
  select.classList.remove('hidden');
  select.disabled = voice.busy || voice.active;
}

async function refreshVoiceMics() {
  try {
    const status = await window.meccha.voiceStatus();
    if (status) renderVoiceMics(status);
  } catch {}
}

async function chooseVoiceMic() {
  const select = $('voice-mic');
  if (!select) return;
  const value = select.value;
  const id = value === 'default' ? null : value.replace(/^mic:/, '');
  select.disabled = true;
  try {
    const res = await window.meccha.voiceSetMicrophone(id);
    if (!res || !res.ok) {
      const msg = (res && res.error) || 'The microphone could not be saved.';
      setVoiceStatus(msg, 'error');
      toast(msg);
      await refreshVoiceMics();
      return;
    }
    const option = select.options[select.selectedIndex];
    const label = option ? option.textContent : 'Microphone saved';
    setVoiceStatus(`Microphone: ${label}`, 'info');
  } catch (err) {
    const msg = String((err && err.message) || err);
    setVoiceStatus(msg, 'error');
    toast(msg);
    await refreshVoiceMics();
  } finally {
    select.disabled = voice.busy || voice.active;
  }
}

function voiceErrorMessage(error) {
  if (!error) return '';
  if (typeof error === 'string') return error;
  const message = error.message || '';
  const fix = error.fix || '';
  return [message, fix].filter(Boolean).join(' · ');
}

/** Put spoken words at the cursor between `before` and `after`, with spaces as needed. */
function composeSpoken(before, words, after) {
  const clean = String(words == null ? '' : words).trim();
  if (!clean) return { value: before + after, end: before.length };
  const cjk = /[\u3000-\u9fff\uac00-\ud7af]/;
  const closingStart = /^[.,;:!?)\]}%…]/;
  const openingBefore = /[([{<@#/~`"']$/;
  const lastBefore = before.slice(-1);
  const firstWord = clean.slice(0, 1);
  const lastWord = clean.slice(-1);
  const firstAfter = after.slice(0, 1);
  const unspaced = cjk.test(lastBefore) || cjk.test(firstWord) || cjk.test(lastWord) || cjk.test(firstAfter);
  const lead = before && !/\s$/.test(before) && !closingStart.test(clean) && !openingBefore.test(before) && !unspaced;
  const trail =
    after && !/^\s/.test(after) && !closingStart.test(after) && !/^["'`]/.test(after) && !unspaced;
  const inserted = `${lead ? ' ' : ''}${clean}${trail ? ' ' : ''}`;
  return { value: before + inserted + after, end: before.length + (lead ? 1 : 0) + clean.length };
}

function applyVoiceLive(words) {
  voice.live = words;
  const input = $('input');
  const composed = composeSpoken(voice.before, words, voice.after);
  input.value = composed.value;
  try {
    input.setSelectionRange(composed.end, composed.end);
  } catch {}
  autoGrow();
}

window.meccha.onVoiceEvent(({ id, event }) => {
  if (!event || id !== voice.id) return;
  switch (event.type) {
    case 'state': {
      const label =
        { preparing: 'Opening the microphone…', listening: 'Listening… speak now', speech: 'Hearing you…', finishing: 'Finishing…' }[
          event.state
        ] || 'Listening…';
      setVoiceStatus(label);
      break;
    }
    case 'text':
      applyVoiceLive(event.text != null ? event.text : `${event.settled || ''}${event.changing || ''}`);
      break;
    case 'notice':
      if (event.message) setVoiceStatus(`⚠ ${event.message}`, 'warn');
      break;
    case 'final': {
      applyVoiceLive(event.text || '');
      const count = String(event.text || '')
        .trim()
        .split(/\s+/)
        .filter(Boolean).length;
      voice.active = false;
      voice.stopping = false;
      voice.id = null;
      updateVoiceUi();
      if (count) setVoiceStatus(`✓ ${count} word${count === 1 ? '' : 's'} added · Enter to send`, 'info');
      else setVoiceStatus('Heard nothing · check the microphone in /voice settings', 'warn');
      $('input').focus();
      break;
    }
    case 'cancelled': {
      const input = $('input');
      input.value = voice.before + voice.after;
      try {
        input.setSelectionRange(voice.before.length, voice.before.length);
      } catch {}
      autoGrow();
      voice.active = false;
      voice.stopping = false;
      voice.id = null;
      voice.live = '';
      updateVoiceUi();
      setVoiceStatus('Voice cancelled', 'info');
      break;
    }
    case 'error': {
      voice.lastError = voiceErrorMessage(event) || 'Voice stopped';
      if (event.text) applyVoiceLive(event.text);
      else if (!voice.live) {
        $('input').value = voice.before + voice.after;
        autoGrow();
      }
      voice.active = false;
      voice.stopping = false;
      voice.id = null;
      updateVoiceUi();
      setVoiceStatus(voice.lastError, 'error');
      $('input').focus();
      break;
    }
    case 'stderr':
      if (!voice.lastError) voice.lastError = event.message || '';
      break;
    default:
      break;
  }
});

window.meccha.onVoiceDone(({ id, code }) => {
  if (id !== voice.id) return;
  voice.active = false;
  voice.stopping = false;
  voice.id = null;
  updateVoiceUi();
  if (code && code !== 0 && code !== 130 && !voice.lastError) {
    setVoiceStatus(`Voice stopped (exit ${code})`, 'error');
  }
});

window.meccha.onVoiceProgress((ev) => {
  if (!ev) return;
  if (ev.type === 'progress') {
    const pct = ev.total > 0 ? Math.round((ev.done * 100) / ev.total) : null;
    const mb = (n) => (Number(n || 0) / 1e6).toFixed(1);
    setVoiceStatus(
      `Downloading the speech model… ${pct != null ? `${pct}% · ` : ''}${mb(ev.done)} of ${mb(ev.total)} MB`
    );
  } else if (ev.type === 'checking') {
    setVoiceStatus('Checking the speech model download…');
  } else if (ev.type === 'error') {
    setVoiceStatus(voiceErrorMessage(ev) || 'The download failed.', 'error');
  }
});

async function downloadVoiceModel(offer) {
  const bytes = Number((offer && offer.bytes) || 0);
  const size = bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`;
  const detail = [
    `${(offer && offer.name) || 'Speech model'} · ${size}`,
    offer && offer.credit ? `By ${offer.credit}` : '',
    offer && offer.host ? `From ${offer.host}` : '',
    offer && offer.folder ? `Kept in ${offer.folder}` : '',
    '',
    'Speech is recognized on this computer. No sound leaves it.',
  ]
    .filter(Boolean)
    .join('\n');
  const ok = await window.meccha.confirm({
    message: 'Download the speech model for voice?',
    detail,
    confirmLabel: 'Download',
    cancelLabel: 'Not now',
  });
  if (!ok) return false;
  setVoiceStatus(`Downloading ${(offer && offer.name) || 'the speech model'}…`);
  let res;
  try {
    res = await window.meccha.voiceDownload();
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (!res || !res.ok) {
    const msg = (res && res.error) || 'The download failed.';
    setVoiceStatus(msg, 'error');
    toast(msg);
    return false;
  }
  return true;
}

async function startVoice() {
  if (voice.active) {
    stopVoice();
    return;
  }
  if (voice.busy) return;
  voice.busy = true;
  voice.lastError = '';
  updateVoiceUi();
  setVoiceStatus('Checking voice…');
  try {
    let status = await window.meccha.voiceStatus();
    if (!status || status.state === 'unavailable' || (status.error && !status.ready)) {
      const msg = voiceErrorMessage(status && status.error) || 'Voice is not available.';
      setVoiceStatus(msg, 'error');
      toast(msg);
      return;
    }
    if (status.state === 'needs_model' || !status.ready) {
      if (!(await downloadVoiceModel(status.offer || {}))) {
        setVoiceStatus('');
        return;
      }
      status = await window.meccha.voiceStatus();
      if (!status || !status.ready) {
        const msg = voiceErrorMessage(status && status.error) || 'The speech model is not ready yet.';
        setVoiceStatus(msg, 'error');
        return;
      }
    }
    renderVoiceMics(status);
    const input = $('input');
    const start = typeof input.selectionStart === 'number' ? input.selectionStart : input.value.length;
    const end = typeof input.selectionEnd === 'number' ? input.selectionEnd : start;
    voice.before = input.value.slice(0, start);
    voice.after = input.value.slice(end);
    voice.live = '';
    voice.stopping = false;
    const id = `voice-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    voice.id = id;
    voice.active = true;
    updateVoiceUi();
    setVoiceStatus('Opening the microphone…');
    // Chat voice stays open until the person stops it: a short pause must not
    // close the microphone in the middle of a thought.
    const res = await window.meccha.voiceStart({ id, silence: 0, microphone: (status && status.microphone) || undefined });
    if (!res || res.error) {
      voice.active = false;
      voice.id = null;
      voice.stopping = false;
      const msg = (res && res.error) || 'Could not start voice.';
      setVoiceStatus(msg, 'error');
      toast(msg);
      return;
    }
    $('input').focus();
  } catch (err) {
    const msg = String((err && err.message) || err);
    setVoiceStatus(msg, 'error');
    toast(msg);
  } finally {
    voice.busy = false;
    updateVoiceUi();
  }
}

function stopVoice() {
  if (!voice.active || !voice.id || voice.stopping) return;
  voice.stopping = true;
  setVoiceStatus('Finishing…');
  window.meccha.voiceStop(voice.id).catch(() => {});
  updateVoiceUi();
}

function cancelVoice() {
  if (!voice.active || !voice.id) return;
  window.meccha.voiceCancel(voice.id).catch(() => {});
}

async function terminalVoice() {
  const ws = activeWorkspace();
  const entry = ws ? terms.get(ws) : null;
  if (!entry || !entry.id) return;
  entry.term.focus();
  let status = null;
  try {
    status = await window.meccha.voiceStatus();
  } catch {}
  // Ready and enabled in the CLI: Ctrl+T starts and finishes. Otherwise
  // `/voice` sets it up (and downloads the model with a prompt).
  const sequence = status && status.ready && status.on ? '\x14' : '/voice\r';
  window.meccha.termWrite(entry.id, sequence);
}

// ── Terminal ───────────────────────────────────────────────────────────────

function showTerminalError(text) {
  const node = $('terminal-error');
  node.innerHTML = text;
  node.classList.remove('hidden');
}

function hideTerminalError() {
  $('terminal-error').classList.add('hidden');
}

async function ensureTerminal(ws) {
  let entry = terms.get(ws);
  if (entry) return entry;
  const host = $('terminal-host');
  const el = document.createElement('div');
  el.className = 'term-instance hidden';
  host.appendChild(el);
  const term = new window.Terminal({
    fontFamily: "'JetBrains Mono', 'Cascadia Code', 'SF Mono', ui-monospace, Menlo, Consolas, monospace",
    fontSize: 14,
    lineHeight: 1.25,
    cursorBlink: true,
    allowProposedApi: true,
    scrollback: 20000,
    theme: {
      background: '#0b0d12',
      foreground: '#e6e8ee',
      cursor: '#2dd4bf',
      cursorAccent: '#0b0d12',
      selectionBackground: '#274c5e',
      black: '#0b0d12',
      red: '#f87171',
      green: '#34d399',
      yellow: '#fbbf24',
      blue: '#60a5fa',
      magenta: '#c084fc',
      cyan: '#22d3ee',
      white: '#e6e8ee',
      brightBlack: '#6b7280',
      brightRed: '#fca5a5',
      brightGreen: '#6ee7b7',
      brightYellow: '#fde68a',
      brightBlue: '#93c5fd',
      brightMagenta: '#d8b4fe',
      brightCyan: '#67e8f9',
      brightWhite: '#ffffff',
    },
  });
  const fit = new window.FitAddon.FitAddon();
  term.loadAddon(fit);
  try {
    term.loadAddon(new window.WebLinksAddon.WebLinksAddon((_event, uri) => window.meccha.openExternal(uri)));
  } catch {}
  term.open(el);
  entry = { id: null, term, fit, el, ws, mode: null };
  terms.set(ws, entry);
  term.attachCustomKeyEventHandler((ev) => {
    if (ev.type !== 'keydown') return true;
    const key = String(ev.key || '').toLowerCase();
    const shiftCopy = ev.ctrlKey && ev.shiftKey && key === 'c';
    const shiftPaste = ev.ctrlKey && ev.shiftKey && key === 'v';
    const metaCopy = ev.metaKey && !ev.shiftKey && key === 'c';
    const metaPaste = ev.metaKey && !ev.shiftKey && key === 'v';
    // Plain Ctrl+C copies when text is selected; without a selection it
    // still reaches the CLI as an interrupt. Ctrl+V pastes on Windows/Linux.
    const plainCopy = !IS_MAC && ev.ctrlKey && !ev.shiftKey && !ev.altKey && key === 'c' && !!term.getSelection();
    const plainPaste = !IS_MAC && ev.ctrlKey && !ev.shiftKey && !ev.altKey && key === 'v';
    if (shiftCopy || metaCopy || plainCopy) {
      const sel = term.getSelection();
      if (sel) window.meccha.clipboardWrite(sel);
      ev.preventDefault();
      return false;
    }
    if (shiftPaste || metaPaste || plainPaste) {
      ev.preventDefault();
      window.meccha.clipboardRead().then((text) => {
        if (text) term.paste(text);
      }).catch(() => {});
      return false;
    }
    return true;
  });
  term.onData((data) => {
    if (entry.id) window.meccha.termWrite(entry.id, data);
  });
  return entry;
}

function fitActiveTerminal() {
  const ws = activeWorkspace();
  const entry = ws ? terms.get(ws) : null;
  if (!entry) return;
  try {
    entry.fit.fit();
  } catch {}
  if (entry.id) window.meccha.termResize(entry.id, entry.term.cols, entry.term.rows);
}

function updateTerminalModeHint() {
  const el = $('term-mode');
  if (!el) return;
  const ws = activeWorkspace();
  const entry = ws ? terms.get(ws) : null;
  if (!entry || !entry.id) {
    el.textContent = '';
    return;
  }
  const applied = MODE_LABELS[entry.mode] || entry.mode || 'Default';
  const wanted = MODE_LABELS[state.permissionMode] || state.permissionMode;
  el.textContent = applied === wanted ? `Mode: ${applied}` : `Mode: ${applied} · press Restart for ${wanted}`;
  el.classList.toggle('warn', applied !== wanted);
}

async function startTerminal(ws, restart) {
  const entry = await ensureTerminal(ws);
  if (entry.id) return entry;
  showTerminalFor(ws);
  await new Promise((resolve) => requestAnimationFrame(() => resolve()));
  try {
    entry.fit.fit();
  } catch {}
  if (restart) entry.term.reset();
  const res = await window.meccha.termCreate({
    cwd: ws,
    cols: entry.term.cols || 100,
    rows: entry.term.rows || 30,
    permissionMode: state.permissionMode,
  });
  if (!res || res.error) {
    const why = escapeHtml((res && res.error) || 'unknown error');
    const binary = escapeHtml((appInfo && appInfo.binary) || 'meccha');
    showTerminalError(
      `Could not start the terminal: <code>${why}</code><br><br>` +
        `Tried <code>${binary}</code>. Install Meccha and make sure <code>meccha</code> is on PATH, or set <code>MECCHA_BIN</code> to its path.<br><br>` +
        `The Chat view still works without a PTY.`
    );
    return entry;
  }
  entry.id = res.id;
  entry.mode = res.mode || null;
  hideTerminalError();
  updateTerminalModeHint();
  return entry;
}

function showTerminalFor(ws) {
  for (const [key, entry] of terms) {
    entry.el.classList.toggle('hidden', key !== ws);
  }
}

async function activateTerminal() {
  const ws = activeWorkspace();
  if (!ws) return;
  const entry = await startTerminal(ws, false);
  showTerminalFor(ws);
  updateTerminalModeHint();
  requestAnimationFrame(() => {
    fitActiveTerminal();
    if (entry && entry.term) entry.term.focus();
  });
}

function activeTerminalText() {
  const ws = activeWorkspace();
  const entry = ws ? terms.get(ws) : null;
  if (!entry || !entry.term) return '';
  const buf = entry.term.buffer.active;
  let out = '';
  for (let i = 0; i < buf.length; i += 1) {
    const line = buf.getLine(i);
    if (line) out += `${line.translateToString(true)}\n`;
  }
  return out;
}

window.meccha.onTermData(({ id, data }) => {
  for (const entry of terms.values()) {
    if (entry.id === id) {
      entry.term.write(data);
      return;
    }
  }
});

window.meccha.onTermExit(({ id, exitCode }) => {
  for (const entry of terms.values()) {
    if (entry.id === id) {
      entry.id = null;
      entry.mode = null;
      entry.term.write(`\r\n\x1b[33m[meccha exited with code ${exitCode}. Press Restart to start it again.]\x1b[0m\r\n`);
      updateTerminalModeHint();
      return;
    }
  }
});

// ── Views and sidebar ──────────────────────────────────────────────────────

function switchView(view) {
  if (view !== 'chat' && voice.active) stopVoice();
  state.view = view === 'terminal' ? 'terminal' : 'chat';
  persist();
  $('chat-view').classList.toggle('hidden', state.view !== 'chat');
  $('terminal-view').classList.toggle('hidden', state.view !== 'terminal');
  $('tab-chat').classList.toggle('active', state.view === 'chat');
  $('tab-terminal').classList.toggle('active', state.view === 'terminal');
  if (state.view === 'terminal') {
    activateTerminal();
  } else {
    $('input').focus();
  }
}

function renderSidebar() {
  const wsList = $('workspace-list');
  wsList.textContent = '';
  for (const ws of state.workspaces) {
    const item = document.createElement('div');
    item.className = `workspace-item${ws.path === state.activeWorkspace ? ' active' : ''}`;
    item.title = ws.path;
    const icon = document.createElement('span');
    icon.className = 'ws-icon';
    icon.textContent = '▸';
    const name = document.createElement('span');
    name.className = 'ws-name';
    name.textContent = ws.name;
    const remove = document.createElement('button');
    remove.className = 'icon-btn ws-remove';
    remove.textContent = '×';
    remove.title = 'Remove folder from sidebar';
    remove.addEventListener('click', (ev) => {
      ev.stopPropagation();
      removeWorkspace(ws.path);
    });
    item.append(icon, name, remove);
    item.addEventListener('click', () => ensureWorkspace(ws.path));
    wsList.appendChild(item);
  }

  const ws = state.activeWorkspace;
  const query = chatSearch.trim().toLowerCase();
  const activeId = ws ? state.activeChat[ws] : null;

  const list = $('chat-list');
  list.textContent = '';
  const chats = ws ? chatsForWorkspace(ws) : [];
  const shown = query ? chats.filter((c) => String(c.title || '').toLowerCase().includes(query)) : chats;
  if (!shown.length) {
    const empty = document.createElement('div');
    empty.className = 'chat-empty-list';
    empty.textContent = chats.length ? 'No chats match the search' : 'No chats yet in this folder';
    list.appendChild(empty);
  }
  for (const chat of shown) {
    const item = document.createElement('div');
    item.className = `chat-item${chat.id === activeId ? ' active' : ''}`;
    item.title = chat.title;
    const dot = document.createElement('span');
    dot.className = 'chat-dot';
    const title = document.createElement('span');
    title.className = 'chat-title';
    title.textContent = chat.title || 'New chat';
    const remove = document.createElement('button');
    remove.className = 'icon-btn chat-remove';
    remove.textContent = '×';
    remove.title = 'Delete chat';
    remove.addEventListener('click', (ev) => {
      ev.stopPropagation();
      deleteChat(chat.id);
    });
    item.append(dot, title, remove);
    item.addEventListener('click', () => openChat(chat.id));
    list.appendChild(item);
  }

  // CLI sessions that no local chat points at yet: resume them with one click.
  const sessList = $('session-list');
  sessList.textContent = '';
  const linked = new Set(Object.values(state.chats).filter((c) => c.workspace === ws && c.sessionId).map((c) => c.sessionId));
  const fromCli = cliSessions.filter((s) => s && s.id && !linked.has(s.id) && (!query || String(s.title || '').toLowerCase().includes(query)));
  if (!fromCli.length) {
    const empty = document.createElement('div');
    empty.className = 'chat-empty-list';
    empty.textContent = cliSessions.length ? 'All sessions are open as chats' : 'No saved CLI sessions here yet';
    sessList.appendChild(empty);
  }
  for (const session of fromCli) {
    const item = document.createElement('div');
    item.className = 'chat-item session-item';
    item.title = `${session.title || 'Session'}\n${session.updated_at || ''}${session.last_reply ? `\n${session.last_reply}` : ''}\nClick to load it into Chat and continue it`;
    const dot = document.createElement('span');
    dot.className = 'chat-dot';
    const title = document.createElement('span');
    title.className = 'chat-title';
    title.textContent = session.title || `Session ${String(session.id).slice(0, 8)}`;
    const time = document.createElement('span');
    time.className = 'session-meta';
    time.textContent = shortTime(session.updated_at);
    item.append(dot, title, time);
    item.addEventListener('click', () => openCliSession(session.id));
    sessList.appendChild(item);
  }
}

function renderTopbar() {
  const path = state.activeWorkspace || '';
  $('ws-path').textContent = path;
  $('ws-path').title = path;
  const select = $('permission-mode');
  select.value = state.permissionMode || 'acceptEdits';
  const bypass = select.value === 'bypassPermissions';
  select.classList.toggle('bypass', bypass);
  $('bypass-note').classList.toggle('hidden', !bypass);
  const title = `Meccha${path ? ` — ${baseName(path) || path}` : ''}`;
  if (document.title !== title) {
    document.title = title;
    window.meccha.setTitle(title).catch(() => {});
  }
}

function renderAll() {
  renderSidebar();
  renderTopbar();
  switchView(state.view);
  renderChat(true);
}

// ── Events ─────────────────────────────────────────────────────────────────

function autoGrow() {
  const input = $('input');
  input.style.height = 'auto';
  input.style.height = `${Math.min(input.scrollHeight, 180)}px`;
}

function submitInput() {
  if (voice.active) {
    stopVoice();
    return;
  }
  const input = $('input');
  const text = input.value;
  if (!text.trim()) return;
  input.value = '';
  autoGrow();
  setVoiceStatus('');
  sendChat(text);
}

function bindEvents() {
  installClipboardShortcuts();
  $('tab-chat').addEventListener('click', () => switchView('chat'));
  $('tab-terminal').addEventListener('click', () => switchView('terminal'));
  $('new-chat').addEventListener('click', newChat);

  $('open-folder').addEventListener('click', async () => {
    const folder = await window.meccha.pickFolder();
    if (folder) ensureWorkspace(folder);
  });

  $('refresh-sessions').addEventListener('click', () => refreshSessions());

  $('chat-search').addEventListener('input', (ev) => {
    chatSearch = ev.target.value || '';
    renderSidebar();
  });

  $('permission-mode').addEventListener('change', (ev) => {
    onPermissionPicked(ev.target.value);
  });

  $('trust-btn').addEventListener('click', () => trustCurrentFolder());

  $('update-btn').addEventListener('click', () => updateButtonClick());
  $('update-show').addEventListener('click', () => {
    if (update.path) window.meccha.showItem(update.path);
  });

  const input = $('input');
  input.addEventListener('input', autoGrow);
  input.addEventListener('keydown', (ev) => {
    if (voice.active && ev.key === 'Escape') {
      ev.preventDefault();
      cancelVoice();
      return;
    }
    if (voice.active && ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      stopVoice();
      return;
    }
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      submitInput();
    }
  });
  $('send').addEventListener('click', submitInput);
  $('stop').addEventListener('click', abortChat);
  $('mic').addEventListener('click', () => {
    startVoice();
  });
  const voiceMic = $('voice-mic');
  if (voiceMic) {
    voiceMic.addEventListener('change', () => {
      chooseVoiceMic();
    });
  }
  $('term-voice').addEventListener('click', () => {
    terminalVoice();
  });
  document.addEventListener('keydown', (ev) => {
    if (!(ev.ctrlKey || ev.metaKey) || !ev.shiftKey || ev.altKey) return;
    if (String(ev.key || '').toLowerCase() !== 'm') return;
    if (ev.target && ev.target.closest && ev.target.closest('#terminal-host')) return;
    ev.preventDefault();
    if (state.view === 'chat') startVoice();
    else terminalVoice();
  });

  const suggestions = [
    'Explain the architecture of this folder',
    'Find a bug in this project and fix it',
    'Research the best way to do this and write it up',
    'Build a small game and playtest it',
  ];
  const box = $('suggestions');
  for (const text of suggestions) {
    const button = document.createElement('button');
    button.className = 'suggestion';
    button.textContent = text;
    button.addEventListener('click', () => {
      $('input').value = text;
      autoGrow();
      $('input').focus();
    });
    box.appendChild(button);
  }

  $('messages').addEventListener('click', (ev) => {
    const copyCode = ev.target.closest('button.code-copy');
    if (copyCode) {
      const code = decodeURIComponent(copyCode.getAttribute('data-code') || '');
      window.meccha.clipboardWrite(code);
      const old = copyCode.textContent;
      copyCode.textContent = 'Copied';
      setTimeout(() => {
        copyCode.textContent = old;
      }, 1200);
      return;
    }
    const link = ev.target.closest('a[data-link]');
    if (link) {
      ev.preventDefault();
      window.meccha.openExternal(link.getAttribute('data-link'));
    }
  });

  $('term-restart').addEventListener('click', async () => {
    const ws = activeWorkspace();
    if (!ws) return;
    const entry = terms.get(ws);
    if (entry && entry.id) {
      window.meccha.termKill(entry.id);
      entry.id = null;
      entry.mode = null;
      await new Promise((resolve) => setTimeout(resolve, 150));
    }
    hideTerminalError();
    await startTerminal(ws, true);
  });

  $('term-copy').addEventListener('click', () => {
    const entry = terms.get(activeWorkspace());
    if (!entry) return;
    const sel = entry.term.getSelection();
    if (sel) window.meccha.clipboardWrite(sel);
    else toast('Select some terminal text first (drag), then press Copy selection');
  });

  $('term-paste').addEventListener('click', async () => {
    const entry = terms.get(activeWorkspace());
    if (!entry) return;
    const text = await window.meccha.clipboardRead();
    if (text) entry.term.paste(text);
  });

  window.addEventListener('resize', () => {
    if (state.view === 'terminal') fitActiveTerminal();
  });
  if (typeof ResizeObserver !== 'undefined') {
    const host = $('terminal-host');
    new ResizeObserver(() => {
      if (state.view === 'terminal') fitActiveTerminal();
    }).observe(host);
  }
}

// ── Start ──────────────────────────────────────────────────────────────────

async function init() {
  bindEvents();
  const isPlaytest = new URLSearchParams(location.search).has('playtest');
  if (isPlaytest) {
    try {
      localStorage.removeItem(STORE_KEY);
    } catch {}
    state = loadState();
  }
  try {
    appInfo = await window.meccha.info();
  } catch (err) {
    appInfo = { appVersion: '?', cliVersion: null, binary: 'meccha', binaryFound: false, pty: false, ptyError: String(err), home: '' };
  }
  if (!isPlaytest) {
    let saved = null;
    try {
      saved = await window.meccha.storeLoad();
    } catch {}
    if (saved && typeof saved === 'object') {
      state = { ...defaultState(), ...saved, chats: saved.chats || {}, activeChat: saved.activeChat || {} };
    } else if (localStorage.getItem(STORE_KEY)) {
      // First run of the file store after an older localStorage state: keep it.
      persist();
    }
  }
  $('app-version').textContent = `v${appInfo.appVersion}`;
  const dot = $('binary-dot');
  const text = $('binary-text');
  dot.classList.add(appInfo.binaryFound ? 'ok' : 'bad');
  text.textContent = appInfo.binaryFound ? appInfo.binary : 'meccha not found on PATH';
  text.title = appInfo.binaryFound
    ? `meccha: ${appInfo.binary}${appInfo.pty ? '' : ` (PTY issue: ${appInfo.ptyError})`}`
    : 'Install Meccha or set MECCHA_BIN';

  if (!state.workspaces.length) {
    const home = appInfo.home || appInfo.cwd || '/';
    state.workspaces.push({ path: home, name: baseName(home) || home });
    state.activeWorkspace = home;
    persist();
  } else if (!state.activeWorkspace || !state.workspaces.some((w) => w.path === state.activeWorkspace)) {
    state.activeWorkspace = state.workspaces[0].path;
    persist();
  }
  renderAll();
  updateBusy();
  renderUpdate();
  refreshSessions();
  refreshVoiceMics();
  setTimeout(() => {
    checkForUpdates(false);
  }, 1500);
}

// Hooks for the automated playtest (main.js --playtest): the same actions a
// person takes through the window.
window.__mecchaTest = {
  ensureWorkspace: (path) => ensureWorkspace(path),
  workspacePath: () => activeWorkspace(),
  switchView: (view) => switchView(view),
  terminalText: () => activeTerminalText(),
  typeTerminal: (text) => {
    const entry = terms.get(activeWorkspace());
    if (entry && entry.id) window.meccha.termWrite(entry.id, text);
  },
  permissionOptions: () => [...$('permission-mode').options].map((o) => o.value),
  permissionMode: () => state.permissionMode,
  setPermissionMode: (mode) => setPermissionMode(mode),
  newChat: () => newChat(),
  sendChat: (text) => sendChat(text),
  idle: () => pendingRequests.size === 0,
  chatCount: () => Object.keys(state.chats).length,
  messageCount: () => {
    const chat = activeChat(false);
    return chat ? chat.messages.length : 0;
  },
  chatText: () => {
    const chat = activeChat(false);
    if (!chat) return '';
    const out = [];
    for (const msg of chat.messages) {
      if (msg.role === 'user') out.push(msg.text);
      else for (const b of msg.blocks || []) if (b.type === 'text' || b.type === 'thinking') out.push(b.text || '');
    }
    return out.join('\n');
  },
  replyText: () => {
    const chat = activeChat(false);
    if (!chat) return '';
    const out = [];
    for (const msg of chat.messages) {
      if (msg.role === 'assistant') for (const b of msg.blocks || []) if (b.type === 'text') out.push(b.text || '');
    }
    return out.join('\n');
  },
  toolResultText: () => {
    const chat = activeChat(false);
    if (!chat) return '';
    const out = [];
    for (const msg of chat.messages) {
      if (msg.role === 'assistant') for (const b of msg.blocks || []) if (b.type === 'tool') out.push(b.result || '');
    }
    return out.join('\n');
  },
  currentSessionId: () => {
    const chat = activeChat(false);
    return chat ? chat.sessionId : null;
  },
  cliSessions: () => cliSessions.map((s) => ({ id: s.id, title: s.title })),
  refreshSessions: () => refreshSessions(),
  openCliSession: (id) => openCliSession(id),
  untrusted: () => !!((activeChat(false) || {}).untrusted),
  trustFolder: () => trustCurrentFolder(),
  refreshUpdate: () => checkForUpdates(false),
  clickUpdate: () => {
    $('update-btn').click();
  },
  updateState: () => ({ ...update }),
  voiceStatus: () => window.meccha.voiceStatus(),
  voiceState: () => ({ ...voice }),
  startVoice: () => startVoice(),
  stopVoice: () => stopVoice(),
  voiceMicOptions: () => [...(($('voice-mic') || {}).options || [])].map((o) => ({ value: o.value, label: o.textContent })),
  voiceMicValue: () => ($('voice-mic') || {}).value,
  chooseVoiceMic: (value) => {
    const select = $('voice-mic');
    if (!select) return Promise.resolve();
    select.value = value;
    return chooseVoiceMic();
  },
};

init().catch((err) => {
  document.body.innerHTML = `<pre style="padding:24px;color:#fca5a5;white-space:pre-wrap">Desktop start failed: ${escapeHtml((err && err.stack) || err)}</pre>`;
});
