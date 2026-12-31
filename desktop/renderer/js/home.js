// The page of a folder before there is a chat: a greeting, the message box in
// the middle (composer.js, the same one a chat has), and ways to begin.
import { state, appInfo, currentChat, chatsIn, baseName, shortPath, startNewChat, openChat } from './state.js';
import { on } from './bus.js';
import { getAction, runAction } from './actions.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu } from './ui/menu.js';
import { sittingFox } from './fox.js';
import { voice } from './voice.js';
import { isRunning } from './chat/engine.js';
import { carryDraft, fillComposer, focusComposer } from './composer.js';
import { shortTime } from './chat-list.js';
import { firstName, greeting, startingPoints } from './composer/words.js';

const git = new Map(); // folder -> the last answer, so nothing flickers on the way back

export function installHome() {
  const title = h('h1');
  const fox = sittingFox();
  $('home').append(h('div.home-mark', fox.el), title);

  const folder = h('button.chip.folder-chip', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', onclick: () => pickFolder() });
  const starts = h('div.home-starts');
  const recent = h('div.home-recent');
  // The rest stands under the message box, which lies between the two.
  const below = h('div', { id: 'home-below' }, folder, starts, recent);
  $('composer').after(below);

  const path = () => state.activeWorkspace;

  // What is written here goes along to the folder that is opened.
  const openFolder = () => {
    const from = path();
    const off = on('workspace', (to) => !state.activeChat[to] && carryDraft(to, from));
    Promise.resolve(runAction('folder.open')).finally(off);
  };

  const pickFolder = () =>
    showMenu(
      folder,
      [
        { heading: 'Work in' },
        ...state.workspaces.map((w) => ({
          label: w.name || baseName(w.path),
          detail: shortPath(w.path) === '~' ? 'Your home folder' : shortPath(w.path),
          icon: 'folder',
          checked: w.path === path(),
          run: () => {
            if (w.path !== path()) {
              carryDraft(w.path);
              startNewChat(w.path);
            }
            focusComposer();
          },
        })),
        { separator: true },
        { label: 'Open folder', icon: 'folder-open', keys: (getAction('folder.open') || {}).keys, run: openFolder },
      ],
      { width: 300, search: state.workspaces.length > 9 ? 'Find a folder' : undefined }
    );

  // Drawn only when something changed: a click that brings the window to the
  // front must not find its button replaced under it.
  let drawnFolder = '';
  const drawFolder = () => {
    const info = git.get(path());
    const name = (state.workspaces.find((w) => w.path === path()) || {}).name || baseName(path());
    const now = JSON.stringify([path(), name, info && info.branch]);
    if (now === drawnFolder) return;
    drawnFolder = now;
    folder.setAttribute('aria-label', `Folder: ${name}. Choose another one`);
    folder.dataset.tip = shortPath(path());
    folder.replaceChildren(
      icon('folder', 14),
      h('span', name),
      ...(info && info.repo && info.branch ? [h('span.folder-branch', icon('git-branch', 12), h('span', info.branch))] : []),
      icon('chevron-down', 12)
    );
  };

  let drawnStarts = '';
  const drawStarts = () => {
    // The first time, wait for git: what fits depends on it.
    if (!git.has(path())) return void starts.classList.add('waiting');
    starts.classList.remove('waiting');
    const points = startingPoints({ path: path(), home: appInfo.home, git: git.get(path()) });
    const now = points.map((p) => p.label).join('|');
    if (now === drawnStarts) return;
    drawnStarts = now;
    starts.replaceChildren(...points.map((p) => h('button.btn.sm', { type: 'button', onclick: () => (p.action ? runAction(p.action) : fillComposer(p.text)) }, icon(p.icon, 14), p.label)));
  };

  let drawnRecent = '';
  const drawRecent = () => {
    if (currentChat()) return;
    const chats = chatsIn(path()).filter((c) => c.messages.length).slice(0, 3);
    const now = JSON.stringify(chats.map((c) => [c.id, c.title, c.unread, isRunning(c.id), shortTime(c.updatedAt)]));
    if (now === drawnRecent) return;
    drawnRecent = now;
    recent.classList.toggle('hidden', !chats.length);
    if (!chats.length) return void recent.replaceChildren();
    recent.replaceChildren(
      h('h2', 'Recent in this folder'),
      ...chats.map((c) =>
        h(
          'button.recent-row',
          { type: 'button', onclick: () => openChat(c.id) },
          icon('message-square', 14),
          h('span.truncate', c.title),
          h('span.recent-when.tnum', isRunning(c.id) ? 'Working' : c.unread ? h('span.recent-new', 'New reply') : shortTime(c.updatedAt))
        )
      )
    );
  };

  const draw = () => {
    title.textContent = greeting(new Date(), firstName(appInfo.userName));
    drawFolder();
    drawStarts();
    drawRecent();
  };

  const readGit = async () => {
    const at = path();
    let info = null;
    try {
      info = await window.meccha.gitInfo({ cwd: at });
    } catch {}
    git.set(at, info && info.ok ? info : { repo: false });
    if (at !== path() || currentChat()) return;
    drawFolder();
    drawStarts();
  };

  let here = false;
  const show = () => {
    const home = !currentChat();
    const came = home && !here;
    here = home;
    $('home').classList.toggle('hidden', !home);
    below.classList.toggle('hidden', !home);
    if (!home) return;
    if (came) fox.comes();
    draw();
    readGit();
  };
  show();
  $('composer').addEventListener('input', () => here && fox.reads());
  on('voice', () => here && fox.listens(voice.active));
  on('chat', show);
  on('chats', () => !currentChat() && (drawFolder(), drawRecent()));
  window.addEventListener('focus', () => !currentChat() && (draw(), readGit()));
}
