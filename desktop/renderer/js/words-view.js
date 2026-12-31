// What Meccha and its helpers write to each other, as one conversation in
// place of the chat: who, to whom, and when. One person at a time if wanted.
import { currentChat } from './state.js';
import { on } from './bus.js';
import { h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu } from './ui/menu.js';
import { toast } from './ui/toast.js';
import { renderMarkdown } from './chat/markdown.js';
import { FIRST_VIEW, peopleOf, whoIs, wordsOf, wordsWith } from './chat/words.js';

const timeOf = (at) => new Date(at).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
const sameWay = (a, b) => !!a && a.from === b.from && a.all === b.all && a.to.join() === b.to.join();

/** `open(id)` shows the session of a helper. */
export function wordsView(open) {
  let shownOf = null; // the chat
  let only = ''; // whose words are shown
  let atEnd = true;
  let frame = 0;
  const rows = new Map(); // key of a word -> { el, look }

  const who = (key) => whoIs(shownOf, key);
  const name = (key) => {
    const { id, title } = who(key);
    return id ? h('button.word-name.truncate', { type: 'button', dir: 'auto', title, onclick: () => open(id) }, title) : h('span.word-name.truncate', title);
  };
  const row = (word, before) => {
    const to = word.all ? [h('span.word-name', 'everyone')] : word.to.flatMap((key, i) => [i ? h('span.word-to', 'and') : null, name(key)]);
    return h(
      'article.word',
      { class: before ? 'goes-on' : '' },
      before ? null : h('header.word-head', name(word.from), h('span.word-to', 'to'), to, h('time.word-time.tnum', timeOf(word.at))),
      word.first ? h('p.word-note', FIRST_VIEW) : null,
      h('div.word-text.selectable', { dir: 'auto' }, renderMarkdown(word.text)),
      word.unread.map((key) => h('p.word-note', `${who(key).title} ended before reading this`))
    );
  };

  const pick = h('button.btn.quiet.sm.word-who', { type: 'button', 'aria-haspopup': 'menu', onclick: () => {
    const onlyOf = (key) => () => {
      only = key;
      atEnd = true;
      draw();
    };
    showMenu(pick, [{ label: 'Everyone', checked: !only, run: onlyOf('') }, { separator: true }, ...peopleOf(shownOf, wordsOf(shownOf)).map((p) => ({ label: p.title, checked: only === p.key, run: onlyOf(p.key) }))], { label: 'Whose messages' });
  } });
  const whose = h('span.truncate', { dir: 'auto' });
  pick.append(icon('users', 14), whose, icon('chevron-down', 14));
  const list = h('div.word-list', { role: 'log', 'aria-label': 'What they write to each other', 'aria-live': 'off' });
  const none = h('p.look-none', 'Nothing yet. What they write to each other appears here.');
  const scroller = h('div.look-scroll', { tabindex: '0', role: 'region', 'aria-label': 'Messages' }, none, list);
  const jump = h('button.btn.jump', { type: 'button', inert: true, onclick: () => { toEnd(); scroller.focus({ preventScroll: true }); } }, icon('arrow-down', 14), 'Jump to latest');
  const el = h('div.look-job.look-words.hidden', h('div.look-tools', pick), h('div.look-frame', scroller, jump));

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
    const people = peopleOf(shownOf, all);
    if (only && !people.some((p) => p.key === only)) only = '';
    whose.textContent = only ? people.find((p) => p.key === only).title : 'Everyone';
    pick.classList.toggle('hidden', people.length < 3);
    const words = wordsWith(all, only);
    const keep = new Set(words.map((w) => w.key));
    for (const [id, { el: old }] of rows) if (!keep.has(id)) (old.remove(), rows.delete(id));
    const titles = new Map(people.map((p) => [p.key, p.title]));
    let at = list.firstChild;
    words.forEach((word, i) => {
      const before = sameWay(words[i - 1], word);
      const look = [before, ...[word.from, ...word.to, ...word.unread].map((key) => titles.get(key))].join('\n');
      const had = rows.get(word.key);
      if (had && had.look === look) return void (at = had.el.nextSibling);
      const made = row(word, before);
      if (had) had.el.replaceWith(made);
      else list.insertBefore(made, at);
      rows.set(word.key, { el: made, look });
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
