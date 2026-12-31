// Starts the window: loads what was saved, then lets each part build itself.
import { state, appInfo, fitModesTo, loadState, currentChat, baseName, startNewChat, setView } from './state.js';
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
import { installComposer, focusComposer } from './composer.js';
import { installPanel } from './panel.js';
import { installTerminal } from './terminal.js';
import { installSettings } from './settings.js';
import { installOnboarding } from './onboarding.js';
import { installUpdates, checkForUpdates } from './updates.js';
import { installVoice, refreshMicrophones } from './voice.js';
import { installNotify } from './notify.js';
import { refreshSessions, refreshSessionsSoon } from './sessions.js';
import { installTestHooks } from './testhooks.js';

function installCoreActions() {
  action({ id: 'chat.new', title: 'New chat', group: 'Chat', icon: 'square-pen', keys: 'mod+n', inTerminal: true, run: () => { startNewChat(); focusComposer(); } });
  action({ id: 'chat.stop', title: 'Stop the reply', group: 'Chat', icon: 'square', when: () => state.view === 'chat' && isRunning((currentChat() || {}).id), run: () => stop() });
  action({ id: 'view.chat', title: 'Show Chat', group: 'View', icon: 'message-square', keys: 'mod+1', inTerminal: true, run: () => { setView('chat'); focusComposer(); } });
  action({ id: 'view.terminal', title: 'Show Terminal', group: 'View', icon: 'square-terminal', keys: 'mod+2', inTerminal: true, run: () => setView('terminal') });
}

function showView() {
  document.getElementById('chat-view').classList.toggle('hidden', state.view !== 'chat');
  document.getElementById('terminal-view').classList.toggle('hidden', state.view !== 'terminal');
}

let lastTitle = '';
function windowTitle() {
  const chat = currentChat();
  const title = `${(chat && chat.title) || baseName(state.activeWorkspace)} - Meccha`;
  if (title === lastTitle) return;
  lastTitle = title;
  window.meccha.setTitle(title).catch(() => {});
}

async function init() {
  const query = new URLSearchParams(location.search);
  try {
    Object.assign(appInfo, await window.meccha.info());
  } catch (err) {
    Object.assign(appInfo, { binaryFound: false, pty: false, ptyError: String(err) });
  }
  fitModesTo(appInfo);
  await loadState({ fresh: query.has('playtest') });

  installTheme();
  installTooltips();
  installClipboardShortcuts();
  installCoreActions();
  installEngine();
  installVoice();
  installUpdates();
  installTopbar();
  installSidebar();
  installHome();
  installTranscript();
  installFind();
  installComposer();
  installPanel();
  installTerminal();
  installSettings();
  installPalette();
  installOnboarding();
  installShortcuts();
  installNotify();
  installTestHooks();

  showView();
  windowTitle();
  on('view', showView);
  for (const name of ['chat', 'chats', 'workspace']) on(name, windowTitle);
  on('workspace', (path) => refreshSessions(path));
  on('finished', ({ chatId }) => refreshSessionsSoon((state.chats[chatId] || {}).workspace));
  on('busy', () => window.meccha.setBusy({ running: runningChats().length }).catch(() => {}));
  window.meccha.onAccessibility?.((enabled) => {
    appInfo.accessibility = enabled;
    emit('prefs', { key: 'terminalScreenReader', value: state.prefs.terminalScreenReader });
  });
  window.meccha.onMenu(({ id }) => runAction(id));
  window.meccha.onWindowState(({ fullscreen, maximized, focused }) => {
    const root = document.documentElement;
    root.toggleAttribute('data-fullscreen', !!fullscreen);
    root.toggleAttribute('data-maximized', !!maximized);
    root.toggleAttribute('data-blurred', focused === false);
  });

  if (state.view === 'terminal') emit('view', 'terminal');
  else focusComposer();
  refreshSessions();
  refreshMicrophones();
  setTimeout(checkForUpdates, 1500);
  document.documentElement.dataset.ready = '';
}

init().catch((err) => {
  console.error(err);
  document.body.replaceChildren(
    h('div.selectable', { style: { padding: '56px 40px', maxWidth: '680px' } }, h('h2', 'Meccha could not start'), h('p', { style: { margin: '8px 0 16px' } }, 'Close Meccha and open it again. If this comes back, report the text below.'), h('pre', { style: { whiteSpace: 'pre-wrap' } }, String((err && err.stack) || err)))
  );
});
