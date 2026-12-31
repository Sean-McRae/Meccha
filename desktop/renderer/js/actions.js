// Everything a person can do, once: the command palette, the keyboard, menus
// and buttons all run the same action.
import { matches } from './ui/keys.js';

const actions = new Map();

/**
 * action({ id: 'chat.new', title: 'New chat', group: 'Chat', icon, keys:
 * 'mod+n', run, when }) `when` hides and blocks it while it returns false;
 * `hidden: true` keeps it out of the palette; `inTerminal: true` lets the
 * shortcut work while the terminal has the keyboard.
 */
export function action(spec) {
  actions.set(spec.id, spec);
}

export const allActions = () => [...actions.values()].filter((a) => !a.when || a.when());

/** Also those that make no sense right now: for the list of shortcuts. */
export const everyAction = () => [...actions.values()];

export const getAction = (id) => actions.get(id) || null;

export function runAction(id, ...args) {
  const a = actions.get(id);
  if (!a) {
    console.warn(`No action ${id}`);
    return undefined;
  }
  if (a.when && !a.when()) return undefined;
  return a.run(...args);
}

export function installShortcuts() {
  document.addEventListener(
    'keydown',
    (ev) => {
      if (ev.isComposing || ev.defaultPrevented) return;
      const inTerminal = ev.target instanceof Element && !!ev.target.closest('.xterm');
      const inDialog = !!document.querySelector('dialog[open]');
      for (const a of actions.values()) {
        if (!a.keys || !matches(ev, a.keys)) continue;
        if (inTerminal && !a.inTerminal) continue;
        if (inDialog && !a.inDialog) continue;
        if (a.when && !a.when()) continue;
        ev.preventDefault();
        ev.stopPropagation();
        a.run();
        return;
      }
    },
    true
  );
}
