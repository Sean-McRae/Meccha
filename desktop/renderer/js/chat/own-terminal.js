// Programs that fill a whole terminal, or talk with whoever sits at one. A
// chat has no terminal: they are opened in the person's own, by their click.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';

export async function openInTerminal(command, cwd) {
  const res = await window.meccha.terminalOpen({ command, cwd }).catch(() => null);
  if (res && res.ok) return true;
  toast((res && res.error) || 'Your terminal could not be opened.', { tone: 'error' });
  return false;
}

/** Under the output of a command that asked for a terminal. */
export const terminalOffer = (command, cwd) =>
  h('div.notice', icon('square-terminal', 16), h('div.grow', h('span', 'This program needs a terminal of its own, and a chat has none.')), h('button.btn.sm', { type: 'button', dataset: { tip: `Runs ${command}`, tipSide: 'top' }, onclick: () => openInTerminal(command, cwd) }, 'Open in your terminal'));
