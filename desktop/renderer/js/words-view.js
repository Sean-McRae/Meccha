// What Meccha and its helpers write to each other, as one conversation in
// place of the chat: who, to whom, and when. One person at a time if wanted.
import { currentChat } from './state.js';
import { on } from './bus.js';
import { h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu } from './ui/menu.js';
import { toast } from './ui/toast.js';
import { renderMarkdown } from './chat/markdown.js';
import { peopleOf, wordsOf, wordsWith } from './chat/words.js';

const timeOf = (at) => new Date(at).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
const sameWay = (a, b) => !!a && a.from.key === b.from.key && a.all === b.all && a.to.map((p) => p.key).join() === b.to.map((p) => p.key).join();

/** `open(id)` shows the session of a helper. */
export function wordsView(open) {
  let shownOf = null; // the chat
  let only = ''; // whose words are shown
  let atEnd = true;
  let frame = 0;
  const rows = new Map(); // id of a word -> { el, look }

  const name = (p) => [h('span.word-badge', { 'aria-hidden': 'true' }, p.name), p.id ? h('button.word-name.truncate', { type: 'button', dir: 'auto', title: p.title, onclick: () => open(p.id) }, p.title) : h('span.word-name.truncate', p.title)];
  const row = (word, before) => {
    const to = word.all ? [h('span.word-name', 'everyone')] : word.to.flatMap((p, i) => [i ? h('span.word-to', 'and') : null, ...name(p)]);
    return h(
      'article.word',
      { class: before ? 'goes-on' : '' },
      before ? null : h('header.word-head', name(word.from), h('span.word-to', 'to'), to, h('time.word-time.tnum', timeOf(word.at))),
      word.first ? h('p.word-note', 'First view, written before reading what the others think') : null,
      h('div.word-text.selectable', { dir: 'auto' }, renderMarkdown(word.text)),
      (word.unread || []).map((p) => h('p.word-note', `${p.title} ended before reading this`))
    );
  };

  const who = h('button.btn.quiet.sm.word-who', { type: 'button', 'aria-haspopup': 'menu', onclick: () => {
    const pick = (key) => () => {
      only = key;
      atEnd = true;
      draw();
    };
    showMenu(who, [{ label: 'Everyone', checked: !only, run: pick('') }, { separator: true }, ...peopleOf(wordsOf(shownOf)).map((p) => ({ label: p.title, detail: p.id ? p.name : '', checked: only === p.key, run: pick(p.key) }))], { label: 'Whose messages' });
  } });
  const whose = h('span.truncate', { dir: 'auto' });
  who.append(icon('users', 14), whose, icon('chevron-down', 14));
  const list = h('div.word-list', { role: 'log', 'aria-label': 'What they write to each other', 'aria-live': 'off' });
  const none = h('p.look-none', 'Nothing yet. What they write to each other appears here.');
  const scroller = h('div.look-scroll', { tabindex: '0', role: 'region', 'aria-label': 'Messages' }, none, list);
  const jump = h('button.btn.jump', { type: 'button', inert: true, onclick: () => { toEnd(); scroller.focus({ preventScroll: true }); } }, icon('arrow-down', 14), 'Jump to latest');
  const el = h('div.look-job.look-words.hidden', h('div.look-tools', who), h('div.look-frame', scroller, jump));

  function drawJump() {
    jump.classList.toggle('shown', !atEnd);
    jump.inert = atEnd;
  }

  function toEnd() {
    atEnd = true;
    scroller.scrollTop = scroller.scrollHeight;
    drawJump();
  }

  function draw() {
    cancelAnimationFrame(frame);
    frame = 0;
    if (!shownOf) return;
    const all = wordsOf(shownOf);
    const people = peopleOf(all);
    if (only && !people.some((p) => p.key === only)) only = '';
    whose.textContent = only ? people.find((p) => p.key === only).title : 'Everyone';
    who.classList.toggle('hidden', people.length < 3);
    const words = wordsWith(all, only);
    const keep = new Set(words.map((w) => w.id));
    for (const [id, { el: old }] of rows) if (!keep.has(id)) (old.remove(), rows.delete(id));
    let at = list.firstChild;
    words.forEach((word, i) => {
      const before = sameWay(words[i - 1], word);
      const look = `${before}${(word.unread || []).length}`;
      const had = rows.get(word.id);
      if (had && had.look === look) return void (at = had.el.nextSibling);
      const made = row(word, before);
      if (had) had.el.replaceWith(made);
      else list.insertBefore(made, at);
      rows.set(word.id, { el: made, look });
      at = made.nextSibling;
    });
    none.classList.toggle('hidden', words.length > 0);
    if (atEnd) toEnd();
    drawJump();
  }

  let before = 0;
  scroller.addEventListener('scroll', () => {
    const left = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    if (scroller.scrollTop < before - 1 && left > 4) atEnd = false;
    if (left <= 4) atEnd = true;
    before = scroller.scrollTop;
    drawJump();
  }, { passive: true });
  el.addEventListener('click', (ev) => {
    const link = ev.target.closest('.word-text [data-link], .word-text .code-copy');
    if (!link) return;
    ev.preventDefault();
    if (link.dataset.link) window.meccha.openExternal(link.dataset.link).catch(() => {});
    else {
      window.meccha.clipboardWrite(decodeURIComponent(link.dataset.code || '')).catch(() => {});
      toast('Code copied');
    }
  });
  on('words', ({ chatId }) => {
    if (shownOf && shownOf.id === chatId && !frame) frame = requestAnimationFrame(draw);
  });

  return {
    el,
    /** Show those of the open chat, or nothing. */
    show(on) {
      el.classList.toggle('hidden', !on);
      const chat = on ? currentChat() : null;
      if (chat === shownOf) return;
      shownOf = chat;
      only = '';
      atEnd = true;
      rows.clear();
      list.replaceChildren();
      draw();
    },
  };
}
