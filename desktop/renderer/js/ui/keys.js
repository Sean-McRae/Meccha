// Keyboard shortcuts written once ("mod+shift+m") and shown the way each
// system writes them.
import { h } from './dom.js';

export const IS_MAC = /Mac/i.test(navigator.platform || navigator.userAgent || '');

const MAC = { mod: '⌘', shift: '⇧', alt: '⌥', ctrl: '⌃', enter: '↩', escape: 'esc', up: '↑', down: '↓', backspace: '⌫' };
const PC = { mod: 'Ctrl', shift: 'Shift', alt: 'Alt', ctrl: 'Ctrl', enter: 'Enter', escape: 'Esc', up: '↑', down: '↓', backspace: 'Backspace' };

export function keyParts(keys) {
  return keys.split('+').map((k) => (IS_MAC ? MAC : PC)[k] || (k === 'comma' ? ',' : k === 'slash' ? '/' : k.length === 1 ? k.toUpperCase() : k));
}

export function keysEl(keys) {
  return h('span.keys', keyParts(keys).map((k) => h('span.kbd', k)));
}

/** Does this keydown match "mod+shift+m"? */
export function matches(ev, keys) {
  const parts = keys.split('+');
  const key = parts[parts.length - 1];
  const mod = IS_MAC ? ev.metaKey : ev.ctrlKey;
  if (parts.includes('mod') !== mod) return false;
  if (parts.includes('shift') !== ev.shiftKey) return false;
  if (parts.includes('alt') !== ev.altKey) return false;
  const pressed = String(ev.key || '').toLowerCase();
  const code = String(ev.code || '');
  if (key === 'comma') return pressed === ',';
  if (key === 'slash') return pressed === '/' || code === 'Slash';
  if (key === 'up') return pressed === 'arrowup';
  if (key === 'down') return pressed === 'arrowdown';
  if (/^\d$/.test(key)) return code === `Digit${key}`;
  if (/^[a-z]$/.test(key)) return pressed === key || code === `Key${key.toUpperCase()}`;
  return pressed === key;
}
