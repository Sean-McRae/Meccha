import { h } from '../ui/dom.js';
import { section, row, choices } from './kit.js';
import { notYet } from './facts.js';
import { configSections, configPlace, configControl } from './config.js';
import { SETTING, agreeToAutonomy, autonomyHere, autonomySetting, coversEl, everywhereIs, stillAsks, turnOff } from '../autonomy.js';

// The program's names for the two other settings, and for what the second can be.
const CURSOR = 'own-cursor';
const MOUSE = 'shared-mouse';
const TURNS = {
  'ask me': { label: 'Ask me first', icon: 'hand', detail: 'Meccha says what it needs the mouse for, and takes it only after your yes.' },
  'when I am idle': { label: 'Take it while I pause', icon: 'clock', detail: 'Meccha waits until your hands are off the mouse and the keyboard, and gives it back at once.' },
  never: { label: 'Never move my mouse', icon: 'circle-x', detail: 'Meccha looks for another way, and tells you what it could not do.' },
};
const MOUSE_TITLE = 'When a program only follows your real mouse';

/** The settings among all of them, each null when the program has none. */
export function computerSettings(settings) {
  const rows = configSections(settings).flatMap((s) => s.rows);
  const find = (name) => rows.find((one) => one.name === name && one.options.length) || null;
  return { autonomy: find(SETTING), cursor: find(CURSOR), mouse: find(MOUSE) };
}

export default {
  id: 'computer',
  title: 'Computer',
  icon: 'monitor',
  entries: [
    { id: SETTING, label: 'Full autonomy', words: 'autonomous unattended never ask without asking bypass permissions alone by itself computer browser programs' },
    { id: CURSOR, label: 'Show Meccha’s cursor', words: 'pointer mouse arrow see watch screen' },
    { id: MOUSE, label: MOUSE_TITLE, words: 'use my mouse nothing else works cursor pointer shared take turns idle pause ask control screen' },
  ],
  build(ctx) {
    const more = h('div'); // what is there only while Meccha asks
    const only = h('div'); // on in this chat, although not in every one
    const still = h('p.set-text');
    const drawOnly = () => {
      still.textContent = stillAsks();
      const here = autonomyHere().chat;
      if (here === !!only.firstChild) return;
      only.replaceChildren(...(here ? [h('p.set-text.autonomy-only', 'It is on in the open chat only. ', h('button.btn.sm', { type: 'button', onclick: turnOff }, 'Turn it off there'))] : []));
    };
    const list = configPlace(ctx, (settings, put) => {
      const { autonomy, cursor, mouse } = computerSettings(settings);
      if (!autonomy && !cursor && !mouse) return notYet();
      const found = autonomySetting(autonomy);
      const mouseEl = mouse && section(MOUSE_TITLE,
        h('p.set-text', 'Meccha has a cursor of its own and leaves yours alone. A few programs do not notice it. There Meccha would have to move your mouse for a moment.'),
        choices({
          label: MOUSE_TITLE,
          options: mouse.options.map((o) => ({ value: o.label, ...(TURNS[o.label] || { label: o.label[0].toUpperCase() + o.label.slice(1), icon: 'circle-dot', detail: '' }) })),
          value: mouse.value,
          onchange: (value) => put(mouse, value, () => list[1].read()),
        }));
      if (mouseEl) mouseEl.dataset.setting = MOUSE;
      const drawMore = (full) => more.replaceChildren(...(mouseEl && !full ? [mouseEl] : []));
      drawMore(found && found.on);

      let how = null;
      if (found) {
        const group = choices({
          label: 'Work in programs and in the browser',
          value: found.on ? 'full' : 'ask',
          options: [
            { value: 'ask', label: 'Ask before important steps', icon: 'hand', detail: 'Meccha works by itself, and stops for your yes before it sends, buys, shares or deletes something.' },
            { value: 'full', label: 'Full autonomy', icon: 'zap', warn: true, detail: 'Meccha works from start to finish and asks you nothing, not for files and commands either.' },
          ],
          async onchange(value) {
            const show = (full) => {
              for (const input of group.querySelectorAll('input')) input.checked = (input.value === 'full') === full;
            };
            if (value === 'full' && !(await agreeToAutonomy())) {
              show(false);
              group.querySelector('input:checked').focus();
              return;
            }
            const option = value === 'full' ? found.full : found.ask;
            if (!(await put(autonomy, option.label, () => show(value !== 'full')))) return;
            everywhereIs(value === 'full');
            drawMore(value === 'full');
          },
        });
        how = section('In every chat', group, only, h('div.autonomy-covers', h('h4', 'What full autonomy covers'), coversEl(), still, h('p.set-text', 'In the terminal, files and commands keep the mode chosen there.')));
        how.dataset.setting = SETTING;
        drawOnly();
      }
      return [
        how,
        cursor ? section('Cursor', row({
          id: CURSOR,
          label: 'Show Meccha’s cursor',
          detail: 'You see where Meccha points and clicks, as a second cursor beside yours.',
          control: configControl(cursor, put, 'Show Meccha’s cursor'),
        })) : null,
        more,
      ];
    }, (one) => (one.name === SETTING ? 'Full autonomy' : one.label));
    for (const name of ['autonomy', 'mode', 'live']) ctx.on(name, drawOnly);
    return [h('p.set-lead', 'How Meccha works in the programs on this computer and in the browser, while you use them too.'), list];
  },
};
