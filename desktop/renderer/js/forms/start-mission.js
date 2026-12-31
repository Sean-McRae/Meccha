// A mission begins with what should be reached. The rest is asked for here so
// that nobody needs to know a word for it, and is said in the same message.
import { h } from '../ui/dom.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import * as engine from '../chat/engine.js';

/** The whole of it as one line of words. */
export function missionLine({ goal, done, time, not, sends }) {
  const flat = (v) => String(v || '').replace(/\s+/g, ' ').trim();
  const end = (v) => (/[.!?…]$/.test(v) ? v : `${v}.`);
  return ['/mission', [flat(goal) && end(flat(goal)), flat(done) && `It is done when: ${end(flat(done))}`, flat(not) && `Not part of it: ${end(flat(not))}`, flat(sends) && `It is to send: ${end(flat(sends))}`, flat(time) && `Time for it: ${end(flat(time))}`].filter(Boolean).join(' ')].join(' ');
}

export function startMission(goalText = '') {
  const goal = h('textarea.field', { rows: '3', dir: 'auto', id: 'mission-goal', placeholder: 'For example: every booking shows on the right day, in every time zone', autofocus: true });
  goal.value = goalText;
  const line = (id, placeholder) => h('input.field', { type: 'text', dir: 'auto', id: `mission-${id}`, autocomplete: 'off', placeholder });
  const done = line('done', 'What would you check yourself?');
  const time = line('time', 'As long as it needs');
  const not = line('not', 'What should stay as it is?');
  const sends = line('sends', 'For example: a report every Friday to Anna in Mail');
  const label = (el, words, more) => h('div.place-row', h('label', { for: el.id }, words, more ? h('span', more) : null), el);
  const start = () => {
    if (!goal.value.trim()) {
      goal.focus();
      return false;
    }
    engine.command(missionLine({ goal: goal.value, done: done.value, time: time.value, not: not.value, sends: sends.value })).then((res) => res && res.error && toast(res.error, { tone: 'error' }));
    return true;
  };
  const dialog = openDialog({
    title: 'Start a mission',
    className: 'mission-start',
    body: [
      h('p', 'Meccha works towards the goal until a check of its own confirms it, for hours if it takes that. You can watch, steer, pause and stop it at any time.'),
      label(goal, 'What should be reached?'),
      label(done, 'When is it done?', 'can be left empty'),
      label(not, 'What does not belong to it?', 'can be left empty'),
      label(sends, 'Will it send something?', 'can be left empty; you are asked once at the start'),
      label(time, 'How long may it take?', 'can be left empty'),
    ],
    actions: [{ label: 'Cancel' }, { label: 'Start', kind: 'primary', run: start }],
  });
  dialog.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Enter' || ev.isComposing || !(ev.ctrlKey || ev.metaKey)) return;
    ev.preventDefault();
    if (start()) dialog.closeWith();
  });
}
