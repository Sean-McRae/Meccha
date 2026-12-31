import { state, currentChat, setView, baseName } from './state.js';
import { on } from './bus.js';
import { $, h, clear } from './ui/dom.js';

function render() {
  const chat = currentChat();
  clear($('topbar')).append(
    h('strong', (chat && chat.title) || baseName(state.activeWorkspace)),
    h('div.segmented', ['chat', 'terminal'].map((v) => h('button', { type: 'button', role: 'tab', 'aria-selected': String(state.view === v), onclick: () => setView(v) }, v === 'chat' ? 'Chat' : 'Terminal')))
  );
}

export function installTopbar() {
  render();
  for (const name of ['chats', 'chat', 'view', 'workspace']) on(name, render);
}
