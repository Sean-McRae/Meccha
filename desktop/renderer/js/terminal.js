// The Terminal view: the real interactive CLI in a real PTY, one per folder.
import { state, appInfo, modeInfo } from './state.js';
import { on } from './bus.js';
import { $, h, escapeHtml } from './ui/dom.js';
import { IS_MAC } from './ui/keys.js';

const terms = new Map(); // folder path -> { id, term, fit, el, ws, mode }
const activeWorkspace = () => state.activeWorkspace;

function showTerminalError(text) {
  const node = $('terminal-error');
  node.innerHTML = text;
  node.classList.remove('hidden');
}

const hideTerminalError = () => $('terminal-error').classList.add('hidden');

async function ensureTerminal(ws) {
  let entry = terms.get(ws);
  if (entry) return entry;
  const host = $('terminal-host');
  const el = document.createElement('div');
  el.className = 'term-instance hidden';
  host.appendChild(el);
  const term = new window.Terminal({
    fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--mono'),
    fontSize: state.prefs.terminalFontSize,
    lineHeight: 1.25,
    cursorBlink: true,
    allowProposedApi: true,
    scrollback: 20000,
    theme: terminalTheme(),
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

export function fitActiveTerminal() {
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
  const applied = modeInfo(entry.mode || 'default').label;
  const wanted = modeInfo(state.permissionMode).label;
  el.textContent = applied === wanted ? applied : `${applied}. Restart to use ${wanted}`;
  el.classList.toggle('warn', applied !== wanted);
}

export async function startTerminal(ws, restart) {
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
    const binary = escapeHtml(appInfo.binary || 'meccha');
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

export async function activateTerminal() {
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

export function activeTerminalText() {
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

function terminalTheme() {
  const css = getComputedStyle(document.documentElement);
  const v = (name) => css.getPropertyValue(name).trim();
  const dark = document.documentElement.dataset.theme === 'dark';
  const ansi = dark
    ? { black: '#1c1e1f', red: '#f0897e', green: '#6cc791', yellow: '#e3b25c', blue: '#8ebdec', magenta: '#cfa3e4', cyan: '#62cdbd', white: '#d5dad9', brightBlack: '#8d9594', brightRed: '#f7aaa1', brightGreen: '#93dbb0', brightYellow: '#efcb87', brightBlue: '#b0d2f4', brightMagenta: '#dfc1ee', brightCyan: '#8fdfd2', brightWhite: '#ffffff' }
    : { black: '#1b2020', red: '#bb3228', green: '#1f7f4c', yellow: '#925d05', blue: '#1f61a8', magenta: '#8b3fa0', cyan: '#0c7a6f', white: '#6a7271', brightBlack: '#6a7271', brightRed: '#d0483d', brightGreen: '#2b9159', brightYellow: '#a86d0a', brightBlue: '#2f76c2', brightMagenta: '#9f54b4', brightCyan: '#128a7e', brightWhite: '#1b2020' };
  return { background: v('--term-bg'), foreground: v('--term-text'), cursor: v('--accent'), cursorAccent: v('--term-bg'), selectionBackground: dark ? '#36575a' : '#c3e2de', ...ansi };
}

/** Speak into the CLI: ctrl+t when voice is set up there, else /voice, which sets it up. */
export async function terminalVoice() {
  const entry = terms.get(activeWorkspace());
  if (!entry || !entry.id) return;
  entry.term.focus();
  let status = null;
  try {
    status = await window.meccha.voiceStatus();
  } catch {}
  window.meccha.termWrite(entry.id, status && status.ready && status.on ? '\x14' : '/voice\r');
}

export async function restartTerminal() {
  const ws = activeWorkspace();
  const entry = terms.get(ws);
  if (entry && entry.id) {
    window.meccha.termKill(entry.id);
    entry.id = null;
    entry.mode = null;
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  hideTerminalError();
  await startTerminal(ws, true);
}

export function typeInTerminal(text) {
  const entry = terms.get(activeWorkspace());
  if (entry && entry.id) window.meccha.termWrite(entry.id, text);
}

export function installTerminal() {
  $('terminal-view').append(
    h('div.term-bar', h('span', { id: 'term-mode' }), h('button.btn.quiet.sm', { type: 'button', onclick: restartTerminal }, 'Restart')),
    h('div.terminal-host', { id: 'terminal-host' }),
    h('div.terminal-error.hidden', { id: 'terminal-error' })
  );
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
  new ResizeObserver(() => {
    if (state.view === 'terminal') fitActiveTerminal();
  }).observe($('terminal-host'));
  on('view', (view) => view === 'terminal' && activateTerminal());
  on('workspace', () => state.view === 'terminal' && activateTerminal());
  on('mode', updateTerminalModeHint);
  on('theme', () => {
    for (const { term } of terms.values()) term.options.theme = terminalTheme();
  });
  on('prefs', ({ key, value }) => {
    if (key !== 'terminalFontSize') return;
    for (const { term } of terms.values()) term.options.fontSize = value;
    fitActiveTerminal();
  });
}
