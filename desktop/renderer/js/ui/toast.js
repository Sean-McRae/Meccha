// Short messages in the corner: something finished or failed elsewhere. What
// belongs to a control is said beside that control instead.
import { h, $ } from './dom.js';
import { icon } from './icon.js';
import { keysEl, keyParts } from './keys.js';
import { say, topLayer } from './say.js';
import { focusables, focusHome, keepFocus } from './focus.js';
import { action as register } from '../actions.js';

const MOST = 3;
const UNDO = 'mod+z';
const shown = []; // oldest first

/** The toasts lie in the dialog on top: outside it they are dim and dead. */
export function hostToasts() {
  const host = $('toasts');
  const layer = host && topLayer();
  if (!host || host.parentElement === layer) return host;
  for (const t of shown) t.el.style.animation = 'none';
  layer.append(host);
  // Moving them ends hover and focus without a word.
  for (const t of shown) {
    t.hover = t.focus = false;
    wait(t);
  }
  return host;
}

function wait(t) {
  clearTimeout(t.timer);
  if (t.hover || t.focus) return;
  t.timer = setTimeout(() => {
    shown.splice(shown.indexOf(t), 1);
    t.el.inert = true;
    t.el.classList.add('leaving');
    setTimeout(() => t.el.remove(), 200);
  }, t.ms);
}

/** Take a toast away now and put the focus back to where it came from. */
function drop(t) {
  if (!shown.includes(t)) return;
  shown.splice(shown.indexOf(t), 1);
  clearTimeout(t.timer);
  keepFocus(
    t.el,
    () => t.el.remove(),
    () => {
      const layer = topLayer();
      const from = t.from && t.from.isConnected && layer.contains(t.from) && t.from.getClientRects().length ? t.from : layer !== document.body && focusables(layer)[0];
      if (from) from.focus({ preventScroll: true });
      else focusHome();
    }
  );
}

function act(t) {
  // The focus goes back first: what runs may take it somewhere better.
  drop(t);
  t.action.run();
  if (t.undo) say('Undone');
}

/**
 * toast('Copied'), toast('Could not save', { tone: 'error', action: { label, run } })
 * An action called "Undo" also answers to Ctrl+Z while the toast is there.
 */
export function toast(text, { tone = '', action = null, ms } = {}) {
  const host = text && hostToasts();
  if (!host) return;
  const undo = !!action && action.label === 'Undo';
  // The same news twice is one toast. Two things to undo stay two.
  if (!undo) for (const old of shown.filter((o) => o.text === text)) drop(old);
  const t = { text, action, undo, ms: ms || (tone === 'error' || action ? 7000 : 3200), hover: false, focus: false, from: null, timer: null };
  t.el = h(
    'div.toast',
    {
      class: tone,
      onpointerenter: () => { t.hover = true; wait(t); },
      onpointerleave: () => { t.hover = false; wait(t); },
      onfocusin: (ev) => {
        if (ev.relatedTarget && !host.contains(ev.relatedTarget)) t.from = ev.relatedTarget;
        else if (ev.relatedTarget) t.from = (shown.find((o) => o.el.contains(ev.relatedTarget)) || t).from;
        t.focus = true;
        wait(t);
      },
      onfocusout: (ev) => {
        if (t.el.contains(ev.relatedTarget)) return;
        t.focus = false;
        wait(t);
      },
    },
    tone === 'error' ? icon('circle-alert') : tone === 'ok' ? icon('circle-check') : null,
    h('span.selectable', text),
    action ? h('button.btn.sm', { type: 'button', 'aria-label': action.label, 'aria-keyshortcuts': undo ? 'Control+Z Meta+Z' : null, onclick: () => act(t) }, action.label, undo ? keysEl(UNDO) : null) : null
  );
  host.append(t.el);
  shown.push(t);
  while (shown.length > MOST) drop(shown.find((o) => !o.hover && !o.focus) || shown[0]);
  wait(t);
  say(undo ? `${text}. ${keyParts(UNDO).join(' ')} to undo.` : text);
}

const inText = (el) => !!el && (el.isContentEditable || el.matches('textarea, input:not([type="checkbox"], [type="radio"], [type="range"], [type="button"])'));
const newestUndo = () => shown.findLast((t) => t.undo);

export function installToasts() {
  const host = $('toasts');
  host.setAttribute('role', 'region');
  host.setAttribute('aria-label', 'Messages');
  register({
    id: 'toast.undo',
    title: 'Undo what the message says',
    group: 'App',
    keys: UNDO,
    hidden: true,
    inDialog: true,
    when: () => !!newestUndo() && !inText(document.activeElement),
    run: () => act(newestUndo()),
  });
}
