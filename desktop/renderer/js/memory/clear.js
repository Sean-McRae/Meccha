// "Clear memory": one dialog for all of it, the long-term or the short-term
// part. The program counts, deletes and says what it could not delete.
import { currentChat } from '../state.js';
import { memoryCleared } from '../chat/engine.js';
import { action } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import { say } from '../ui/say.js';
import { choices, notice, segmented, waiting } from '../settings/kit.js';
import { notYet } from '../settings/facts.js';
import { runLine, facts, endSession } from '../settings/session.js';
import { why } from './talk.js';
import { amount, buttonOf, goneOf, lineOf, muchOf, takes, withSkills } from './clear-words.js';

let open = null;

const named = (left) => h('ul.clear-left', left.map((one) => h('li.selectable', h('strong', { dir: 'auto' }, one.name), one.why ? `: ${one.why}` : '')));

export function openClearMemory() {
  if (open) return open;
  const run = (line) => runLine(line, { inChat: !!currentChat() });
  const wish = { what: 'all', skills: true };
  let short = 'short'; // or 'chat', once Short-term is chosen
  let there = null;
  let working = false;
  let gone = false;

  const much = Object.fromEntries(['all', 'long', 'short'].map((what) => [what, h('span.clear-much.tnum', 'Counting')]));
  const row = (value, icon, label, words) => ({ value, icon, label, detail: [words, much[value]] });
  const rows = choices({ label: 'What to clear', value: 'all', onchange: (to) => { wish.what = to === 'short' ? short : to; draw(); }, options: [
    row('all', 'trash-2', 'Everything', 'Long-term and short-term, in every folder and chat.'),
    row('long', 'brain', 'Long-term', 'What Meccha keeps from one chat to the next: what you asked for, what it learned, and its brains.'),
    row('short', 'message-square', 'Short-term', 'What a chat keeps for itself while it goes on.'),
  ] });
  const which = h('div.clear-which');
  const box = h('input', { type: 'checkbox', checked: true, onchange: () => { wish.skills = box.checked; draw(); } });
  const skills = h('label.clear-skills', box, h('span', 'Also the skills Meccha wrote itself'));
  const known = h('p.clear-known', 'What an open chat has already read, it goes on knowing until its short-term memory is cleared too.');
  const runs = h('div');
  const before = h('div'); // what cannot go, as far as that is known beforehand
  const said = h('div', { role: 'status' });
  const asks = h('div.clear-asks', rows, which, skills, known, runs, before);
  const stays = h('p', { id: 'clear-stays' }, 'Your chats, your own instruction files, settings and sign-ins stay.');
  const undone = h('p', { id: 'clear-undone' }, 'This cannot be undone.');

  const el = open = openDialog({
    title: 'Clear memory',
    className: 'clear-memory',
    body: [undone, said, asks, stays],
    actions: [{ label: 'Cancel', autofocus: true }, { label: buttonOf('all'), kind: 'danger', run: () => (working ? false : go()) }],
    onClose: () => {
      gone = true;
      open = null;
      // Without a chat the lines ran in the session of the settings; nobody else needs it now.
      if (!working && !document.querySelector('dialog.settings, #memory-view')) endSession();
    },
  });
  el.setAttribute('aria-describedby', 'clear-undone clear-stays');
  const [cancel, yes] = el.querySelectorAll('.dialog-foot button');

  function draw() {
    if (there) for (const what of ['all', 'long', 'short']) much[what].textContent = muchOf(there, what === 'short' ? short : what, wish.skills);
    yes.textContent = buttonOf(wish.what);
    skills.classList.toggle('hidden', !withSkills(wish.what) || !there || !(there.long.skills > 0));
    known.classList.toggle('hidden', wish.what !== 'long' || !there || !currentChat());
    which.classList.toggle('hidden', withSkills(wish.what) || !there || !there.chat);
    const part = there && takes(there, wish);
    yes.disabled = !there || (!!part && !amount(part));
  }

  async function look() {
    clear(said);
    clear(before);
    const res = await run('/memory clear');
    if (gone) return;
    there = res.ok ? facts(res, 'memory_clear') : null;
    asks.classList.toggle('hidden', !there);
    if (!there) {
      const old = res.ok || /not known|unknown|no such/i.test(why(res));
      said.append(old ? notYet() : notice('danger', 'circle-alert', why(res), h('button.btn.sm', { type: 'button', onclick: () => { cancel.focus(); look(); } }, 'Try again')));
      return;
    }
    if (there.chat) clear(which).append(segmented({ label: 'Of which chats', value: short, options: [{ value: 'short', label: 'All chats' }, { value: 'chat', label: 'Only this chat' }], onchange: (to) => { short = wish.what = to; draw(); } }));
    if (there.running > 0) clear(runs).append(notice('', 'info', 'Meccha is at work. It goes on, without what it had noted.'));
    if (Array.isArray(there.stays) && there.stays.length) stays.textContent = there.stays.join(' ');
    if ((there.left || []).length) before.append(h('details.clear-stay', { open: there.left.length < 4 }, h('summary', icon('chevron-right', 14), there.left.length === 1 ? 'One thing will stay' : `${there.left.length} things will stay`), named(there.left)));
    say(`Everything is ${muchOf(there, 'all')}`);
    draw();
  }

  async function go() {
    const line = lineOf(wish);
    working = true;
    cancel.focus();
    yes.disabled = true;
    cancel.textContent = 'Close';
    for (const part of [undone, asks, stays]) part.classList.add('hidden');
    clear(said).append(waiting('Clearing the memory'));
    const res = await run(line);
    working = false;
    const done = facts(res, 'memory_cleared');
    // Also when it went wrong half way: what is shown must be what there is.
    memoryCleared(done ? done.scope : wish.what);
    const left = (done && done.left) || [];
    if (!done || !res.ok || left.length) failed(res, done, left);
    else toast(goneOf(done.gone), { tone: 'ok' });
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
  action({ id: 'memory.clear', title: 'Clear memory', group: 'App', icon: 'trash-2', words: 'purge delete forget wipe reset erase empty long-term short-term', run: () => { openClearMemory(); } });
}
