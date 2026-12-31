// Where the keyboard goes when the thing it was on is drawn again or gone.
import { getAction, runAction } from '../actions.js';

const CAN = 'button:not(:disabled), a[href], input:not(:disabled), textarea:not(:disabled), select:not(:disabled), summary, [tabindex]:not([tabindex="-1"])';
const visible = (el) => !!el.getClientRects().length && getComputedStyle(el).visibility !== 'hidden' && !el.closest('[inert]');
const nameOf = (el) => el.dataset.focusKey || el.id || el.getAttribute('aria-label') || el.textContent.trim();

export const focusables = (root) => [...root.querySelectorAll(CAN)].filter(visible);

const isLost = () => !document.activeElement || document.activeElement === document.body;

/** The message box, where typing makes sense when nothing better is left. */
export function focusHome() {
  if (getAction('composer.focus')) runAction('composer.focus');
}

/**
 * Run `redraw` and, if that took the focus away, give it back: to the control
 * of the same name (data-focus-key, id, label), else to the one that now
 * stands in its place, else to `fallback` (an element or a function; the
 * message box when there is none). Returns what redraw returned; a promise is
 * waited for.
 */
export function keepFocus(root, redraw, fallback = focusHome) {
  const had = root.contains(document.activeElement) ? document.activeElement : null;
  const at = had ? focusables(root).indexOf(had) : -1;
  const name = had ? nameOf(had) : '';
  const back = (value) => {
    if (!had || !isLost()) return value;
    const now = root.isConnected ? focusables(root) : [];
    const next = now.find((el) => name && nameOf(el) === name) || now[Math.min(at, now.length - 1)];
    if (next) next.focus({ preventScroll: true });
    else if (typeof fallback === 'function') fallback();
    else if (fallback && fallback.isConnected) fallback.focus({ preventScroll: true });
    return value;
  };
  const result = redraw();
  return result && typeof result.then === 'function' ? result.then(back) : back(result);
}
