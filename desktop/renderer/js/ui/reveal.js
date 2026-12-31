// A field that shows dots, and the button that shows what is typed in it.
import { h } from './dom.js';
import { icon } from './icon.js';

/** The button for `field`; `what` is what it shows: "the key". */
export function revealButton(field, what) {
  const button = h('button.icon-btn.sm', { type: 'button' });
  const draw = () => {
    const hidden = field.type === 'password';
    button.replaceChildren(icon(hidden ? 'eye' : 'eye-off'));
    button.dataset.tip = `${hidden ? 'Show' : 'Hide'} ${what}`;
  };
  button.addEventListener('click', () => {
    field.type = field.type === 'password' ? 'text' : 'password';
    draw();
  });
  draw();
  return button;
}
