import { h } from '../ui/dom.js';
import { section, row, segmented, choices, notice } from './kit.js';
import { configSections, configPlace } from './config.js';

// The program's names for the two settings, and for what the second can be.
const CURSOR = 'own-cursor';
const MOUSE = 'shared-mouse';
const TURNS = {
  'ask me': { label: 'Ask me', icon: 'hand', detail: 'Meccha asks each time, and takes the mouse only after your yes.' },
  'when I am idle': { label: 'When I am idle', icon: 'clock', detail: 'Meccha takes the mouse only while you are not using the mouse or the keyboard.' },
  never: { label: 'Never', icon: 'circle-x', detail: 'Your mouse stays yours. Meccha tells you what it could not do.' },
};

/** The two settings among all of them, each null when the program has none. */
export function computerSettings(settings) {
  const rows = configSections(settings).flatMap((s) => s.rows);
  const find = (name) => rows.find((one) => one.name === name && one.options.length) || null;
  return { cursor: find(CURSOR), mouse: find(MOUSE) };
}

export default {
  id: 'computer',
  title: 'Computer',
  icon: 'monitor',
  entries: [
    { id: CURSOR, label: 'Show Meccha’s cursor', words: 'pointer mouse arrow see watch screen' },
    { id: MOUSE, label: 'Use my mouse when nothing else works', words: 'cursor pointer shared take turns idle ask control screen' },
  ],
  build(ctx) {
    const list = configPlace(ctx, (settings, put) => {
      const { cursor, mouse } = computerSettings(settings);
      if (!cursor && !mouse) return notice('', 'info', [h('strong', 'Your version of the Meccha program does not have these settings yet.'), h('p', 'They appear here once an update brings them.')]);
      const turns = mouse && section('Use my mouse when nothing else works',
        h('p.set-text', 'A few programs only listen to the real mouse. Then Meccha would have to move yours for a moment.'),
        choices({
          label: 'Use my mouse when nothing else works',
          options: mouse.options.map((o) => ({ value: o.label, ...(TURNS[o.label] || { label: o.label[0].toUpperCase() + o.label.slice(1), icon: 'circle-dot', detail: '' }) })),
          value: mouse.value,
          onchange: (value) => put(mouse, value, () => list[1].read()),
        }));
      if (turns) turns.dataset.setting = MOUSE;
      return [
        cursor ? section('Cursor', row({
          id: CURSOR,
          label: 'Show Meccha’s cursor',
          detail: 'You see where Meccha points and clicks, as a second cursor beside yours.',
          control: segmented({ label: 'Show Meccha’s cursor', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }], value: cursor.value, onchange: (value) => put(cursor, value, () => list[1].read()) }),
        })) : null,
        turns,
      ];
    });
    return [h('p.set-lead', 'How Meccha works in the programs on this computer while you use it too.'), list];
  },
};
