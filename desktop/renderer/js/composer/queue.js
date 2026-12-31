// Messages on their way into the running work, and those that wait for its
// end, above the box.
import { state, currentChat, persist } from '../state.js';
import { on, emit } from '../bus.js';
import { interruptWith, isRunning, queued, send, sendQueued, unqueue } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { focusHome, keepFocus } from '../ui/focus.js';
import { toast } from '../ui/toast.js';
import { mentionParts } from './words.js';

/** createQueue({ edit(text, files) }) → { el, first() }: first ends the reply and sends the first one that waits. */
export function createQueue({ edit }) {
  const rows = h('ol.queue-rows');
  const say = h('span.grow');
  const next = h('button.btn.sm', { type: 'button', onclick: () => sendNext() }, 'Send now');
  const head = h('div.queue-head', say, next);
  const el = h('section.queue.hidden', { 'aria-label': 'Messages on their way' }, head, rows);

  const chat = () => currentChat() || {};
  const sendNext = () => {
    const { id } = chat();
    const [item] = queued(id);
    if (item) sendQueued(id, item.id); // with the commands it was allowed
    focusHome();
  };
  const back = (chatId, item, at) => {
    const target = state.chats[chatId];
    if (!target) return;
    if (isRunning(chatId)) return void send(item.text, { chatId, attachments: item.attachments, when: item.when, plain: true });
    item.sent = false;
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

  const jump = (chatId, itemId) => {
    interruptWith(chatId, itemId);
    focusHome();
  };
  const row = (chatId, item, running, at) => {
    // Into the work at its next step, or after it; nothing to say about one that lies still.
    const goes = !running ? '' : item.first ? 'Goes out as soon as this has stopped' : item.again ? 'After that' : item.sent === false ? '' : item.when === 'next' ? 'After this reply' : 'Goes in at the next step';
    const files = item.attachments || [];
    const text = item.text || files.map((f) => f.name).join(', ');
    return h(
      'li.queue-row',
      icon(goes && item.when === 'next' ? 'clock' : 'corner-down-left', 14),
      h('button.queue-text', { type: 'button', dir: 'auto', dataset: { focusKey: `text ${item.id}` }, 'aria-label': `Edit: ${text}`, onclick: () => { if (unqueue(chatId, item.id)) edit(item.text, files); } }, mentionParts(text).map((p) => (p.file ? h('bdi', { dir: 'ltr' }, p.text) : p.text))),
      item.text && files.length ? h('span.queue-files', icon('paperclip', 12), String(files.length)) : null,
      goes ? h('span.queue-goes', goes) : null,
      item.sent && goes && item.when === 'next' ? h('button.icon-btn.sm', { type: 'button', dataset: { focusKey: `now ${item.id}`, tip: 'Send into the running work', tipSide: 'top' }, onclick: () => sendQueued(chatId, item.id) }, icon('arrow-up', 14)) : null,
      h('button.icon-btn.sm', { type: 'button', dataset: { focusKey: `edit ${item.id}`, tip: 'Edit', tipSide: 'top' }, onclick: () => { if (unqueue(chatId, item.id)) edit(item.text, files); } }, icon('pencil', 14)),
      h('button.icon-btn.sm', { type: 'button', dataset: { focusKey: `remove ${item.id}`, tip: 'Remove', tipSide: 'top' }, onclick: () => remove(chatId, item) }, icon('x', 14)),
      // Last: the others come and go beside it, and it stays where the pointer goes.
      running && !item.first ? h('button.btn.sm.queue-jump', { type: 'button', dataset: { focusKey: `first ${item.id}`, tip: 'Ends what runs now. What is written stays.', ...(at === 0 ? { keys: 'mod+shift+enter' } : {}), tipSide: 'top' }, onclick: () => jump(chatId, item.id) }, 'Interrupt and send') : null
    );
  };

  const draw = () => {
    const { id } = chat();
    const list = queued(id);
    el.classList.toggle('hidden', !list.length);
    const waiting = isRunning(id);
    // While a reply runs they go out by themselves; after a stop they do not.
    head.classList.toggle('hidden', waiting);
    say.textContent = list.length === 1 ? 'Not sent: the last reply did not finish' : `${list.length} messages not sent: the last reply did not finish`;
    next.textContent = list.length === 1 ? 'Send now' : 'Send the first';
    // Removing one leaves the keyboard on the next, and after the last on the box.
    keepFocus(el, () => rows.replaceChildren(...list.map((item, i) => row(id, item, waiting, i))));
  };
  on('queue', (id) => id === chat().id && draw());
  on('busy', (id) => id === chat().id && draw());
  on('chat', draw);
  draw();
  const first = () => {
    const { id } = chat();
    const [item] = queued(id);
    if (item) jump(id, item.id);
  };
  return { el, first };
}
