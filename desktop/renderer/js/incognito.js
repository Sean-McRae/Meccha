// What an incognito chat is, in the words it is opened with. They stand where
// the conversation will, until it begins.
import { currentChat } from './state.js';
import { on } from './bus.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';

export function installIncognito() {
  const start = h(
    'div.hidden',
    { id: 'incognito-start' },
    icon('hat-glasses', 44, 1.5),
    h('h1', 'Incognito chat'),
    h('p', 'Close it, or Meccha, and nothing of it is kept: no history, no memory, no screenshots, no logins. Your earlier chats and Meccha’s memory are not used here.'),
    h('p.quiet', 'Files Meccha makes in your folders stay. The model you use receives your messages as always.')
  );
  $('composer').before(start);
  const show = () => {
    const chat = currentChat();
    start.classList.toggle('hidden', !(chat && chat.incognito && !chat.messages.length));
  };
  show();
  for (const name of ['chat', 'chats', 'message']) on(name, show);
}
