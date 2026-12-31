import { state } from '../state.js';
import { everyAction } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { keysEl } from '../ui/keys.js';
import { section } from './kit.js';

/** [[group, [{ title, keys }]]] in the order the groups first appear. */
export function shortcutGroups(actions, sendKey) {
  const groups = new Map();
  for (const a of actions) {
    if (!a.keys) continue;
    const name = a.group || 'Other';
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name).push({ title: a.title, keys: a.keys });
  }
  const box = [
    { title: 'Send the message', keys: sendKey === 'enter' ? 'enter' : 'mod+enter' },
    { title: 'Start a new line', keys: sendKey === 'enter' ? 'shift+enter' : 'enter' },
  ];
  return [...groups, ['Message box', box], ['Everywhere', [{ title: 'Close what is on top', keys: 'escape' }]]];
}

export default {
  id: 'keyboard',
  title: 'Keyboard',
  icon: 'keyboard',
  entries: [{ id: 'shortcuts', label: 'Keyboard shortcuts', words: 'keys hotkey ctrl cmd' }],
  build(ctx) {
    const body = h('div', { dataset: { setting: 'shortcuts' } });
    const draw = () => {
      clear(body).append(...shortcutGroups(everyAction(), state.prefs.sendKey).map(([title, rows]) => section(title, h('dl.keys-list', rows.map((r) => h('div', h('dt', r.title), h('dd', keysEl(r.keys))))))));
    };
    ctx.on('prefs', ({ key }) => key === 'sendKey' && draw());
    draw();
    return [body];
  },
};
