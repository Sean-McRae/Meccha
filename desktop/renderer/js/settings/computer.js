import { h } from '../ui/dom.js';
import { confirmDialog } from '../ui/dialog.js';
import { countText, goneText, sizeText } from '../kept-pictures.js';
import { section, row, choices, errorText } from './kit.js';
import { notYet, place } from './facts.js';
import { configSections, configPlace, configControl } from './config.js';
import { SETTING, agreeToAutonomy, autonomyHere, autonomySetting, coversEl, everywhereIs, stillAsks, turnOff } from '../autonomy.js';

// The program's names for the two other settings, and for what the second can be.
const CURSOR = 'own-cursor';
const MOUSE = 'shared-mouse';
const STAY = 'pictures-it-saw';
const LIMIT = 'pictures-per-chat';
const STAYS = { keep: 'Until I delete them', '30 days': '30 days after a chat was last used', '90 days': '90 days after a chat was last used' };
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
  return { autonomy: find(SETTING), cursor: find(CURSOR), mouse: find(MOUSE), stay: find(STAY), limit: find(LIMIT) };
}

/** What the kept pictures take, and the way to delete them all. */
const keptText = ({ pictures, bytes, shown }) => [
  pictures ? `${countText(pictures)} in all chats, ${sizeText(bytes)}.` : 'No pictures.',
  shown && `The copies you see in your chats take ${sizeText(shown)} more. They are part of a chat and go when you delete it.`,
].filter(Boolean).join(' ');

function keptRow(ctx) {
  const said = h('div', { role: 'status' });
  const draw = (sum) => {
    const button = h('button.btn', { type: 'button', disabled: !sum.pictures, onclick: async () => {
      const yes = await confirmDialog({
        title: 'Delete the kept pictures of all chats?',
        body: [`${countText(sum.pictures)}, ${sizeText(sum.bytes)}. This cannot be undone.`, 'Pictures that a report in a chat shows stay. So do your chats, and pictures that were saved as files.'],
        confirm: 'Delete pictures',
        danger: true,
        careful: true,
      });
      if (!yes) return;
      button.disabled = true;
      said.textContent = 'Deleting';
      const res = await window.meccha.keptClear().catch((err) => ({ ok: false, error: errorText(err) }));
      if (!ctx.alive()) return;
      said.replaceChildren(h('p.set-text', res.ok ? goneText(res) : res.error || 'The pictures could not be deleted.'));
      list.read();
    } }, 'Delete all');
    return row({ id: 'kept-pictures', label: 'Kept now', detail: keptText(sum), control: button });
  };
  const list = place({ ctx, label: 'Counting the pictures', title: 'The pictures could not be counted.', load: () => window.meccha.keptPictures({}).catch((err) => ({ ok: false, error: errorText(err) })), draw });
  list.read();
  return [list, said];
}

export default {
  id: 'computer',
  title: 'Computer',
  icon: 'monitor',
  entries: [
    { id: SETTING, label: 'Full autonomy', words: 'autonomous unattended never ask without asking bypass permissions alone by itself computer browser programs' },
    { id: CURSOR, label: 'Show Meccha’s cursor', words: 'pointer mouse arrow see watch screen' },
    { id: 'kept-pictures', label: 'Kept pictures', words: 'screenshots delete storage disk space size room privacy' },
    { id: STAY, label: 'How long pictures stay', words: 'screenshots days delete old keep' },
    { id: LIMIT, label: 'Limit for one chat', words: 'pictures screenshots megabytes size oldest' },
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
      const { autonomy, cursor, mouse, stay, limit } = computerSettings(settings);
      if (!autonomy && !cursor && !mouse && !stay) return notYet();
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
            if (value === 'full' && !(await agreeToAutonomy({ every: true }))) {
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
        how = section('In every chat', group, only, h('div.autonomy-covers', h('h4', 'What full autonomy covers'), coversEl(), still));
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
        stay ? section('Kept pictures',
          h('p.set-text', 'Meccha keeps the pictures of programs and pages it looked at, so that a report can show how it really looked. They stay on this computer. None is deleted unless you choose it here, and one that a report shows never goes by itself.'),
          keptRow(ctx),
          row({ id: STAY, label: 'How long pictures stay', detail: 'After a time that you choose, those of chats you no longer use are deleted.', control: configControl(stay, put, 'How long pictures stay', STAYS) }),
          limit ? row({ id: LIMIT, label: 'Limit for one chat', detail: 'When its pictures take more, the oldest are deleted.', control: configControl(limit, put, 'Limit for one chat') }) : null) : null,
      ];
    }, (one) => (one.name === SETTING ? 'Full autonomy' : one.label));
    for (const name of ['autonomy', 'mode', 'live']) ctx.on(name, drawOnly);
    return [h('p.set-lead', 'How Meccha works in the programs on this computer and in the browser, while you use them too.'), list];
  },
};
