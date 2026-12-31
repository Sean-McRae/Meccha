// Going back: every message of this chat with its time and the files that
// changed after it, and the changes themselves to look at first. What the
// window knows stands at once; which points there are to go back to, and what
// can go back to each, Meccha says.
import { currentChat } from '../state.js';
import { isKnownTime, shortTime } from '../chat-list.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import * as engine from '../chat/engine.js';
import { activityOf, count } from '../activity.js';
import { diffView } from '../chat/diff.js';
import { segmented } from '../settings/kit.js';
import { markdownView } from '../chat/markdown.js';
import { actionsOf } from './facts.js';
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

const SCOPES = { all: 'Chat and files', conversation: 'Only the chat', code: 'Only the files' };

/**
 * Meccha's own list with what the window knows of each: { id, text, at, files,
 * names, scopes }. Both begin with the latest, so the same words said twice
 * find the right one.
 */
export function withIds(points, listed) {
  const left = [...points];
  return (listed || []).map((p) => {
    const text = flat(p.prompt);
    const at = left.findIndex((mine) => mine.text === text);
    const mine = at < 0 ? null : left.splice(0, at + 1).pop();
    const scopes = actionsOf(p).map((a) => a.line.split(' ').pop()).filter((s) => SCOPES[s]);
    return { id: String(p.id), text, at: (mine && mine.at) || Date.parse(p.time) || 0, files: mine ? mine.files : [], names: (p.files || []).map((f) => flat(f.name || f.path)), scopes };
  });
}

export function openRewind() {
  const chat = currentChat();
  const known = chat ? pointsOf(chat.messages, chat.workspace) : [];
  let points = known;
  let list = [];
  let chosen = null;
  let scope = 'all';

  const lines = (res) => res.markdown.split('\n').map((l) => l.replace(/^[#>\s-]+/, '').replace(/[*`\\]/g, '').trim()).find(Boolean) || '';
  const told = (res, good) => toast(lines(res) || (res.ok ? good : 'This did not work.'), { tone: res.ok ? undefined : 'error' });

  const row = (point) => {
    const add = point.files.reduce((n, f) => n + f.add, 0);
    const del = point.files.reduce((n, f) => n + f.del, 0);
    const many = Math.max(point.files.length, (point.names || []).length);
    const today = isKnownTime(point.at) && new Date(point.at).toDateString() === new Date().toDateString();
    const time = today ? new Date(point.at).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' }) : shortTime(point.at);
    const pick = h('button.point', { type: 'button', role: 'radio', 'aria-checked': 'false', tabindex: '-1', onclick: () => choose(el) }, h('span.ask-tick', icon('check', 12, 3)), h('span.point-time.tnum', time), h('span.point-text', { dir: 'auto' }, point.text), h('span.point-files.tnum', many ? count(many, 'file') : 'No files', add ? h('span.add', ` +${add}`) : null, del ? h('span.del', ` −${del}`) : null));
    const diff = h('div.point-diff', { hidden: true });
    const look = many
      ? h('button.btn.sm.quiet', { type: 'button', 'aria-expanded': 'false', 'aria-label': `What changed after: ${point.text}`, onclick: async () => {
          const open = diff.hidden;
          diff.hidden = !open;
          look.setAttribute('aria-expanded', String(open));
          if (!open || diff.childElementCount) return;
          if (point.files.length) return void diff.append(...point.files.flatMap((f) => [h('p.point-file', f.dir ? `${f.dir}/${f.name}` : f.name), ...f.changes.flatMap((c) => c.parts.map((p) => diffView(p.old, p.new, { path: f.path, line: p.line })))]));
          diff.append(h('p.place-none', { role: 'status' }, 'Reading'));
          const res = await runQuietly(`/rewind ${point.id} diff`, { chat });
          const view = markdownView();
          view.update(res.markdown || 'This could not be read.', false);
          diff.replaceChildren(view.el);
        } }, 'See it')
      : null;
    const el = h('div.point-item', h('div.point-row', pick, look), diff);
    return Object.assign(el, { point, pick });
  };

  const group = h('div.points', { role: 'radiogroup', 'aria-label': 'Points to go back to' });
  const what = h('div.point-scope', { hidden: true });
  const note = h('p.place-none', { role: 'status' });

  function choose(el, focus = true) {
    chosen = el.point;
    for (const other of list) {
      other.pick.setAttribute('aria-checked', String(other === el));
      other.pick.tabIndex = other === el ? 0 : -1;
    }
    if (focus) el.pick.focus();
    drawScope();
  }

  function drawScope() {
    const can = (chosen && chosen.scopes) || [];
    back.disabled = !can.length;
    what.hidden = can.length < 2;
    if (!can.includes(scope)) scope = can.includes('all') ? 'all' : can[0] || 'all';
    if (!what.hidden) what.replaceChildren(h('span', 'What goes back'), segmented({ label: 'What goes back', value: scope, options: Object.entries(SCOPES).filter(([value]) => can.includes(value)).map(([value, label]) => ({ value, label })), onchange: (value) => (scope = value) }));
  }

  function draw() {
    const was = chosen && list.findIndex((el) => el.point === chosen);
    const held = group.contains(document.activeElement);
    list = points.map(row);
    group.replaceChildren(...list);
    if (!list.length) return;
    list[0].pick.tabIndex = 0;
    if (was != null && list[was] && list[was].point.text === chosen.text) choose(list[was], held);
    else {
      chosen = null;
      if (held) list[0].pick.focus();
    }
  }

  group.addEventListener('keydown', (ev) => {
    const at = list.findIndex((el) => el.pick === document.activeElement);
    const by = { ArrowDown: 1, ArrowUp: -1 }[ev.key];
    if (at < 0 || !by) return;
    ev.preventDefault();
    if (list[at + by]) choose(list[at + by]);
  });

  const dialog = openDialog({
    title: 'Go back to an earlier point',
    className: 'rewind',
    body: known.length ? [h('p', 'Meccha goes back to before the message you choose.'), group, note, what] : h('p', 'Nothing was said in this chat yet, so there is nothing to go back to.'),
    actions: known.length ? [{ label: 'Take back only the last change', run: () => void runQuietly('/undo', { chat }).then((res) => told(res, 'Taken back')) }, { label: 'Close' }, { label: 'Go back', kind: 'primary', run: () => go() }] : [{ label: 'Close', autofocus: true }],
  });
  if (!known.length) return;
  const buttons = dialog.querySelectorAll('.dialog-foot .btn');
  const back = buttons[buttons.length - 1];
  back.disabled = true;
  draw();
  list[0].pick.focus();

  if (engine.isRunning(chat.id)) note.textContent = 'Meccha is at work. You can go back when it has finished.';
  runQuietly('/rewind', { chat }).then((res) => {
    if (!dialog.isConnected) return;
    const data = res.data.find((d) => Array.isArray(d.points));
    note.textContent = data ? '' : lines(res) || 'The points could not be read.';
    if (!data) return;
    points = withIds(known, data.points);
    draw();
    drawScope();
  });

  function go() {
    if (!chosen || !chosen.id) return false;
    runQuietly(`/rewind ${chosen.id} ${scope}`, { chat }).then((res) => told(res, 'Gone back'));
    return true;
  }
}
