// The terminal of a chat, a drawer from below: the whole interactive Meccha in
// a real PTY, on the same session. While it runs the session belongs to it;
// when it closes the conversation goes on with all that was said there.
import { state, appInfo, modeInfo, currentChat, prefs, setPref } from './state.js';
import { action, runAction } from './actions.js';
import { on, emit } from './bus.js';
import { isRunning } from './chat/engine.js';
import { refreshSessionsSoon } from './sessions.js';
import { $, h, append, clear } from './ui/dom.js';
import { focusHome } from './ui/focus.js';
import { icon } from './ui/icon.js';
import { IS_MAC, keysEl } from './ui/keys.js';
import { showMenu } from './ui/menu.js';
import { confirmDialog } from './ui/dialog.js';
import { modeItems, MODE_MENU_WIDTH } from './composer/pickers.js';
import { terminalTheme, findColours, MIN_CONTRAST } from './terminal-theme.js';

// key -> { key, chatId, ws, open, id, term, fit, search, webgl, el, mode, phase, ... }
// key: the chat's id, or the folder on its home page
// phase: '' (not started) | starting | running | exited | failed | busy (a reply is being written)
const terms = new Map();
const keyNow = () => (currentChat() || {}).id || `home:${state.activeWorkspace}`;
const active = () => terms.get(keyNow()) || null;
const isOpen = () => !!(active() && active().open);
const root = document.documentElement;
const token = (name) => getComputedStyle(root).getPropertyValue(name).trim();
const isDark = () => root.dataset.theme === 'dark';
// The place Find is at is a selection to xterm, without the keyboard's focus.
const theme = (entry) => ({
  ...terminalTheme(isDark(), token),
  ...(ui.find && ui.findFor === entry.key ? { selectionInactiveBackground: findColours(isDark()).activeMatchBackground } : {}),
});
// Rows a screen reader can walk through and hear cost time on every output, so
// they are there when one is running, or as the person chose ('on' or 'off').
const forReader = () => ({ on: true, off: false }[state.prefs.terminalScreenReader] ?? appInfo.accessibility === true);
const blinks = () => root.dataset.motion !== 'reduced';

let ui = null;
let windowsPty; // what xterm has to know about ConPTY to reflow lines right

// ── One terminal ─────────────────────────────────────────────────────────

const openLink = (_event, uri) => window.meccha.openExternal(uri);

function ensureTerminal() {
  const key = keyNow();
  if (!terms.has(key)) build(key, currentChat());
  return terms.get(key).ready;
}

function build(key, chat) {
  const entry = { key, chatId: chat ? chat.id : null, open: false, type: '', id: null, ws: chat ? chat.workspace : state.activeWorkspace, mode: null, phase: '', exitCode: 0, error: '', term: null, fit: null, search: null, webgl: null, el: null, lastOutput: 0, outputSince: 0, sent: '' };
  terms.set(key, entry);
  entry.ready = open(entry);
}

async function open(entry) {
  const size = state.prefs.terminalFontSize;
  // xterm measures the letters once: they have to be there before it does.
  await Promise.all(['400', '700'].map((weight) => document.fonts.load(`${weight} ${size}px 'JetBrains Mono Variable'`).catch(() => {})));

  const term = new window.Terminal({
    fontFamily: token('--mono'),
    fontSize: size,
    fontWeight: '400',
    fontWeightBold: '700',
    lineHeight: 1.2,
    cursorBlink: blinks(),
    cursorInactiveStyle: 'outline',
    allowProposedApi: true,
    scrollback: 20000,
    minimumContrastRatio: MIN_CONTRAST,
    rightClickSelectsWord: false,
    screenReaderMode: forReader(),
    windowsPty,
    linkHandler: { activate: openLink },
    theme: theme(entry),
  });
  entry.term = term;
  entry.el = h('div.term-instance.hidden');
  ui.host.append(entry.el);
  entry.fit = new window.FitAddon.FitAddon();
  term.loadAddon(entry.fit);
  // The rest is comfort: without it the terminal still works.
  try {
    term.loadAddon(new window.WebLinksAddon.WebLinksAddon(openLink));
    term.loadAddon(new window.Unicode11Addon.Unicode11Addon());
    term.unicode.activeVersion = '11';
    entry.search = new window.SearchAddon.SearchAddon();
    term.loadAddon(entry.search);
    entry.search.onDidChangeResults(({ resultIndex, resultCount }) => active() === entry && drawFound(resultIndex, resultCount));
  } catch (err) {
    console.info('A terminal addon is missing', err);
  }
  term.open(entry.el);
  term.textarea.setAttribute('aria-describedby', 'term-keys');
  term.attachCustomKeyEventHandler((ev) => onKey(entry, ev));
  term.onData((data) => {
    if (entry.id) window.meccha.termWrite(entry.id, data);
  });
  return entry;
}

/** What the terminal does itself with a key; everything else goes to the CLI. */
function onKey(entry, ev) {
  if (ev.type !== 'keydown') return true;
  const { term } = entry;
  const key = String(ev.key || '').toLowerCase();
  const ctrl = ev.ctrlKey && !ev.altKey && !ev.metaKey;
  const meta = ev.metaKey && !ev.altKey && !ev.ctrlKey && !ev.shiftKey;
  // Plain Ctrl+C copies when text is selected; without a selection it still
  // reaches the CLI as an interrupt. Ctrl+V pastes on Windows and Linux.
  const copy = key === 'c' && ((ctrl && ev.shiftKey) || meta || (!IS_MAC && ctrl && term.hasSelection()));
  const paste = key === 'v' && ((ctrl && ev.shiftKey) || meta || (!IS_MAC && ctrl));
  if (copy) {
    ev.preventDefault();
    copySelection(entry);
    return false;
  }
  if (paste) {
    ev.preventDefault();
    pasteInto(entry);
    return false;
  }
  if (entry.phase === 'exited') {
    if (key !== 'enter' || ev.ctrlKey || ev.altKey || ev.metaKey) return false;
    ev.preventDefault();
    restart(entry);
    return false;
  }
  // As in the message box: Shift+Enter is a new line (the CLI knows Alt+Enter).
  if (key === 'enter' && ev.shiftKey && !ev.ctrlKey && !ev.altKey && !ev.metaKey) {
    ev.preventDefault();
    if (entry.id) window.meccha.termWrite(entry.id, '\x1b\r');
    return false;
  }
  return true;
}

function copySelection({ term }) {
  const text = term.getSelection();
  if (text) window.meccha.clipboardWrite(text).catch(() => {});
}

function pasteInto({ term }) {
  window.meccha
    .clipboardRead()
    .then((text) => {
      if (text) term.paste(text);
    })
    .catch(() => {});
}

// Drawing on the graphics card is faster and joins box lines cleanly. The
// page has few such contexts, so only the terminal on screen holds one; where
// there is none, or it is lost, xterm draws with the page as before.
let webglWorks = null;

function useWebgl(entry, wanted) {
  if (!wanted) {
    if (entry.webgl) entry.webgl.dispose();
    entry.webgl = null;
    return;
  }
  if (entry.webgl || webglWorks === false) return;
  try {
    if (webglWorks === null) {
      const probe = document.createElement('canvas').getContext('webgl2', { failIfMajorPerformanceCaveat: true });
      webglWorks = !!probe && !!window.WebglAddon;
      const lose = probe && probe.getExtension('WEBGL_lose_context');
      if (lose) lose.loseContext();
      if (!webglWorks) return;
    }
    const addon = new window.WebglAddon.WebglAddon();
    addon.onContextLoss(() => {
      addon.dispose();
      if (entry.webgl === addon) entry.webgl = null;
      webglWorks = false;
    });
    entry.term.loadAddon(addon);
    entry.webgl = addon;
  } catch {
    webglWorks = false;
    entry.webgl = null;
  }
}

// ── Size ─────────────────────────────────────────────────────────────────

const ruler = document.createElement('canvas').getContext('2d');

/**
 * On the graphics card a cell is a whole number of pixels, rounded down,
 * which crowds the letters on an ordinary screen. Give the lost part back
 * when rounding up is nearer to the letter's own width.
 */
function space(entry) {
  const { options } = entry.term;
  let extra = 0;
  if (entry.webgl) {
    ruler.font = `${options.fontSize}px ${options.fontFamily}`;
    const width = ruler.measureText('W').width * window.devicePixelRatio;
    if (width % 1 >= 0.5) extra = 1 / window.devicePixelRatio;
  }
  if (options.letterSpacing !== extra) options.letterSpacing = extra;
}

/** Fit the grid to its room, and tell the CLI only when it really changed. */
function fit(entry) {
  if (!entry || !entry.term || !entry.el.offsetParent) return;
  let want;
  try {
    space(entry);
    want = entry.fit.proposeDimensions();
  } catch {}
  if (!want || !Number.isFinite(want.cols) || !Number.isFinite(want.rows)) return;
  // The main process keeps a PTY at least this large; both sides must agree.
  const cols = Math.max(20, want.cols);
  const rows = Math.max(5, want.rows);
  if (cols !== entry.term.cols || rows !== entry.term.rows) entry.term.resize(cols, rows);
  const sent = `${cols}x${rows}`;
  if (entry.id && entry.sent !== sent) {
    entry.sent = sent;
    window.meccha.termResize(entry.id, cols, rows);
  }
}

export function fitActiveTerminal() {
  fit(active());
}

// A window being dragged changes size every frame. Each new size makes the
// CLI draw everything again, so it hears of the size once the dragging rests.
let fitTimer = null;
function fitSoon() {
  clearTimeout(fitTimer);
  fitTimer = setTimeout(fitActiveTerminal, 70);
}

// ── Starting and ending ──────────────────────────────────────────────────

const early = new Map(); // output that came before we knew whose it is: id -> [data]
let starting = 0;

async function start(entry, { fresh = false, stop = false } = {}) {
  await entry.ready;
  if (entry.id || entry.phase === 'starting') return entry;
  entry.phase = 'starting';
  entry.error = '';
  if (active() === entry) showTerminalFor(entry.key);
  draw();
  await new Promise((resolve) => requestAnimationFrame(resolve));
  if (fresh) entry.term.reset();
  fit(entry);
  starting += 1;
  let res;
  try {
    const chat = state.chats[entry.chatId];
    res = await window.meccha.termCreate({
      chat: entry.chatId,
      sessionId: (chat && chat.sessionId) || null,
      cwd: entry.ws,
      ...(stop ? { stop: true } : {}),
      cols: entry.term.cols || 100,
      rows: entry.term.rows || 30,
      permissionMode: state.permissionMode,
    });
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  starting -= 1;
  if (res && res.busy) {
    entry.phase = 'busy'; // it starts by itself when the reply is done
    draw();
    return entry;
  }
  if (!res || res.error || !res.id) {
    entry.phase = 'failed';
    entry.error = String((res && res.error) || 'The program gave no reason.');
    draw();
    return entry;
  }
  entry.id = res.id;
  entry.mode = res.mode || state.permissionMode;
  entry.sent = `${entry.term.cols}x${entry.term.rows}`;
  entry.phase = 'running';
  entry.waitingSince = Date.now();
  entry.lastOutput = 0;
  for (const event of early.get(res.id) || []) event(entry);
  if (!starting) early.clear();
  if (!entry.open) {
    // Closed again while it started.
    end(entry);
    return entry;
  }
  setTimeout(draw, 400); // says "Starting" only when it takes a moment
  draw();
  fit(entry); // the window may have changed meanwhile
  return entry;
}

const byId = (id) => [...terms.values()].find((entry) => entry.id === id);

/** Run now, or once termCreate has told us which terminal `id` is. */
function forTerminal(id, run) {
  const entry = byId(id);
  if (entry) run(entry);
  else if (starting) early.set(id, [...(early.get(id) || []), run]);
}

function onOutput(entry, data) {
  const now = Date.now();
  if (now - entry.lastOutput > 1000) entry.outputSince = now;
  const first = !entry.lastOutput;
  entry.lastOutput = now;
  entry.term.write(data);
  if (first) draw();
  if (entry.type) typeWhenReady(entry);
}

/** A command the person asked to see here: typed once the CLI has drawn itself. */
function typeWhenReady(entry) {
  clearTimeout(entry.typing);
  entry.typing = setTimeout(() => {
    if (entry.id && entry.type) window.meccha.termWrite(entry.id, `${entry.type}\r`);
    entry.type = '';
  }, 350);
}

function onExit(entry, exitCode) {
  entry.id = null;
  entry.mode = null;
  entry.phase = 'exited';
  entry.exitCode = Number(exitCode) || 0;
  // What the CLI switched on (hidden cursor, mouse, pasted-text marks) goes off.
  entry.term.write('\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25l\x1b[0m');
  draw();
  if (active() === entry) requestAnimationFrame(() => { fit(entry); entry.term.scrollToBottom(); });
}

/** The CLI has been writing without a pause: it is in the middle of something. */
const isWorking = (entry) => !!entry.id && Date.now() - entry.lastOutput < 1200 && entry.lastOutput - entry.outputSince > 2500;

async function restart(entry) {
  if (!entry || entry.phase === 'starting') return;
  if (entry.id) {
    const old = entry.id;
    entry.id = null; // its last words and its end are no longer of interest
    entry.mode = null;
    entry.phase = '';
    window.meccha.termKill(old);
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  await start(entry, { fresh: true });
  if (active() === entry && entry.open) entry.term.focus();
}

export async function restartTerminal() {
  const entry = active();
  if (!entry) return;
  if (isWorking(entry)) {
    const yes = await confirmDialog({
      title: 'Restart while Meccha is working?',
      body: 'What it is doing now stops. The chat is saved: type /resume to go on with it.',
      confirm: 'Restart',
    });
    if (!yes) return;
  }
  await restart(entry);
}

function showTerminalFor(wanted) {
  for (const [key, entry] of terms) {
    if (!entry.el) continue;
    const shown = key === wanted;
    entry.el.classList.toggle('hidden', !shown);
    useWebgl(entry, shown);
  }
}

/** Open the drawer for the chat on screen; `line` is typed there when it is ready. */
export async function activateTerminal(line = '') {
  const entry = await ensureTerminal();
  if (entry.key !== keyNow()) return;
  if (ui.find && ui.findFor !== entry.key) closeFind(false);
  // In a narrow window the panel lies over it.
  if ($('stage').inert) emit('panel', { open: false });
  entry.open = true;
  entry.type = line;
  place();
  if (entry.id && line) typeWhenReady(entry);
  // One that ended or failed waits for the person, with its last words on screen.
  if (!entry.phase || entry.phase === 'busy' || line) await start(entry, { fresh: entry.phase === 'exited' });
  if (entry.key !== keyNow() || !entry.open) return;
  if (entry.term) entry.term.options.screenReaderMode = forReader();
  showTerminalFor(entry.key);
  draw();
  requestAnimationFrame(() => {
    fit(entry);
    if (entry.open && !document.querySelector('dialog[open]')) focusTerminal(entry);
  });
}

/** The process ends, the session goes back to the conversation. */
function end(entry) {
  const { id } = entry;
  Object.assign(entry, { id: null, mode: null, phase: '', type: '' });
  if (id) window.meccha.termKill(id);
  if (id && !entry.chatId) refreshSessionsSoon(entry.ws); // it stands in the list now
}

/**
 * Close the drawer. What the CLI is in the middle of goes on out of sight, and
 * the message box says where the chat is; `now` ends that too, after a question.
 */
async function close({ now = false } = {}) {
  const entry = active();
  if (!entry) return;
  if (isWorking(entry) && now) {
    const yes = await confirmDialog({ title: 'Stop the work in the terminal?', body: 'What it is doing now stops. All that was said so far stays in this chat.', confirm: 'Stop and go on here' });
    if (!yes) return;
  }
  const had = $('terminal-drawer').contains(document.activeElement);
  if (ui.find) closeFind(false);
  if (now || !isWorking(entry)) end(entry);
  entry.open = false;
  place();
  draw();
  if (had || document.activeElement === document.body) focusHome();
}

/** The drawer is there for a chat that has it open, and the message box gives way to it. */
function place() {
  const entry = active();
  const open = isOpen();
  const drawer = $('terminal-drawer');
  if (drawer.classList.contains('hidden') === open) {
    drawer.classList.toggle('hidden', !open);
    emit('drawer', open);
  }
  $('stage').classList.toggle('in-terminal', open && !!entry.chatId && ['starting', 'running'].includes(entry.phase));
}

function focusTerminal(entry) {
  if (entry.phase === 'failed') ui.failed.querySelector('button').focus();
  else if (entry.phase === 'busy') ui.busy.querySelector('button').focus();
  else entry.term.focus();
}

/** A deleted chat, a folder taken out of the list: the terminal ends too, unless it comes back (Undo). */
function tidy() {
  const kept = (entry) => (entry.chatId ? !!state.chats[entry.chatId] : state.workspaces.some((w) => w.path === entry.ws));
  for (const [key, entry] of terms) {
    if (kept(entry)) continue;
    setTimeout(() => {
      if (terms.get(key) !== entry || !entry.term || kept(entry)) return;
      terms.delete(key);
      if (entry.id) window.meccha.termKill(entry.id);
      entry.term.dispose();
      entry.el.remove();
    }, 20000);
  }
}

export function activeTerminalText() {
  const entry = active();
  if (!entry || !entry.term) return '';
  const buf = entry.term.buffer.active;
  let out = '';
  for (let i = 0; i < buf.length; i += 1) {
    const line = buf.getLine(i);
    if (line) out += `${line.translateToString(true)}\n`;
  }
  return out;
}

export function typeInTerminal(text) {
  const entry = active();
  if (entry && entry.id) window.meccha.termWrite(entry.id, text);
}

/** Speak into the CLI: ctrl+t when voice is set up there, else /voice, which sets it up. */
export async function terminalVoice() {
  const entry = active();
  if (!entry || !entry.id) return;
  entry.term.focus();
  let status = null;
  try {
    status = await window.meccha.voiceStatus();
  } catch {}
  if (entry.id) window.meccha.termWrite(entry.id, status && status.ready && status.on ? '\x14' : '/voice\r');
}

// ── The bar, and what is said when nothing runs ──────────────────────────

function draw() {
  if (!ui) return;
  place();
  const entry = active();
  const phase = entry ? entry.phase : '';
  const running = phase === 'running';
  const wanted = modeInfo(state.permissionMode);
  const used = modeInfo((running && entry.mode) || state.permissionMode);

  clear(ui.mode).append(icon(used.icon, 14), h('span', used.label), icon('chevron-down', 12));
  ui.mode.classList.toggle('warn', !!used.warn);
  const stale = running && used.value !== wanted.value;
  ui.stale.classList.toggle('hidden', !stale);
  if (stale) ui.stale.textContent = `Restart to use ${wanted.label}`;
  for (const button of [ui.voice, ui.search]) button.disabled = button === ui.voice ? !running : !entry || !entry.term || phase === 'failed';
  ui.restart.disabled = phase === 'starting';

  const slow = running && !entry.lastOutput && Date.now() - entry.waitingSince >= 380;
  ui.waiting.classList.toggle('hidden', !slow);

  const exited = phase === 'exited';
  if (exited) ui.endedText.textContent = entry.exitCode ? `Meccha ended unexpectedly (code ${entry.exitCode}).` : 'Meccha has ended.';
  ui.ended.classList.toggle('hidden', !exited);

  const failed = phase === 'failed';
  if (failed) drawFailure(entry);
  ui.failed.classList.toggle('hidden', !failed);
  const busy = phase === 'busy';
  ui.busy.classList.toggle('hidden', !busy);
  ui.host.classList.toggle('hidden', failed || busy);
}

function drawFailure(entry) {
  if (ui.failedFor === entry.error) return;
  ui.failedFor = entry.error;
  const missing = /ENOENT|not found|cannot find|no such file/i.test(entry.error);
  const noPty = !appInfo.pty || /pty/i.test(entry.error);
  const moved = /no longer there/i.test(entry.error);
  const why = moved
    ? 'This folder was moved, renamed or deleted, or its drive is not connected. Open the folder where it is now.'
    : missing
      ? 'The Meccha program is not where the app expects it. Installing the app again puts it back.'
      : noPty
        ? 'The part of the app that runs terminals did not load. Installing the app again usually repairs it.'
        : 'The Meccha program is there, but this system did not let it start.';
  append(clear(ui.failed), [
    h('h2', 'The terminal could not start'),
    h('p.selectable', missing || moved ? why : `${why} The conversation works without it.`),
    h(
      'div.term-failed-actions',
      h('button.btn', { type: 'button', onclick: () => restart(entry) }, icon('rotate-cw'), 'Try again'),
      h('button.btn.quiet', { type: 'button', onclick: () => close() }, 'Close')
    ),
    h(
      'details',
      h('summary', icon('chevron-right', 14), 'Details'),
      h('dl.selectable', h('dt', 'Reason'), h('dd', entry.error), h('dt', 'Program'), h('dd', appInfo.binary || 'meccha'), h('dt', 'Folder'), h('dd', entry.ws)),
      h('p.selectable', 'To use another copy of Meccha, put its path in the environment variable MECCHA_BIN and start the app again.')
    ),
  ]);
}

function pickMode() {
  const entry = active();
  const running = entry && entry.phase === 'running';
  showMenu(
    ui.mode,
    [
      { heading: running ? 'Permissions, from the next start' : 'Permissions' },
      ...modeItems(),
    ],
    { width: MODE_MENU_WIDTH }
  );
}

function openMenu(ev) {
  ev.preventDefault();
  const entry = active();
  if (!entry || !entry.term) return;
  const { term } = entry;
  term.focus(); // where the keyboard goes back to when the menu closes
  const mod = IS_MAC ? 'mod' : 'ctrl+shift';
  showMenu({ x: ev.clientX, y: ev.clientY }, [
    { label: 'Copy', icon: 'copy', keys: `${mod}+c`, disabled: !term.hasSelection(), run: () => copySelection(entry) },
    { label: 'Paste', icon: 'clipboard-paste', keys: `${mod}+v`, disabled: !entry.id, run: () => pasteInto(entry) },
    { label: 'Select all', icon: 'text-select', run: () => term.selectAll() },
    { separator: true },
    { label: 'Find', icon: 'search', keys: 'mod+f', run: () => runAction('terminal.find') },
    { label: 'Clear', icon: 'x', run: () => clearTerminal(entry) },
  ]);
}

/** Forget what scrolled away, and let the CLI draw its screen afresh (ctrl+l). */
function clearTerminal(entry) {
  if (entry.id) {
    entry.term.write('\x1b[3J');
    window.meccha.termWrite(entry.id, '\x0c');
  } else entry.term.clear();
}

// ── Find ─────────────────────────────────────────────────────────────────

function openFind() {
  const entry = active();
  if (!entry || !entry.search || entry.phase === 'failed') return;
  if (!ui.find) {
    const field = h('input.field', { type: 'search', placeholder: 'Find', 'aria-label': 'Find in the terminal', spellcheck: 'false' });
    const button = (name, tip, keys, run) => h('button.icon-btn.sm', { type: 'button', 'data-tip': tip, 'data-keys': keys, onclick: run }, icon(name));
    const total = h('span.term-found.tnum', { 'aria-live': 'polite' });
    ui.find = h(
      'div.term-find',
      { role: 'search' },
      field,
      total,
      button('chevron-up', 'Previous', 'shift+enter', () => look(-1)),
      button('chevron-down', 'Next', 'enter', () => look(1)),
      button('x', 'Close', 'escape', () => closeFind())
    );
    ui.findField = field;
    ui.found = total;
    field.addEventListener('input', () => look(0));
    ui.find.addEventListener('keydown', (ev) => {
      if (ev.key === 'Escape') closeFind();
      else if (ev.key === 'Enter' && ev.target === field && !ev.isComposing) look(ev.shiftKey ? -1 : 1);
      else return;
      ev.preventDefault();
      ev.stopPropagation();
    });
    ui.stage.append(ui.find);
  }
  ui.findFor = entry.key;
  entry.term.options.theme = theme(entry);
  const selected = entry.term.getSelection();
  if (selected && !selected.includes('\n')) ui.findField.value = selected;
  ui.findField.focus();
  ui.findField.select();
  if (ui.findField.value) look(0);
}

/** 0 while typing (stay at this match if it still fits), 1 the next, -1 the one before. */
function look(step) {
  const entry = active();
  if (!entry || !entry.search) return;
  const words = ui.findField.value;
  if (!words) {
    entry.search.clearDecorations();
    entry.term.clearSelection();
    drawFound(-1, null);
    return;
  }
  const options = { decorations: findColours(isDark()), incremental: step === 0 };
  if (step < 0) entry.search.findPrevious(words, options);
  else entry.search.findNext(words, options);
}

function drawFound(index, count) {
  if (!ui.find) return;
  const none = count === 0;
  ui.found.textContent = count === null ? '' : none ? 'No results' : index < 0 ? `${count}${count >= 1000 ? '+' : ''} found` : `${index + 1} of ${count}`;
  if (none) ui.findField.setAttribute('aria-invalid', 'true');
  else ui.findField.removeAttribute('aria-invalid');
}

function closeFind(refocus = true) {
  if (!ui.find) return;
  const entry = terms.get(ui.findFor);
  ui.find.remove();
  ui.find = null;
  if (entry && entry.search) {
    entry.search.clearDecorations();
    entry.term.options.theme = theme(entry);
  }
  if (refocus && entry && entry.term) entry.term.focus();
}

// ── Install ──────────────────────────────────────────────────────────────

async function readWindowsVersion() {
  if (IS_MAC || appInfo.platform !== 'win32') return;
  windowsPty = { backend: 'conpty', buildNumber: 22000 };
  try {
    const { platformVersion } = await navigator.userAgentData.getHighEntropyValues(['platformVersion']);
    if (parseInt(platformVersion, 10) < 13) windowsPty = { backend: 'conpty', buildNumber: 19045 }; // Windows 10
  } catch {}
}

// ── Height ───────────────────────────────────────────────────────────────

const MIN_HEIGHT = 150;
const HEIGHT = 340;
const KEYS = 'ctrl+backquote';
/** Some of the conversation always stays in sight. */
const clampHeight = (px) => Math.round(Math.max(MIN_HEIGHT, Math.min(Number(px) || HEIGHT, $('stage').clientHeight - 110)));

function setHeight(px = prefs().drawerHeight) {
  root.style.setProperty('--drawer', `${Number(px) || HEIGHT}px`);
  ui.handle.setAttribute('aria-valuenow', String(clampHeight(px)));
}

function installHandle() {
  const { handle } = ui;
  let from = null;
  let height = 0;
  handle.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    from = { y: ev.clientY, height: $('terminal-drawer').offsetHeight };
    height = from.height;
    handle.setPointerCapture(ev.pointerId);
    handle.classList.add('dragging');
    ev.preventDefault();
  });
  handle.addEventListener('pointermove', (ev) => {
    if (!from) return;
    height = clampHeight(from.height + from.y - ev.clientY);
    setHeight(height);
  });
  const done = () => {
    if (!from) return;
    from = null;
    handle.classList.remove('dragging');
    setPref('drawerHeight', height);
  };
  handle.addEventListener('pointerup', done);
  handle.addEventListener('pointercancel', done);
  handle.addEventListener('dblclick', () => setPref('drawerHeight', HEIGHT));
  handle.addEventListener('keydown', (ev) => {
    const step = { ArrowUp: 24, ArrowDown: -24 }[ev.key];
    if (!step) return;
    ev.preventDefault();
    setPref('drawerHeight', clampHeight($('terminal-drawer').offsetHeight + step));
  });
  setHeight();
}

export function installTerminal() {
  readWindowsVersion();
  const button = (label, run, kind = '') => h('button.btn', { type: 'button', class: kind, onclick: run }, label);
  const tool = (name, tip, run, keys) => h('button.icon-btn.sm', { type: 'button', 'data-tip': tip, 'data-keys': keys || null, onclick: run }, icon(name));
  ui = {
    mode: h('button.chip', { id: 'term-mode', type: 'button', 'aria-haspopup': 'menu', 'data-tip': 'What Meccha may do here', onclick: pickMode }),
    stale: h('button.btn.sm.hidden', { type: 'button', onclick: restartTerminal }),
    voice: tool('mic', 'Speak', terminalVoice),
    search: tool('search', 'Find', () => runAction('terminal.find'), 'mod+f'),
    restart: tool('rotate-cw', 'Restart', restartTerminal),
    host: h('div.terminal-host', { id: 'terminal-host' }),
    waiting: h('div.term-waiting.hidden', { role: 'status' }, 'Starting Meccha…'),
    endedText: h('span.grow'),
    failed: h('div.terminal-error.hidden', { id: 'terminal-error', role: 'alert' }),
    busy: h(
      'div.terminal-error.hidden',
      { role: 'status' },
      h('h2', 'Meccha is still writing here'),
      h('p', 'The terminal takes over this chat with all that was said. It opens when the reply is done.'),
      h('div.term-failed-actions', button('Stop the reply and open now', () => start(active(), { stop: true }).then(() => activateTerminal())), button('Close', () => close(), 'quiet'))
    ),
    find: null,
  };
  ui.ended = h('div.term-ended.hidden', { role: 'status' }, h('div.notice', ui.endedText, h('button.btn.sm', { type: 'button', onclick: () => restart(active()) }, 'Start again', keysEl('enter'))));
  ui.stage = h('div.term-stage', ui.host, ui.waiting, ui.failed, ui.busy);
  // Tab and the other keys belong to the CLI, so how to get out is said to those who cannot see it.
  const keys = h('p.sr-only', { id: 'term-keys' }, `Every key goes to Meccha, Tab too. Control and the key left of 1 closes the terminal and goes back to the conversation.`);
  ui.handle = h('div.drawer-handle', { role: 'separator', tabindex: '0', 'aria-orientation': 'horizontal', 'aria-label': 'Height of the terminal', 'aria-valuemin': MIN_HEIGHT });
  const shut = h('button.icon-btn.sm', { type: 'button', 'data-tip': 'Close and go on here', 'data-keys': KEYS, onclick: () => close() }, icon('x'));
  $('terminal-drawer').append(
    h('div.drawer-inner', ui.handle, h('div.term-bar', { role: 'toolbar', 'aria-label': 'Terminal' }, h('h2', 'Terminal'), ui.mode, ui.stale, h('span.term-gap'), ui.voice, ui.search, ui.restart, shut), ui.stage, ui.ended, keys)
  );
  installHandle();

  // The right button opens our menu; a CLI that follows the mouse need not hear of it.
  ui.host.addEventListener('mousedown', (ev) => ev.button === 2 && ev.stopPropagation(), true);
  ui.host.addEventListener('contextmenu', openMenu);

  action({ id: 'terminal.toggle', title: 'Show or hide the terminal of this chat', group: 'View', icon: 'square-terminal', keys: KEYS, inTerminal: true, run: () => (isOpen() ? close() : activateTerminal()) });
  action({ id: 'terminal.show', title: 'Show the terminal', group: 'Terminal', hidden: true, run: (line) => activateTerminal(typeof line === 'string' ? line : '') });
  action({ id: 'terminal.close', title: 'Close the terminal', group: 'Terminal', hidden: true, when: () => !!active(), run: () => close({ now: true }) });
  action({ id: 'terminal.find', title: 'Find in the terminal', group: 'Terminal', icon: 'search', keys: 'mod+f', inTerminal: true, when: () => isOpen() && $('terminal-drawer').contains(document.activeElement), run: openFind });
  action({ id: 'terminal.restart', title: 'Restart the terminal', group: 'Terminal', icon: 'rotate-cw', when: isOpen, run: restartTerminal });

  window.meccha.onTermData(({ id, data }) => forTerminal(id, (entry) => onOutput(entry, data)));
  window.meccha.onTermExit(({ id, exitCode }) => forTerminal(id, (entry) => onExit(entry, exitCode)));
  new ResizeObserver(() => isOpen() && fitSoon()).observe(ui.host);

  on('chat', () => {
    if (ui.find && ui.findFor !== keyNow()) closeFind(false);
    showTerminalFor(keyNow());
    draw();
    if (isOpen()) requestAnimationFrame(fitActiveTerminal);
  });
  // The reply is done: the terminal that waited for it opens.
  on('busy', (chatId) => {
    const entry = terms.get(chatId);
    if (entry && entry.open && entry.phase === 'busy' && !isRunning(chatId)) start(entry).then(() => active() === entry && activateTerminal());
  });
  on('chats', tidy);
  on('mode', draw);
  on('theme', () => {
    for (const entry of terms.values()) if (entry.term) entry.term.options.theme = theme(entry);
    if (ui.find && ui.findField.value) look(0);
  });
  on('prefs', ({ key, value }) => {
    if (key === 'terminalFontSize') {
      for (const { term } of terms.values()) if (term) term.options.fontSize = value;
      fitActiveTerminal();
    } else if (key === 'drawerHeight') setHeight(value);
    else if (key === 'motion') {
      for (const { term } of terms.values()) if (term) term.options.cursorBlink = blinks();
    } else if (key === 'terminalScreenReader') {
      for (const { term } of terms.values()) if (term) term.options.screenReaderMode = forReader();
    }
  });
  draw();
}
