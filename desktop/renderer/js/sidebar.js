import { state, chatsIn, openChat, currentChat } from './state.js';
import { on } from './bus.js';
import { runAction } from './actions.js';
import { $, h, clear } from './ui/dom.js';

function render() {
  const el = clear($('sidebar'));
  el.append(h('div.drag', { style: { height: '46px' } }), h('button.btn', { type: 'button', onclick: () => runAction('chat.new') }, 'New chat'));
  for (const ws of state.workspaces) {
    el.append(h('div.menu-label', ws.name));
    for (const chat of chatsIn(ws.path)) el.append(h('button.menu-item', { type: 'button', class: chat === currentChat() ? 'active' : '', onclick: () => openChat(chat.id) }, chat.title));
  }
}

export function installSidebar() {
  render();
  for (const name of ['chats', 'chat', 'busy', 'sessions']) on(name, render);
}
