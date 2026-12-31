import { send, stop, isRunning } from './chat/engine.js';
import { currentChat } from './state.js';
import { on } from './bus.js';
import { $, h } from './ui/dom.js';

export function focusComposer() {
  $('input').focus();
}

/** Put words in the message box (suggestions, "send again", undo of a queue). */
export function fillComposer(text) {
  $('input').value = text;
  focusComposer();
}

export function installComposer() {
  const input = h('textarea.field', { id: 'input', rows: '2', placeholder: 'Message Meccha' });
  const button = h('button.btn.primary', { type: 'button' });
  const submit = () => {
    const text = input.value;
    if (!text.trim()) return;
    input.value = '';
    send(text);
  };
  const draw = () => {
    button.textContent = isRunning((currentChat() || {}).id) ? 'Stop' : 'Send';
  };
  button.addEventListener('click', () => (isRunning((currentChat() || {}).id) ? stop() : submit()));
  input.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Enter' || ev.shiftKey || ev.isComposing) return;
    ev.preventDefault();
    submit();
  });
  $('composer').append(input, button);
  draw();
  on('busy', draw);
  on('chat', draw);
}
