// While Meccha moves the mouse and types on this computer, a calm line above
// the message box says so, and stops it.
import { currentChat } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { stop } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { controlOf } from '../activity.js';

export function createControlLine() {
  const what = h('span.control-what.truncate', { dir: 'auto' });
  const el = h(
    'div.control-line.hidden',
    { role: 'status' },
    h('span.control-mark', icon('monitor', 16)),
    h('span.grow', h('strong', 'Meccha is using your computer'), what),
    h('button.btn.quiet.sm', { type: 'button', onclick: () => runAction('panel.show', 'screen', { wide: true }) }, 'Watch'),
    h('button.btn.sm', { type: 'button', onclick: () => stop() }, icon('square', 11, 0), 'Stop')
  );
  const draw = () => {
    const now = controlOf(currentChat());
    el.classList.toggle('hidden', !now);
    const words = (now && now.what) || '';
    if (what.textContent !== words) what.textContent = words;
  };
  for (const name of ['message', 'busy', 'view']) on(name, (it) => (it && it.chatId ? it.chatId : it) === (currentChat() || {}).id && draw());
  on('chat', draw);
  draw();
  return { el };
}
