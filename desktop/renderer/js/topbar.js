// The title bar: what is on screen and in which folder, chat or terminal, and
// the activity panel. Everything between the controls drags the window.
import { state, currentChat, setView } from './state.js';
import { on } from './bus.js';
import { action, getAction, runAction } from './actions.js';
import { tryAction, canRun, chatMenu, folderMenu, folderOf, folderName, renameChat, renameFolder, editInPlace } from './chat-actions.js';
import { showMenu } from './ui/menu.js';
import { icon } from './ui/icon.js';
import { focusHome } from './ui/focus.js';
import { $, h } from './ui/dom.js';

let ui = null;
let panelOpen = false;
const git = new Map(); // folder path → { branch, changed }

const shownChat = () => (state.view === 'chat' ? currentChat() : null);

function setText(el, text) {
  if (el.textContent !== text) el.textContent = text;
}

function render() {
  const chat = shownChat();
  const path = state.activeWorkspace;
  const name = folderName(path);
  const info = git.get(path);
  // At home the folder and its branch stand under the message box.
  const home = state.view === 'chat' && !chat;
  const had = home && document.activeElement === ui.title;
  ui.title.classList.toggle('hidden', home);
  if (had) focusHome(); // its chat was deleted
  ui.context.classList.toggle('hidden', home);
  setText(ui.text, chat ? chat.title || 'New chat' : name);
  ui.title.setAttribute('aria-label', `${chat ? chat.title || 'New chat' : name}: menu`);
  ui.folder.classList.toggle('hidden', !chat);
  setText(ui.folderName, name);
  ui.branch.classList.toggle('hidden', !(info && info.branch));
  setText(ui.branchName, (info && info.branch) || '');
  const changed = (info && info.changed) || 0;
  const tip = `${path.replace(/([\\/])/g, '$1\u200b')}${changed ? `\n${changed} ${changed === 1 ? 'file' : 'files'} changed since the last commit` : ''}`;
  if (ui.context.dataset.tip !== tip) ui.context.dataset.tip = tip;
  for (const [view, tab] of Object.entries(ui.tabs)) {
    const selected = state.view === view;
    tab.setAttribute('aria-selected', String(selected));
    tab.tabIndex = selected ? 0 : -1;
  }
  ui.panel.setAttribute('aria-pressed', String(panelOpen));
  const known = getAction('panel.toggle');
  ui.panel.disabled = !!known && !canRun('panel.toggle');
}

let queued = 0;
const renderSoon = () => {
  if (queued) return;
  queued = requestAnimationFrame(() => {
    queued = 0;
    render();
  });
};

let gitTimer = null;
function readGit(ms = 150) {
  clearTimeout(gitTimer);
  gitTimer = setTimeout(async () => {
    const path = state.activeWorkspace;
    const res = await window.meccha.gitInfo({ cwd: path }).catch(() => null);
    git.set(path, res && res.ok && res.repo ? { branch: res.branch, changed: res.changed } : null);
    render();
  }, ms);
}

function rename() {
  const chat = shownChat();
  const ws = folderOf(state.activeWorkspace);
  if (!ui.title.isConnected || (!chat && !ws)) return;
  editInPlace(ui.title, chat ? chat.title : ws.name, (text) => (chat ? renameChat(chat.id, text) : renameFolder(ws, text)), (byKey) => {
    render();
    if (byKey) ui.title.focus();
  });
}

function openTitleMenu() {
  const chat = shownChat();
  const ws = folderOf(state.activeWorkspace);
  if (chat) showMenu(ui.title, chatMenu(chat, { rename }).map((item) => (item.keys ? { ...item, keys: null } : item)));
  else if (ws) showMenu(ui.title, folderMenu(ws, { rename }).map((item) => (item.keys ? { ...item, keys: null } : item)));
}

function openView(view, ev) {
  if (ev.detail) ev.currentTarget.blur(); // a click means the view, not the tab
  runAction(`view.${view}`);
}

function build() {
  const text = h('span.truncate', { dir: 'auto' });
  const title = h('button.topbar-title', { type: 'button', 'aria-haspopup': 'menu', onclick: openTitleMenu }, text, icon('chevron-down', 14));
  const folderLabel = h('span.truncate', { dir: 'auto' });
  const folder = h('span.topbar-fact', icon('folder', 14), folderLabel);
  const branchLabel = h('span.truncate');
  const branch = h('span.topbar-fact', icon('git-branch', 14), branchLabel);
  const context = h('div.topbar-context', folder, branch);
  const tab = (view, label, glyph, keys) => h('button', { type: 'button', role: 'tab', 'aria-label': label, dataset: { tip: label, keys }, onclick: (ev) => openView(view, ev) }, icon(glyph, 14), h('span', label));
  const tabs = { chat: tab('chat', 'Chat', 'message-square', 'mod+1'), terminal: tab('terminal', 'Terminal', 'square-terminal', 'mod+2') };
  const segmented = h('div.segmented', { role: 'tablist', 'aria-label': 'View' }, Object.values(tabs));
  segmented.addEventListener('keydown', (ev) => {
    if (ev.key !== 'ArrowLeft' && ev.key !== 'ArrowRight') return;
    ev.preventDefault();
    const next = state.view === 'chat' ? 'terminal' : 'chat';
    // The tab has the keyboard before the view hears of the change, and views
    // leave it there. (Not the action: that goes into the view.)
    tabs[next].focus();
    setView(next);
  });
  const panel = h('button.icon-btn', { type: 'button', 'aria-pressed': 'false', dataset: { tip: 'Activity', keys: 'mod+j' }, onclick: () => tryAction('panel.toggle') }, icon('panel-right'));
  $('topbar').append(
    h(
      'div.topbar-lead',
      h('button.icon-btn.topbar-open', { type: 'button', dataset: { tip: 'Show sidebar', keys: 'mod+b' }, onclick: () => runAction('sidebar.toggle') }, icon('panel-left')),
      h('button.icon-btn.topbar-open', { type: 'button', dataset: { tip: 'New chat', keys: 'mod+n' }, onclick: () => runAction('chat.new') }, icon('square-pen')),
      title,
      context
    ),
    segmented,
    panel
  );
  ui = { title, text, folder, folderName: folderLabel, branch, branchName: branchLabel, context, tabs, panel };
}

export function installTopbar() {
  build();
  action({ id: 'chat.rename', title: 'Rename chat', group: 'Chat', icon: 'pencil', when: () => !!shownChat(), run: rename });
  render();
  readGit(0);
  for (const name of ['chats', 'chat', 'view', 'workspace']) on(name, renderSoon);
  on('workspace', () => readGit());
  on('finished', () => readGit());
  on('panel', ({ open }) => {
    panelOpen = !!open;
    renderSoon();
  });
  window.addEventListener('focus', () => readGit());
  // A line under the bar only while something has scrolled beneath it.
  const bar = $('topbar');
  const mark = () => bar.classList.toggle('scrolled', state.view === 'chat' && (($('transcript').querySelector('.transcript-scroll') || {}).scrollTop || 0) > 0);
  // The part that scrolls is inside, and scroll events do not bubble.
  $('transcript').addEventListener('scroll', mark, { capture: true, passive: true });
  on('view', mark);
  on('chat', () => requestAnimationFrame(mark));
}
