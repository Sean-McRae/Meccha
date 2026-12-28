'use strict';

// Renderer for the Meccha desktop client. Two views share one workspace:
// Chat (the same engine through `meccha -p --output-format stream-json`) and
// Terminal (the real `meccha` TUI in a PTY through xterm.js). Chats, folders
// and settings live in localStorage.

const STORE_KEY = 'meccha.desktop.v1';

const $ = (id) => document.getElementById(id);

let appInfo = null;
let state = loadState();
let pendingRequests = new Map(); // request id -> { chatId, msg }
let renderQueued = false;
let toastTimer = null;

const terms = new Map(); // workspace -> { id, term, fit, el, ws }

function loadState() {
  const base = {
    workspaces: [],
    activeWorkspace: null,
    view: 'chat',
    chats: {},
    activeChat: {},
    permissionMode: 'acceptEdits',
  };
  try {
    const raw = localStorage.getItem(STORE_KEY);
    if (!raw) return base;
    const parsed = JSON.parse(raw);
    return { ...base, ...parsed, chats: parsed.chats || {}, activeChat: parsed.activeChat || {} };
  } catch {
    return base;
  }
}

function persist() {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(state));
  } catch {}
}

function toast(text) {
  const node = $('toast');
  node.textContent = text;
  node.classList.remove('hidden');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => node.classList.add('hidden'), 3200);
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
  if (changed) renderAll();
  if (state.view === 'terminal') activateTerminal();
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
  const msg = { role: 'assistant', blocks: [], done: false, error: false, notes: [], meta: null };
  chat.messages.push(msg);
  chat.updatedAt = Date.now();
  const id = `req-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  pendingRequests.set(id, { chatId: chat.id, msg });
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

window.meccha.onChatEvent(({ id, event }) => {
  const ctx = pendingRequests.get(id);
  if (!ctx) return;
  const chat = state.chats[ctx.chatId];
  if (!chat) return;
  const msg = ctx.msg;
  if (event.type === 'system' && event.subtype === 'init') {
    if (event.session_id) chat.sessionId = event.session_id;
    if (event.model) chat.model = event.model;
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
          tool.result = typeof c === 'string' ? c : Array.isArray(c) ? c.map((x) => (x && x.text) || '').join('\n') : JSON.stringify(c == null ? '' : c);
        }
      }
    }
  } else if (event.type === 'result') {
    msg.done = true;
    msg.error = !!event.is_error;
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
    };
    if (Array.isArray(event.permission_denials) && event.permission_denials.length) {
      msg.notes.push(`Denied: ${event.permission_denials.length} action(s). Use the Terminal view or change Permissions.`);
    }
  }
  chat.updatedAt = Date.now();
  persist();
  scheduleChatRender();
});

window.meccha.onChatStderr(({ id, line }) => {
  const ctx = pendingRequests.get(id);
  let msg = ctx && ctx.msg;
  if (!msg) {
    const chat = activeChat(false);
    if (!chat) return;
    msg = [...chat.messages].reverse().find((m) => m.role === 'assistant');
    if (!msg) return;
  }
  msg.notes = msg.notes || [];
  msg.notes.push(line);
  scheduleChatRender();
});

window.meccha.onChatDone(({ id, code, signal }) => {
  const ctx = pendingRequests.get(id);
  if (!ctx) return;
  pendingRequests.delete(id);
  const chat = state.chats[ctx.chatId];
  const msg = ctx.msg;
  msg.done = true;
  for (const block of msg.blocks) block.live = false;
  if (code !== 0 && !msg.doneErrorShown) {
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
});

function scheduleChatRender() {
  if (renderQueued) return;
  renderQueued = true;
  requestAnimationFrame(() => {
    renderQueued = false;
    renderChat(false);
  });
}

function updateBusy() {
  const busy = pendingRequests.size > 0;
  $('send').classList.toggle('hidden', busy);
  $('stop').classList.toggle('hidden', !busy);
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
    const body = document.createElement('div');
    body.className = 'tool-result';
    body.textContent = block.result || '(no output yet)';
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
  if (!msg.done) {
    const typing = document.createElement('div');
    typing.className = 'typing';
    typing.innerHTML = '<span></span><span></span><span></span>';
    blocks.appendChild(typing);
  }
  body.appendChild(blocks);
  if (msg.notes && msg.notes.length) {
    const note = document.createElement('div');
    note.className = 'note';
    note.textContent = msg.notes.slice(-3).join('\n');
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

function renderChat(forceScroll) {
  const container = $('messages');
  const chat = activeChat(false);
  const empty = $('chat-empty');
  const hasMessages = !!(chat && chat.messages.length);
  empty.classList.toggle('hidden', hasMessages);
  $('messages').classList.toggle('hidden', !hasMessages);
  const nearBottom = container.scrollHeight - container.scrollTop - container.clientHeight < 140;
  container.textContent = '';
  if (!hasMessages) return;
  for (const msg of chat.messages) {
    if (msg.role === 'user') {
      const root = document.createElement('div');
      root.className = 'msg user';
      const body = document.createElement('div');
      body.className = 'msg-body';
      body.textContent = msg.text;
      root.appendChild(body);
      container.appendChild(root);
    } else {
      container.appendChild(buildAssistantMessage(msg));
    }
  }
  if (forceScroll || nearBottom) container.scrollTop = container.scrollHeight;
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
  entry = { id: null, term, fit, el, ws };
  terms.set(ws, entry);
  term.attachCustomKeyEventHandler((ev) => {
    if (ev.type !== 'keydown') return true;
    if (ev.ctrlKey && ev.shiftKey && (ev.key === 'C' || ev.key === 'c')) {
      const sel = term.getSelection();
      if (sel) window.meccha.clipboardWrite(sel);
      ev.preventDefault();
      return false;
    }
    if (ev.ctrlKey && ev.shiftKey && (ev.key === 'V' || ev.key === 'v')) {
      window.meccha.clipboardRead().then((text) => {
        if (text) term.paste(text);
      });
      ev.preventDefault();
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
  hideTerminalError();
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
  for (let i = 0; i < buf.length; i++) {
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
      entry.term.write(`\r\n\x1b[33m[meccha exited with code ${exitCode}. Press Restart to start it again.]\x1b[0m\r\n`);
      return;
    }
  }
});

// ── Views and sidebar ──────────────────────────────────────────────────────

function switchView(view) {
  state.view = view === 'terminal' ? 'terminal' : 'chat';
  persist();
  $('chat-view').classList.toggle('hidden', state.view !== 'chat');
  $('terminal-view').classList.toggle('hidden', state.view !== 'terminal');
  $('tab-chat').classList.toggle('active', state.view === 'chat');
  $('tab-terminal').classList.toggle('active', state.view === 'terminal');
  const actions = $('top-actions');
  if (actions) actions.classList.toggle('hidden', state.view === 'terminal');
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
    item.append(icon, name);
    item.addEventListener('click', () => ensureWorkspace(ws.path));
    wsList.appendChild(item);
  }
  const list = $('chat-list');
  list.textContent = '';
  const chats = state.activeWorkspace ? chatsForWorkspace(state.activeWorkspace) : [];
  if (!chats.length) {
    const empty = document.createElement('div');
    empty.className = 'chat-empty-list';
    empty.textContent = 'No chats yet in this folder';
    list.appendChild(empty);
  }
  const activeId = state.activeWorkspace ? state.activeChat[state.activeWorkspace] : null;
  for (const chat of chats) {
    const item = document.createElement('div');
    item.className = `chat-item${chat.id === activeId ? ' active' : ''}`;
    item.title = chat.title;
    const dot = document.createElement('span');
    dot.className = 'chat-dot';
    const title = document.createElement('span');
    title.className = 'chat-title';
    title.textContent = chat.title || 'New chat';
    item.append(dot, title);
    item.addEventListener('click', () => openChat(chat.id));
    list.appendChild(item);
  }
}

function renderTopbar() {
  const path = state.activeWorkspace || '';
  $('ws-path').textContent = path;
  $('ws-path').title = path;
  $('permission-mode').value = state.permissionMode || 'acceptEdits';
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
  const input = $('input');
  const text = input.value;
  if (!text.trim()) return;
  input.value = '';
  autoGrow();
  sendChat(text);
}

function bindEvents() {
  $('tab-chat').addEventListener('click', () => switchView('chat'));
  $('tab-terminal').addEventListener('click', () => switchView('terminal'));
  $('new-chat').addEventListener('click', newChat);

  $('open-folder').addEventListener('click', async () => {
    const folder = await window.meccha.pickFolder();
    if (folder) ensureWorkspace(folder);
  });

  $('permission-mode').addEventListener('change', (ev) => {
    state.permissionMode = ev.target.value;
    persist();
  });

  const input = $('input');
  input.addEventListener('input', autoGrow);
  input.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      submitInput();
    }
  });
  $('send').addEventListener('click', submitInput);
  $('stop').addEventListener('click', abortChat);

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
  if (new URLSearchParams(location.search).has('playtest')) {
    try {
      localStorage.removeItem(STORE_KEY);
    } catch {}
    state = loadState();
  }
  bindEvents();
  try {
    appInfo = await window.meccha.info();
  } catch (err) {
    appInfo = { appVersion: '?', binary: 'meccha', binaryFound: false, pty: false, ptyError: String(err), home: '' };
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
}

// Hooks for the automated playtest (main.js --playtest): the same actions a
// person takes through the window.
window.__mecchaTest = {
  ensureWorkspace: (path) => ensureWorkspace(path),
  switchView: (view) => switchView(view),
  terminalText: () => activeTerminalText(),
  typeTerminal: (text) => {
    const entry = terms.get(activeWorkspace());
    if (entry && entry.id) window.meccha.termWrite(entry.id, text);
  },
  setPermissionMode: (mode) => {
    state.permissionMode = mode;
    $('permission-mode').value = mode;
    persist();
  },
  sendChat: (text) => sendChat(text),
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
  idle: () => pendingRequests.size === 0,
  chatCount: () => Object.keys(state.chats).length,
  currentSessionId: () => {
    const chat = activeChat(false);
    return chat ? chat.sessionId : null;
  },
};

init().catch((err) => {
  document.body.innerHTML = `<pre style="padding:24px;color:#fca5a5;white-space:pre-wrap">Desktop start failed: ${escapeHtml((err && err.stack) || err)}</pre>`;
});
