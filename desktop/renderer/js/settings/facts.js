// What the Meccha program knows, as rows of a settings page: a name, a line
// about it, and what can be done with it.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { renderMarkdown } from '../chat/markdown.js';
import { runAction } from '../actions.js';
import { fullTime, isKnownTime, shortTime } from '../chat-list.js';
import { notice, waiting, details, uid } from './kit.js';

/**
 * One fact. `actions`: [{ label, icon, danger, run }]; the first stands beside
 * the row, the others behind a "more" button. `at`: when it was, as the chat list says it. `tone`: 'ok', 'warn', 'bad'.
 */
export function factRow({ id, name, detail, state, at, tone = '', mark, actions = [] }) {
  const [first, ...others] = actions;
  const press = async (button, action) => {
    button.disabled = true;
    try {
      await action.run(button);
    } finally {
      button.disabled = false;
    }
  };
  const more = others.length
    ? h('button.icon-btn.sm', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', 'aria-label': `More for ${name}`, onclick: () => showMenu(more, others.map((a) => ({ label: a.label, icon: a.icon, danger: a.danger, run: () => press(more, a) })), { align: 'end' }) }, icon('ellipsis'))
    : null;
  const button = first ? h('button.btn.sm', { type: 'button', 'aria-label': `${first.label}: ${name}`, onclick: () => press(button, first) }, first.label) : null;
  return h('div.known', { class: tone, dataset: id ? { known: id } : {} },
    mark ? icon(mark, 16) : null,
    h('div.known-words', h('div.known-name.selectable', { dir: 'auto' }, name), detail ? h('div.known-detail.selectable', { dir: 'auto' }, detail) : null),
    state ? h('span.known-state.tnum', state) : isKnownTime(at) ? h('span.known-state.tnum', { dataset: { tip: fullTime(at) } }, shortTime(at)) : null,
    button || more ? h('div.known-acts', button, more) : null);
}

export const factList = (rows) => h('div.knowns', rows);

/** What the program said, as it said it. */
export const words = (res) => (res.markdown ? h('div.known-said', renderMarkdown(res.markdown)) : null);

/** The program is older than the window: nothing is wrong, and an update brings it. */
export const notYet = () => notice('', 'info', [h('strong', 'Your version of the Meccha program does not have this yet.'), h('p', 'It appears here once an update brings it.')]);

/** Why something could not be read or done, and what can be done about it. */
export function trouble(res, title, again) {
  if (/^This version of the Meccha program (can|cannot|does)\b/.test(res.markdown || res.error || '')) return notYet();
  const connect = res.failure && res.failure.action === 'settings.open';
  return notice('danger', 'circle-alert',
    [h('strong', res.failure ? `${res.failure.title}.` : title), res.failure ? h('p', connect ? 'Meccha reads this with the model connection in place. Connect a model first.' : res.failure.detail) : words(res) || (res.error ? h('p', res.error) : null)],
    connect ? h('button.btn.sm', { type: 'button', onclick: () => runAction('settings.open', 'model') }, 'Connect a model') : again ? h('button.btn.sm', { type: 'button', onclick: again }, 'Try again') : null);
}

export const nothing = (title, text, name = 'circle-dashed') => h('div.cap-empty.known-none', icon(name, 20), h('strong', title), text ? h('p', text) : null);

/** New rows for old ones. Whoever worked here with the keyboard stays at the same place in the list. */
function put(el, nodes) {
  const at = el.contains(document.activeElement) ? [...el.querySelectorAll('.known')].indexOf(document.activeElement.closest('.known')) : null;
  clear(el).append(...nodes);
  if (at === null) return;
  const rows = [...el.querySelectorAll('.known')].filter((row) => row.querySelector('button'));
  const next = (rows[Math.min(Math.max(at, 0), rows.length - 1)] || el).querySelector('button');
  if (next) next.focus({ preventScroll: true });
  else {
    el.tabIndex = -1;
    el.focus({ preventScroll: true });
  }
}

/** A place where one answer stands: waiting, then what `draw(res)` makes of it. */
export function place({ ctx, load, draw, label = 'Reading', title = 'This could not be read.' }) {
  const el = h('div');
  let round = 0;
  const read = async () => {
    const mine = (round += 1);
    if (!el.childNodes.length) el.append(waiting(label));
    const res = await load();
    if (mine !== round || !ctx.alive()) return;
    const nodes = res.ok ? await draw(res) : trouble(res, title, () => { clear(el); read(); });
    if (mine !== round || !ctx.alive()) return;
    put(el, [nodes].flat().filter(Boolean));
    ctx.ready();
  };
  el.read = read;
  return el;
}

/** Something that is read only when it is opened. `load(body)` fills it. */
export function fold({ id, title, detail, load }) {
  const about = uid('fold');
  const body = h('div.fold-body');
  let read = false;
  const el = h('details.fold', { dataset: { setting: id }, ontoggle: () => { if (el.open && !read) { read = true; load(body); } } },
    h('summary', { 'aria-describedby': detail ? about : null }, icon('chevron-right', 16), h('span.fold-words', h('span.fold-title', title), detail ? h('span.fold-detail', { id: about }, detail) : null)),
    body);
  el.again = () => { read = false; clear(body); if (el.open) { read = true; load(body); } };
  return el;
}

export { details };
