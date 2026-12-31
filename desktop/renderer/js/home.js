import { on } from './bus.js';
import { currentChat } from './state.js';
import { $, h } from './ui/dom.js';

export function installHome() {
  $('home').append(h('h1', 'What should we work on?'));
  const show = () => $('home').classList.toggle('hidden', !!currentChat());
  show();
  on('chat', show);
}
