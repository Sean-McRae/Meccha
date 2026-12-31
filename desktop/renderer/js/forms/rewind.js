// Going back: every message of this chat with its time and the files that
// changed after it, and the changes themselves to look at first. The files are
// put back by Meccha, which asks what should go back: this list only says
// where to.
import { currentChat, state } from '../state.js';
import { on } from '../bus.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import * as engine from '../chat/engine.js';
import { activityOf, count } from '../activity.js';
import { diffView } from '../chat/diff.js';
import { runQuietly } from './run.js';

const flat = (v) => String(v || '').replace(/\s+/g, ' ').trim();

/** The points to go back to, the latest first: { text, at, files }. */
export function pointsOf(messages, cwd = '') {
  const out = [];
  (messages || []).forEach((msg, i) => {
    if (msg.role !== 'user' || !flat(msg.text)) return;
    out.push({ text: flat(msg.text), at: msg.at || 0, files: activityOf(messages.slice(i), { cwd }).files });
  });
  return out.reverse();
}

/** The one of Meccha's own list that is this message: its label begins with the time and its words, cut short. */
export function optionFor(point, points, options) {
  const words = (label) => flat(label).replace(/^\d{1,2}:\d{2}(\s?[ap]m)?\s*·\s*/i, '').replace(/…$/, '').trim();
  const fits = (options || []).filter((o) => words(o.label) && point.text.startsWith(words(o.label)));
  if (fits.length < 2) return fits[0] || null;
  // The same words said more than once: the first of the list is the latest.
  return fits[points.filter((p) => p.text === point.text).indexOf(point)] || null;
}

export function openRewind() {
  const chat = currentChat();
  const points = chat ? pointsOf(chat.messages, chat.workspace) : [];
  let chosen = null;

  const row = (point) => {
    const add = point.files.reduce((n, f) => n + f.add, 0);
    const del = point.files.reduce((n, f) => n + f.del, 0);
    const time = point.at ? new Date(point.at).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' }) : '';
    const pick = h('button.point', { type: 'button', role: 'radio', 'aria-checked': 'false', tabindex: '-1', onclick: () => choose(el) }, h('span.ask-tick', icon('check', 12, 3)), h('span.point-time.tnum', time), h('span.point-text', { dir: 'auto' }, point.text), h('span.point-files.tnum', point.files.length ? count(point.files.length, 'file') : 'No files', add ? h('span.add', ` +${add}`) : null, del ? h('span.del', ` −${del}`) : null));
    const diff = h('div.point-diff', { hidden: true });
    const look = point.files.length
      ? h('button.btn.sm.quiet', { type: 'button', 'aria-expanded': 'false', 'aria-label': `What changed after: ${point.text}`, onclick: () => {
          const open = diff.hidden;
          if (open && !diff.childElementCount) for (const f of point.files) diff.append(h('p.point-file', f.dir ? `${f.dir}/${f.name}` : f.name), ...f.changes.flatMap((c) => c.parts.map((p) => diffView(p.old, p.new, { path: f.path, line: p.line }))));
          diff.hidden = !open;
          look.setAttribute('aria-expanded', String(open));
        } }, 'See it')
      : null;
    const el = h('div.point-item', h('div.point-row', pick, look), diff);
    el.point = point;
    el.pick = pick;
    return el;
  };
  const list = points.map(row);
  const choose = (el) => {
    chosen = el.point;
    for (const other of list) {
      other.pick.setAttribute('aria-checked', String(other === el));
      other.pick.tabIndex = other === el ? 0 : -1;
    }
    el.pick.focus();
    back.disabled = false;
  };
  const group = h('div.points', { role: 'radiogroup', 'aria-label': 'Points to go back to' }, list);
  group.addEventListener('keydown', (ev) => {
    const at = list.findIndex((el) => el.pick === document.activeElement);
    const by = { ArrowDown: 1, ArrowUp: -1 }[ev.key];
    if (at < 0 || !by) return;
    ev.preventDefault();
    if (list[at + by]) choose(list[at + by]);
  });
  if (list.length) list[0].pick.tabIndex = 0;

  const dialog = openDialog({
    title: 'Go back to an earlier point',
    className: 'rewind',
    body: points.length ? [h('p', 'Choose the message to go back to before. You are then asked what goes back: the conversation, the files, or both.'), group] : h('p', 'Nothing was said in this chat yet, so there is nothing to go back to.'),
    actions: points.length ? [{ label: 'Take back only the last change', run: () => undo() }, { label: 'Close' }, { label: 'Go back', kind: 'primary', run: () => go() }] : [{ label: 'Close', autofocus: true }],
  });
  const buttons = dialog.querySelectorAll('.dialog-foot .btn');
  const back = buttons[buttons.length - 1];
  if (points.length) back.disabled = true;
  if (list.length) list[0].pick.focus();

  async function undo() {
    const res = await runQuietly('/undo', { chat });
    toast(res.markdown.split('\n')[0].replace(/[*`\\#]/g, '').trim() || (res.ok ? 'Taken back' : 'This did not work.'), { tone: res.ok ? undefined : 'error' });
  }

  /** Meccha lists its points and asks; the one chosen here is given at once, what goes back stays to be asked. */
  function go() {
    if (!chosen) return false;
    const point = chosen;
    const seen = new Set((chat.asks || []).map((a) => a.id));
    const off = on('ask', (chatId) => {
      if (chatId !== chat.id) return;
      const ask = (state.chats[chatId].asks || []).find((a) => a.kind === 'question' && !seen.has(a.id));
      if (!ask) return;
      off();
      const option = optionFor(point, points, ((ask.questions || [])[0] || {}).options);
      if (option) engine.answer(chatId, ask.id, { answers: [{ labels: [option.label] }] });
    });
    runQuietly('/rewind', { chat }).then((res) => {
      off();
      const words = res.markdown.split('\n')[0].replace(/[*`\\#]/g, '').trim();
      if (words) toast(words, { tone: res.ok ? undefined : 'error' });
    });
    return true;
  }
}
