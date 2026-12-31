// Meccha works beside the person, in a window of its own choice and with a
// cursor of its own. A calm line above the message box says where, and asks
// there when it needs the mouse they share.
import { currentChat } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { answer, stop } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { controlOf, controlWords, isMouseAsk } from '../activity.js';

export function createControlLine() {
  const where = h('strong');
  const what = h('span.control-what.truncate', { dir: 'auto' });
  let ask = null; // the one for the mouse

  const say = async (choice) => {
    const res = await answer(currentChat().id, ask.id, { choice });
    if (res && res.error) toast(res.error, { tone: 'error' });
  };
  const allow = h('button.btn.sm.control-allow', { type: 'button', onclick: () => say('allow') }, 'Allow');
  const later = h('button.btn.quiet.sm', { type: 'button', onclick: () => say('deny') }, 'Not now');
  const watch = h('button.btn.quiet.sm', { type: 'button', onclick: () => runAction('panel.show', 'screen', { wide: true }) }, 'Watch');
  const halt = h('button.btn.sm', { type: 'button', dataset: { tip: 'Esc in this window stops it too', tipSide: 'top' }, onclick: () => stop() }, icon('square', 11, 0), 'Stop');
  const el = h('div.control-line.hidden', { role: 'group', 'aria-label': 'What Meccha does on this computer' }, h('span.control-mark', icon('app-window', 16)), h('span.grow', { role: 'status' }, where, what), later, allow, watch, halt);

  const draw = () => {
    const chat = currentChat();
    const now = controlOf(chat);
    ask = ((chat && chat.asks) || []).find((a) => isMouseAsk(a) && !a.answering) || null;
    el.classList.toggle('hidden', !now && !ask);
    if (!now && !ask) return;
    const app = (ask && ask.app) || (now && now.app) || '';
    const words = [controlWords({ ...now, app, ask }), ask ? ask.reason || (app && `For ${app}`) || '' : now.wait ? app : now.what];
    // Said again only when it is something else.
    if (where.textContent !== words[0]) where.textContent = words[0];
    if (what.textContent !== words[1]) what.textContent = words[1];
    for (const b of [allow, later]) b.classList.toggle('hidden', !ask);
    watch.classList.toggle('hidden', !!ask);
    halt.disabled = !!now && now.wait === 'stop';
  };
  for (const name of ['message', 'busy', 'view', 'ask']) on(name, (it) => (it && it.chatId ? it.chatId : it) === (currentChat() || {}).id && draw());
  on('chat', draw);
  draw();
  return { el };
}
