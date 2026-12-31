import { currentChat } from '../state.js';
import { on } from '../bus.js';
import { $, h, clear } from '../ui/dom.js';
import { renderMarkdown } from './markdown.js';

function render() {
  const chat = currentChat();
  const el = clear($('transcript'));
  el.classList.toggle('hidden', !chat);
  for (const msg of (chat && chat.messages) || []) {
    if (msg.role === 'user') el.append(h('p.selectable', msg.text));
    else for (const b of msg.blocks) el.append(b.type === 'text' ? renderMarkdown(b.text) : h('p', `${b.type} ${b.name || ''} ${b.summary || ''}`));
  }
}

export function installTranscript() {
  render();
  on('chat', render);
  on('message', render);
}
