// Starts the window: loads what was saved, then lets each part build itself.
import { foxesAway } from './fox.js';
import { state, appInfo, fitModesTo, loadState, currentChat, baseName, startNewChat, createChat } from './state.js';
import { on, emit } from './bus.js';
import { action, installShortcuts, runAction } from './actions.js';
import { h } from './ui/dom.js';
import { installTooltips } from './ui/tooltip.js';
import { installClipboardShortcuts } from './clipboard.js';
import { installTheme } from './theme.js';
import { installEngine, stop, isRunning, runningChats } from './chat/engine.js';
import { installTranscript } from './chat/transcript.js';
import { installFind } from './chat/find.js';
import { installSidebar } from './sidebar.js';
import { installTopbar } from './topbar.js';
import { installPalette } from './palette.js';
import { installHome } from './home.js';
import { installAutonomy } from './autonomy.js';
import { installComposer, focusComposer } from './composer.js';
import { installMade } from './made.js';
import { installPanel } from './panel.js';
import { installLook } from './look.js';
import { installLookView } from './look-view.js';
import { installForms } from './forms/form.js';
import { installSettings } from './settings.js';
import { installMemory } from './memory.js';
import { installOnboarding } from './onboarding.js';
import { installUpdates, checkForUpdates } from './updates.js';
import { lookAtRoom } from './kept-pictures.js';
import { installVoice, refreshMicrophones } from './voice.js';
import { installOwn } from './aloud/own.js';
import { installAloud } from './aloud.js';
import { installTalk } from './talk-view.js';
import { installNotify } from './notify.js';
import { catchUp, refreshSessions, refreshSessionsSoon } from './sessions.js';
import { installIncognito } from './incognito.js';
import { installTestHooks } from './testhooks.js';

function installCoreActions() {
  action({ id: 'chat.new', title: 'New chat', group: 'Chat', icon: 'square-pen', keys: 'mod+n', run: () => { startNewChat(); focusComposer(); } });
  action({ id: 'chat.incognito', title: 'New incognito chat', group: 'Chat', icon: 'hat-glasses', keys: 'mod+shift+p', run: () => { createChat({ incognito: true }); focusComposer(); } });
  action({ id: 'window.close', title: 'Close the window', group: 'App', icon: 'log-out', run: () => window.close() });
  action({ id: 'chat.stop', title: 'Stop the reply', group: 'Chat', icon: 'square', when: () => isRunning((currentChat() || {}).id), run: () => stop() });
}

let lastTitle = '';
function windowTitle() {
  const chat = currentChat();
  // Other programs can read the titles of windows.
  const title = `${(chat && (chat.incognito ? 'Incognito chat' : chat.title)) || baseName(state.activeWorkspace)} - Meccha`;
  if (title === lastTitle) return;
  lastTitle = title;
  window.meccha.setTitle(title).catch(() => {});
}

/** When the window shows what was built, or soon after where nobody looks at it. */
const drawn = () => new Promise((resolve) => {
  setTimeout(resolve, 1500);
  new PerformanceObserver((list) => list.getEntriesByName('first-contentful-paint').length && resolve()).observe({ type: 'paint', buffered: true });
});

async function init() {
  const query = new URLSearchParams(location.search);
  try {
    Object.assign(appInfo, await window.meccha.info());
  } catch {
    appInfo.binaryFound = false;
  }
  fitModesTo(appInfo);
  await loadState({ fresh: query.has('playtest') });

  installTheme();
  installTooltips();
  installClipboardShortcuts();
  installCoreActions();
  installEngine();
  installLook();
  installMade();
  installVoice();
  installOwn();
  installUpdates();
  installTopbar();
  installSidebar();
  installHome();
  installIncognito();
  installTranscript();
  installFind();
  installAutonomy();
  installComposer();
  installAloud();
  installTalk();
  installPanel();
  installLookView();
  installForms();
  installSettings();
  installMemory();
  installPalette();
  installOnboarding();
  installShortcuts();
  installNotify();
  installTestHooks();

  windowTitle();
  for (const name of ['chat', 'chats', 'workspace']) on(name, windowTitle);
  on('finished', refreshSessionsSoon);
  on('chat', () => catchUp());
  // Written by one of our own: read when its reply is there.
  window.meccha.onSessionsChanged?.(({ ids }) => {
    const ours = new Set(runningChats().map((id) => (state.chats[id] || {}).sessionId));
    if (ids.some((id) => !ours.has(id))) refreshSessions();
  });
  window.addEventListener('focus', () => refreshSessions());
  on('busy', () => window.meccha.setBusy({ running: runningChats().length }).catch(() => {}));
  window.meccha.onAccessibility?.((enabled) => {
    appInfo.accessibility = enabled;
  });
  window.meccha.onMenu(({ id }) => runAction(id));
  window.meccha.onWindowState(({ fullscreen, maximized, focused, away }) => {
    foxesAway(!!away);
    const root = document.documentElement;
    root.toggleAttribute('data-fullscreen', !!fullscreen);
    root.toggleAttribute('data-maximized', !!maximized);
    root.toggleAttribute('data-blurred', focused === false);
  });

  focusComposer();
  document.documentElement.dataset.ready = '';
  performance.mark('ready');
  // Each of these starts a program, which holds up the first picture.
  await drawn();
  window.meccha.drawn().catch(() => {});
  refreshSessions();
  refreshMicrophones();
  setTimeout(checkForUpdates, 1500);
  setTimeout(lookAtRoom, 20000);
}

init().catch((err) => {
  console.error(err);
  document.body.replaceChildren(
    h('div.selectable', { style: { padding: '56px 40px', maxWidth: '680px' } }, h('h2', 'Meccha could not start'), h('p', { style: { margin: '8px 0 16px' } }, 'Close Meccha and open it again. If this comes back, report the text below.'), h('pre', { style: { whiteSpace: 'pre-wrap' } }, String((err && err.stack) || err)))
  );
});
