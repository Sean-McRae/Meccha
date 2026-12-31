// Messages that wait for the reply that is being written, above the box.
import { state, currentChat, persist } from '../state.js';
import { on, emit } from '../bus.js';
import { isRunning, queued, send, unqueue } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';

/** createQueue({ edit(text, files) }) → { el } */
export function createQueue({ edit }) {
  const rows = h('ol.queue-rows');
  const say = h('span.grow');
  const next = h('button.btn.sm', { type: 'button', onclick: () => sendNext() }, 'Send now');
  const head = h('div.queue-head', say, next);
  const el = h('section.queue.hidden', { 'aria-label': 'Messages that wait' }, head, rows);

  const chat = () => currentChat() || {};
  const sendNext = () => {
    const { id } = chat();
    const item = queued(id)[0] && unqueue(id, queued(id)[0].id);
    if (item) send(item.text, { chatId: id, attachments: item.attachments || [] });
  };
  const back = (chatId, item, at) => {
    const target = state.chats[chatId];
    if (!target) return;
    const list = [...(target.queue || [])];
    list.splice(at, 0, item);
    target.queue = list;
    persist();
    emit('queue', chatId);
  };
  const remove = (chatId, item) => {
    const at = queued(chatId).findIndex((q) => q.id === item.id);
    if (unqueue(chatId, item.id)) toast('Message removed', { action: { label: 'Undo', run: () => back(chatId, item, at) } });
  };

  const row = (chatId, item) => {
    const files = item.attachments || [];
    const text = item.text || files.map((f) => f.name).join(', ');
    return h(
      'li.queue-row',
      icon('corner-down-left', 14),
      h('button.queue-text', { type: 'button', 'aria-label': `Edit: ${text}`, onclick: () => { if (unqueue(chatId, item.id)) edit(item.text, files); } }, text),
      item.text && files.length ? h('span.queue-files', icon('paperclip', 12), String(files.length)) : null,
      h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Edit', tipSide: 'top' }, onclick: () => { if (unqueue(chatId, item.id)) edit(item.text, files); } }, icon('pencil', 14)),
      h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Remove', tipSide: 'top' }, onclick: () => remove(chatId, item) }, icon('x', 14))
    );
  };

  const draw = () => {
    const { id } = chat();
    const list = queued(id);
    el.classList.toggle('hidden', !list.length);
    if (!list.length) return void rows.replaceChildren();
    const waiting = isRunning(id);
    // While a reply runs they go out by themselves; after a stop they do not.
    head.classList.toggle('hidden', waiting);
    say.textContent = list.length === 1 ? 'Not sent: the last reply did not finish' : `${list.length} messages not sent: the last reply did not finish`;
    next.textContent = list.length === 1 ? 'Send now' : 'Send the first';
    rows.replaceChildren(...list.map((item) => row(id, item)));
  };
  on('queue', (id) => id === chat().id && draw());
  on('busy', (id) => id === chat().id && draw());
  on('chat', draw);
  draw();
  return { el };
}
