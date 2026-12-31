// "Clear memory": all of it with one press, or only what is ticked. The
// program counts, deletes and says what it could not delete.
import { state, baseName, currentChat } from '../state.js';
import { memoryCleared } from '../chat/engine.js';
import { action } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { showMenu } from '../ui/menu.js';
import { toast } from '../ui/toast.js';
import { notice, segmented, uid, waiting } from '../settings/kit.js';
import { notYet } from '../settings/facts.js';
import { runLine, facts, endSession } from '../settings/session.js';
import { why } from './talk.js';
import { KINDS, brainsOf, buttonOf, concerns, goneOf, lineOf, muchOf, nothing, number, some, wishOf } from './clear-words.js';

const ROWS = {
  entries: ['Entries', 'What you asked for, facts, decisions and questions'],
  notes: ['Notes', 'What Meccha wrote down while it worked'],
  brains: ['Brains', 'Ideas and results of long work, and how they hang together'],
  skills: ['Skills Meccha wrote', 'Ways of working it made for itself'],
  short: ['Short-term', 'What a chat keeps for itself while it goes on'],
};

let open = null;

const named = (left) => h('ul.clear-left', left.map((one) => h('li.selectable', h('strong', { dir: 'auto' }, one.name), one.why ? `: ${one.why}` : '')));

/** `first`: { kinds, brain, here, chat } to begin with these ticked instead of everything. */
export function openClearMemory(first = {}) {
  if (open) return open;
  const run = (line) => runLine(line, { inChat: !!currentChat() });
  let part = first.kinds ? 'choose' : 'all';
  let wish = wishOf(part, first);
  if (first.kinds) Object.assign(wish, { ticks: new Set(first.kinds), brains: first.brain ? new Set([first.brain]) : null, chat: !!first.chat });
  let there = null;
  let working = false;
  let gone = false;

  // ── The list ──
  const parts = segmented({ label: 'What to clear', value: part, options: [{ value: 'all', label: 'Everything' }, { value: 'long', label: 'Long-term' }, { value: 'short', label: 'Short-term' }, { value: 'choose', label: 'Choose' }], onchange: (to) => { part = to; wish = wishOf(to, wish); draw(); } });
  const where = h('button.chip', { type: 'button', 'aria-haspopup': 'menu', onclick: (ev) => showMenu(ev.currentTarget, [
    { label: 'All folders', checked: !wish.here, run: () => from(false) },
    { label: 'Only this folder', detail: baseName(state.activeWorkspace), checked: wish.here, run: () => from(true) },
  ], { label: 'From which folders' }) });
  function from(here) {
    wish.here = here;
    if (wish.brains) wish.brains = new Set(brainsOf(there, here).map((b) => b.id).filter((id) => wish.brains.has(id)));
    draw();
  }
  /** Whoever changes a tick chooses. */
  function tick(kind, on) {
    if (on) wish.ticks.add(kind); else wish.ticks.delete(kind);
    part = 'choose';
    parts.set(part);
    draw();
  }
  const rows = Object.fromEntries(KINDS.map((kind) => {
    const about = uid('clear');
    const box = h('input', { type: 'checkbox', 'aria-describedby': about, onchange: () => { if (kind === 'brains') wish.brains = null; tick(kind, box.checked); } });
    const much = h('span.clear-much.tnum');
    return [kind, { box, much, el: h('div.clear-row', h('label', box, h('span.clear-words', h('span.clear-name', ROWS[kind][0]), h('span.clear-about', { id: about }, ROWS[kind][1])), much)) }];
  }));

  // Single brains, by name.
  const each = h('div.clear-brains.hidden', { id: uid('brains'), role: 'group', 'aria-label': 'Which brains' });
  const single = h('button.icon-btn.sm', { type: 'button', 'aria-label': 'Choose single brains', 'aria-expanded': 'false', 'aria-controls': each.id, onclick: () => { spread(each.classList.contains('hidden')); } }, icon('chevron-down', 14));
  function spread(on) { each.classList.toggle('hidden', !on); single.setAttribute('aria-expanded', String(on)); }
  function drawBrains() {
    const all = brainsOf(there, wish.here);
    single.classList.toggle('hidden', !all.length);
    const held = [...each.querySelectorAll('input')].find((b) => b === document.activeElement);
    clear(each).append(...all.map((b) => {
      const box = h('input', { type: 'checkbox', dataset: { id: b.id }, checked: wish.ticks.has('brains') && (!wish.brains || wish.brains.has(b.id)), onchange: () => {
        const ids = new Set(wish.ticks.has('brains') ? wish.brains || all.map((x) => x.id) : []);
        if (box.checked) ids.add(b.id); else ids.delete(b.id);
        wish.brains = ids.size === all.length ? null : ids;
        tick('brains', ids.size > 0);
      } });
      return h('label', box, h('span.clear-name', { dir: 'auto' }, b.name), h('span.clear-much.tnum', number(b.entries)));
    }));
    if (held) each.querySelector(`[data-id="${CSS.escape(held.dataset.id)}"]`)?.focus();
  }
  // Which chats.
  const chats = h('button.chip', { type: 'button', 'aria-haspopup': 'menu', onclick: (ev) => showMenu(ev.currentTarget, [[false, 'All chats'], [true, 'Only this chat']].map(([only, label]) => ({ label, checked: wish.chat === only, run: () => {
    wish.chat = only;
    // On short-term alone it is still short-term; beside others it is a choice.
    if (part === 'all') tick('short', true); else draw();
  } })), { label: 'Of which chats' }) });
  rows.brains.el.append(single);
  rows.short.el.append(chats);

  const known = h('p.clear-known', 'What an open chat has already read, it goes on knowing until its short-term memory is cleared too.');
  const runs = h('div');
  const before = h('div'); // what cannot go, as far as that is known beforehand
  const said = h('div', { role: 'status' });
  const asks = h('div.clear-asks', h('div.clear-top', parts, where), h('div.clear-list', { role: 'group', 'aria-label': 'What goes' }, KINDS.flatMap((kind) => (kind === 'brains' ? [rows[kind].el, each] : [rows[kind].el]))), known, runs, before);
  const stays = h('p', { id: 'clear-stays' }, 'Your chats, your own instruction files, settings and sign-ins stay.');
  const undone = h('p', { id: 'clear-undone' }, 'This cannot be undone.');

  const el = open = openDialog({
    title: 'Clear memory',
    className: 'clear-memory',
    body: [undone, said, asks, stays],
    actions: [{ label: 'Cancel', autofocus: true }, { label: buttonOf(null, wish), kind: 'danger', run: () => (working ? false : go()) }],
    onClose: () => {
      gone = true;
      open = null;
      // Without a chat the lines ran in the session of the settings; nobody else needs it now.
      if (!working && !document.querySelector('dialog.settings, #memory-view')) endSession();
    },
  });
  el.setAttribute('aria-describedby', 'clear-undone clear-stays');
  const [cancel, yes] = el.querySelectorAll('.dialog-foot button');

  const chip = (button, label) => clear(button).append(h('span', label), icon('chevron-down', 14));
  function draw() {
    yes.textContent = buttonOf(there, wish);
    yes.disabled = !there || nothing(there, wish);
    if (!there) return;
    chip(where, wish.here ? `Only ${baseName(state.activeWorkspace)}` : 'All folders');
    chip(chats, wish.chat ? 'Only this chat' : 'All chats');
    chats.classList.toggle('hidden', !there.chat);
    for (const kind of KINDS) {
      const { box, much, el: line } = rows[kind];
      const any = some(there, kind, wish);
      box.disabled = !any;
      box.checked = any && wish.ticks.has(kind);
      box.indeterminate = kind === 'brains' && box.checked && !!wish.brains;
      line.classList.toggle('none', !any);
      much.textContent = muchOf(there, kind, wish);
    }
    drawBrains();
    known.classList.toggle('hidden', wish.ticks.has('short') || nothing(there, wish) || !currentChat());
    const left = (there.left || []).filter((one) => !one.later && concerns(wish)(one));
    clear(before);
    if (left.length) before.append(h('details.clear-stay', h('summary', icon('chevron-right', 14), left.length === 1 ? 'One thing cannot be cleared' : `${left.length} things cannot be cleared`), named(left)));
    if ((there.stays || []).length) stays.textContent = there.stays.map((one) => (typeof one === 'string' ? { text: one } : one)).filter(concerns(wish)).map((one) => one.text).join(' ');
  }

  async function look() {
    clear(said).append(waiting('Counting what there is'));
    asks.classList.add('hidden');
    const res = await run('/memory clear');
    if (gone) return;
    clear(said);
    there = res.ok ? facts(res, 'memory_clear') : null;
    if (!there) {
      const old = res.ok || /not known|unknown|no such/i.test(why(res));
      said.append(old ? notYet() : notice('danger', 'circle-alert', why(res), h('button.btn.sm', { type: 'button', onclick: () => { cancel.focus(); look(); } }, 'Try again')));
      return;
    }
    asks.classList.remove('hidden');
    if (there.running > 0) clear(runs).append(notice('', 'info', 'Meccha is at work. It goes on, without what it had noted.'));
    draw();
    if (wish.brains) spread(true);
  }

  async function go() {
    const line = lineOf(wish);
    working = true;
    cancel.focus();
    yes.disabled = true;
    cancel.textContent = 'Close';
    for (const one of [undone, asks, stays]) one.classList.add('hidden');
    clear(said).append(waiting('Clearing the memory'));
    const res = await run(line);
    working = false;
    const done = facts(res, 'memory_cleared');
    // Also when it went wrong half way: what is shown must be what there is.
    memoryCleared((done && done.what) || [...wish.ticks]);
    const left = ((done && done.left) || []).filter((one) => !one.later);
    if (!done || !res.ok || left.length) failed(res, done, left);
    else toast(done.said || goneOf(done.gone), { tone: 'ok' });
    return !!done && res.ok && !left.length;
  }

  /** What is still there, by name; in a dialog of its own when this one was closed meanwhile. */
  function failed(res, done, left) {
    const words = left.length
      ? [h('p', `${goneOf(done.gone)}.`), h('p', left.length === 1 ? 'This could not be deleted:' : `These ${left.length} could not be deleted:`), named(left)]
      : [h('p', `The memory was not cleared. ${why(res)}`)];
    if (gone) return void openDialog({ title: 'Clear memory', className: 'clear-memory', body: h('div', { role: 'alert' }, words), actions: [{ label: 'Close', autofocus: true }] });
    clear(said).append(h('div', { role: 'alert' }, words));
    yes.remove();
  }

  draw();
  look();
  return el;
}

export function installClearMemory() {
  action({ id: 'memory.clear', title: 'Clear memory', group: 'App', icon: 'trash-2', words: 'purge delete forget wipe reset erase empty long-term short-term notes entries skills brains', run: (first) => { openClearMemory(first); } });
}
