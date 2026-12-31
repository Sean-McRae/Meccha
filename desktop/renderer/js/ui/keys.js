// Keyboard shortcuts written once ("mod+shift+m") and shown the way each
// system writes them.
import { h } from './dom.js';

export const IS_MAC = /Mac/i.test(navigator.platform || navigator.userAgent || '');

const MAC = { mod: '⌘', shift: '⇧', alt: '⌥', ctrl: '⌃', enter: '↩', escape: 'esc', up: '↑', down: '↓', backspace: '⌫' };
const PC = { mod: 'Ctrl', shift: 'Shift', alt: 'Alt', ctrl: 'Ctrl', enter: 'Enter', escape: 'Esc', up: '↑', down: '↓', backspace: 'Backspace' };

export function keyParts(keys) {
  return keys.split('+').map((k) => (IS_MAC ? MAC : PC)[k] || (k === 'comma' ? ',' : k === 'slash' ? '/' : k === 'backquote' ? '`' : k.length === 1 ? k.toUpperCase() : k));
}

export function keysEl(keys) {
  return h('span.keys', keyParts(keys).map((k) => h('span.kbd', k)));
}

/**
 * Does this keydown match "mod+shift+m"? The letter that was typed counts, not
 * where its key lies: Colemak and Dvorak move them. Only alphabets that have no
 * such letter (Cyrillic, Greek, Hebrew, …) go by the key's place.
 */
export function matches(ev, keys) {
  const parts = keys.split('+');
  const key = parts[parts.length - 1];
  const mod = IS_MAC ? ev.metaKey : ev.ctrlKey;
  // "ctrl" is Control on every system, "mod" is Command on a Mac.
  if (IS_MAC && parts.includes('ctrl') !== ev.ctrlKey && (parts.includes('ctrl') || ev.ctrlKey)) return false;
  if ((parts.includes('mod') || (!IS_MAC && parts.includes('ctrl'))) !== mod) return false;
  if (parts.includes('shift') !== ev.shiftKey) return false;
  if (parts.includes('alt') !== ev.altKey) return false;
  const pressed = String(ev.key || '').toLowerCase();
  const code = String(ev.code || '');
  const foreign = /^[^\x00-\x7f]$/u.test(pressed);
  if (key === 'comma') return pressed === ',' || (foreign && code === 'Comma');
  // On many layouts "/" needs Shift; the key beside the right Shift will do.
  if (key === 'slash') return pressed === '/' || (code === 'Slash' && !/^[a-z]$/.test(pressed));
  // The key left of 1, whatever sign the layout gives it.
  if (key === 'backquote') return code === 'Backquote' || pressed === '`';
  if (key === 'up') return pressed === 'arrowup';
  if (key === 'down') return pressed === 'arrowdown';
  if (/^\d$/.test(key)) return code === `Digit${key}`;
  if (/^[a-z]$/.test(key)) return pressed === key || (foreign && code === `Key${key.toUpperCase()}`);
  return pressed === key;
}
