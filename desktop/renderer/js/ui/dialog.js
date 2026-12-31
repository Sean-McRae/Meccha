// Dialogs in the window's own style.
import { h } from './dom.js';
import { icon } from './icon.js';
import { closeMenu } from './menu.js';
import { liveRegion } from './say.js';
import { hostToasts } from './toast.js';

let count = 0;

/** Nobody should press a yes under words that go on without being told so. */
function tellMore(el, body) {
  el.append(h('div.dialog-more', { 'aria-hidden': 'true' }, icon('chevron-down', 12), 'More below'));
  const look = () => {
    const hidden = body.scrollHeight - body.clientHeight;
    el.classList.toggle('more', hidden > 2);
    el.classList.toggle('end', body.scrollTop >= hidden - 2);
  };
  body.addEventListener('scroll', look, { passive: true });
  const seen = new ResizeObserver(() => requestAnimationFrame(look));
  for (const part of [body, ...body.children]) seen.observe(part);
}

/** Whether one lies over the page. One that fades out no longer does: Esc is meant for what is below it. */
export const dialogIsOpen = () => !!document.querySelector('dialog[open]:not(.leaving)');

/**
 * openDialog({ title, body, className, actions, onClose }) → the <dialog>.
 * `body` is a node, a string or an array of them. An action is
 * { label, kind: 'primary' | 'danger' | '', value, autofocus, run }; `run`
 * returning false keeps the dialog open. Closing gives onClose(value).
 */
export function openDialog({ title, body, className = '', actions = [], onClose, label } = {}) {
  // First, so that the focus is back on the menu's button when it is noted here.
  closeMenu();
  const el = h('dialog.dialog', { class: className, 'aria-label': label || title || null });
  const returnFocus = document.activeElement;
  let result;
  const close = (value) => {
    result = value;
    el.close();
  };
  if (title) el.append(h('div.dialog-head', h('h2', title)));
  if (body != null) {
    const paragraphs = [body].flat().map((part) => (typeof part === 'string' ? h('p.selectable', { id: `dialog-text-${(count += 1)}` }, part) : part));
    const words = paragraphs.filter((p, i) => typeof [body].flat()[i] === 'string').map((p) => p.id);
    if (words.length) el.setAttribute('aria-describedby', words.join(' '));
    const text = h('div.dialog-body', paragraphs);
    el.append(text);
    if (actions.length) tellMore(el, text);
  }
  if (actions.length) {
    el.append(
      h(
        'div.dialog-foot',
        actions.map((action) =>
          h(
            'button.btn',
            {
              type: 'button',
              class: action.kind === 'danger' ? 'danger solid' : action.kind || '',
              autofocus: !!action.autofocus,
              onclick: async () => {
                if (action.run && (await action.run()) === false) return;
                close(action.value);
              },
            },
            action.label
          )
        )
      )
    );
  }
  el.append(liveRegion());
  el.addEventListener('close', () => {
    hostToasts();
    el.remove();
    if (returnFocus && document.contains(returnFocus) && returnFocus.focus) returnFocus.focus();
    if (onClose) onClose(result);
  });
  // A press that starts and ends on the backdrop closes; dragging a text
  // selection out of a field does not.
  let downOnBackdrop = false;
  el.addEventListener('pointerdown', (ev) => {
    downOnBackdrop = ev.target === el;
  });
  el.addEventListener('click', (ev) => {
    if (ev.target === el && downOnBackdrop) close();
  });
  document.body.append(el);
  el.showModal();
  hostToasts();
  el.closeWith = close;
  return el;
}

/**
 * Ask before something that cannot be undone. Resolves to true or false.
 * `careful`: Enter alone does not do it.
 */
export function confirmDialog({ title, body, confirm = 'OK', cancel = 'Cancel', danger = false, careful = false } = {}) {
  return new Promise((resolve) => {
    openDialog({
      title,
      body,
      actions: [
        { label: cancel, value: false, autofocus: careful },
        { label: confirm, value: true, kind: danger ? 'danger' : 'primary', autofocus: !careful },
      ],
      onClose: (value) => resolve(value === true),
    });
  });
}

/** Ask for one line of text. Resolves to the text, or null. */
export function promptDialog({ title, value = '', placeholder = '', confirm = 'Save', label } = {}) {
  return new Promise((resolve) => {
    const field = h('input.field', { type: 'text', placeholder, spellcheck: 'false', 'aria-label': label || title });
    field.value = value;
    const el = openDialog({
      title,
      body: h('div', { style: { padding: '8px 0 4px' } }, field),
      actions: [
        { label: 'Cancel', value: null },
        { label: confirm, kind: 'primary', run: () => { el.closeWith(field.value.trim() || null); return false; } },
      ],
      onClose: (v) => resolve(v == null ? null : v),
    });
    field.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter' && !ev.isComposing) {
        ev.preventDefault();
        el.closeWith(field.value.trim() || null);
      }
    });
    field.focus();
    field.select();
  });
}
