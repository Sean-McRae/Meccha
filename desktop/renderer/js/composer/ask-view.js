// Where Meccha asks: above the message box, one question at a time. What will
// happen comes first, what cannot be taken back before that, then the whole of
// it, then the answers with their letters. Only an answer given here answers:
// a message never does, nor time passing. The rules are in ask-rules.js.
import { state, currentChat } from '../state.js';
import { on } from '../bus.js';
import { action } from '../actions.js';
import * as engine from '../chat/engine.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { revealButton } from '../ui/reveal.js';
import { keysEl } from '../ui/keys.js';
import { focusHome } from '../ui/focus.js';
import { menuIsOpen } from '../ui/menu.js';
import { say } from '../ui/say.js';
import { renderMarkdown } from '../chat/markdown.js';
import { toast } from '../ui/toast.js';
import { voice } from '../voice.js';
import { isMouseAsk } from '../activity.js';
import { askBody, warningsEl, withCode } from './ask-body.js';
import { LONE_MS, SEEN_MS, answersOf, askWords, canClose, choicesOf, inputOption, isAnswered, isBeforehand, isRisky, loneLetter, openAsks, optionsOf, pick, revealHidden, takesWords } from './ask-rules.js';

const given = new Map(); // ask id → what is filled in so far: { note, noteOpen, at, picked }
const fill = (ask) => {
  if (!given.has(ask.id)) given.set(ask.id, { note: '', noteOpen: false, at: 0, picked: [] });
  return given.get(ask.id);
};

/**
 * createAsks({ input, type }) → { el, waiting, focus }
 * input: the message box; type(text): put this at its cursor and go there.
 */
export function createAsks({ input, type }) {
  const el = h('section.ask.hidden', { role: 'group', tabindex: '-1' });
  let shown = null; // the ask on screen
  let since = 0; // when it came on screen
  let keys = null;
  let timer = null;
  let sending = '';
  let line = null; // { id, el }: the field for one line of text; only it knows what is typed

  const chat = () => currentChat();
  // The one for the mouse stands in the line of what Meccha does (control-line.js).
  const list = () => openAsks((chat() || {}).asks).filter((a) => !isMouseAsk(a));
  const mouse = () => document.querySelector('.control-line:not(.hidden) .control-allow:not(.hidden)');
  const early = () => performance.now() - since < SEEN_MS;

  async function send(answer) {
    const ask = shown;
    if (!ask || sending === ask.id || ask.answering) return;
    clearTimeout(timer);
    sending = ask.id;
    el.classList.add('answering');
    el.setAttribute('aria-busy', 'true');
    let res;
    try {
      res = answer ? await engine.answer(chat().id, ask.id, answer) : (engine.stop(chat().id), { ok: true });
    } catch (err) {
      res = { error: String((err && err.message) || err) };
    }
    sending = '';
    if (!res || res.error) {
      el.classList.remove('answering');
      el.removeAttribute('aria-busy');
      toast((res && res.error) || 'The answer did not arrive. Try again.', { tone: 'error' });
      return;
    }
    given.delete(ask.id);
    if (line) line.el.value = '';
    line = null;
    if (shown === ask) draw();
  }

  // Denying what Meccha asks has no meaning; stopping the turn has.
  const halt = () => send(canClose(shown) ? { choice: 'deny' } : shown.kind === 'question' ? null : { choice: 'stop' });

  // ── Yes, no ──

  function openNote(on) {
    fill(shown).noteOpen = on;
    drawAnswers();
    (on ? el.querySelector('.ask-note') : el.querySelector('[data-choice="deny"]')).focus({ preventScroll: true });
  }

  function choose(choice) {
    if (choice === 'deny' && !isBeforehand(shown)) openNote(true);
    else send({ choice });
  }

  const deny = () => {
    const note = fill(shown).note.trim();
    send(note ? { choice: 'deny', note } : { choice: 'deny' });
  };

  function yesNo(ask) {
    const mine = fill(ask);
    return choicesOf(ask).map(({ choice, key, label, detail, quiet }) => {
      if (choice === 'deny' && mine.noteOpen) {
        const note = h('input.field.ask-note', { type: 'text', dir: 'auto', autocomplete: 'off', placeholder: 'What should Meccha do instead? You can leave this empty.', 'aria-label': `${label}. What should Meccha do instead? You can leave this empty.` });
        note.value = mine.note;
        note.addEventListener('input', () => (mine.note = note.value));
        return h('div.ask-no', note, h('button.btn', { type: 'button', onclick: deny }, 'Send no'), h('button.btn.quiet', { type: 'button', onclick: () => openNote(false) }, 'Back'));
      }
      return h('button.ask-choice', { type: 'button', dataset: { choice }, class: quiet ? 'quiet' : '', onclick: () => choose(choice) }, h('span', withCode(revealHidden(label)), detail ? h('span.ask-option-detail', revealHidden(detail)) : null), isRisky(ask) ? h('span.ask-enter', keysEl('enter')) : null, keysEl(key));
    });
  }

  // ── One line of text ──

  function typed(ask) {
    if (!line || line.id !== ask.id) {
      line = {
        id: ask.id,
        el: h('input.field.ask-line', { type: ask.secret ? 'password' : 'text', dir: 'auto', autocomplete: 'off', spellcheck: 'false', placeholder: 'Your answer', 'aria-labelledby': 'ask-title ask-prompt' }),
      };
      // Dots also where the program cannot tell whether it is a secret: a name can be seen while it is typed.
      line.box = ask.secret ? h('div.with-button', line.el, revealButton(line.el, 'what you type')) : line.el;
    }
    return [
      h('div.ask-foot', line.box, h('button.btn.primary', { type: 'button', onclick: () => send({ text: line.el.value }) }, 'Send')),
      ask.secret ? h('p.ask-by.ask-kept', icon('lock', 12), 'Goes straight to the program. It is not kept here.') : null,
    ];
  }

  // ── Questions ──

  function question(ask) {
    const mine = fill(ask);
    const all = ask.questions || [];
    const at = Math.min(mine.at, Math.max(0, all.length - 1));
    const q = all[at] || { question: ask.title, options: [], multi: false };
    const now = () => mine.picked[at] || { labels: [], other: '' };
    const answers = () => answersOf(all, mine.picked);
    const last = at === all.length - 1;
    const step = (to) => {
      mine.at = to;
      redraw(true);
    };
    const go = () => {
      if (!isAnswered(answers()[at], q)) return;
      if (last) send({ answers: answers() });
      else step(at + 1);
    };
    const next = h('button.btn.primary', { type: 'button', onclick: go }, last ? 'Send' : 'Next');
    const own = h('input.field.ask-own', { type: q.secret ? 'password' : 'text', dir: 'auto', autocomplete: 'off', placeholder: (q.options || []).length ? 'Something else' : 'Your answer', 'aria-label': (q.options || []).length ? 'Something else, in your own words' : 'Your answer' });
    own.value = now().other;
    const rows = optionsOf(ask, q).map((o, i) =>
      h(
        'button.ask-option',
        { type: 'button', role: q.multi ? 'checkbox' : 'radio', dataset: { label: o.label }, onclick: () => take(o.label) },
        h('span.ask-tick', icon('check', 12, 3)),
        h('span.ask-option-text', h('span', revealHidden(o.label), o.current ? h('span.badge', 'In use') : null), o.description ? h('span.ask-option-detail', revealHidden(o.description)) : null),
        i < 9 ? keysEl(String(i + 1)) : null
      )
    );
    const mark = () => {
      const { labels, other } = now();
      for (const row of rows) row.setAttribute('aria-checked', String(labels.includes(row.dataset.label)));
      if (own.value !== other) own.value = other;
      const takes = inputOption(q, labels);
      own.classList.toggle('hidden', !takesWords(q, labels));
      next.classList.toggle('hidden', !q.multi && !takesWords(q, labels)); // the choice itself is the answer
      if (takes) Object.assign(own, { placeholder: takes.input.placeholder || takes.label, type: takes.input.secret ? 'password' : 'text' });
      next.disabled = !isAnswered(answers()[at], q);
    };
    const take = (label) => {
      mine.picked[at] = pick(now(), label, q.multi);
      mark();
      // One choice is the answer; with several the person says when it is all.
      if (inputOption(q, now().labels)) own.focus({ preventScroll: true });
      else if (!q.multi) go();
    };
    own.addEventListener('input', () => {
      mine.picked[at] = { labels: q.multi || !own.value.trim() || inputOption(q, now().labels) ? now().labels : [], other: own.value };
      mark();
    });
    mark();
    const body = [
      ask.text && at === 0 ? h('div.ask-plan.selectable', renderMarkdown(String(ask.text))) : null,
      q.header && all.length > 1 ? h('p.ask-by', q.header) : null,
      h('p.ask-question.selectable', { id: 'ask-question', dir: 'auto' }, revealHidden(q.question)),
    ];
    const choices = [
      rows.length ? h('div.ask-options', { role: q.multi ? 'group' : 'radiogroup', 'aria-labelledby': 'ask-question' }, rows) : null,
      h('div.ask-foot', own, at ? h('button.btn.quiet', { type: 'button', onclick: () => step(at - 1) }, 'Back') : null, next),
    ];
    return { body, choices, take, aside: all.length > 1 ? `Question ${at + 1} of ${all.length}` : q.multi ? 'Choose any number' : '' };
  }

  // ── Drawing ──

  let takeOption = null;

  function drawAnswers() {
    const foot = el.querySelector('.ask-answers');
    foot.replaceChildren(...yesNo(shown));
  }

  function redraw(keepFocus = false) {
    const had = keepFocus || el.contains(document.activeElement);
    const ask = shown;
    const words = askWords(ask);
    const waiting = list();
    const q = ask.kind === 'question' ? question(ask) : null;
    takeOption = q && q.take;
    const folder = (chat() || {}).workspace || state.activeWorkspace;
    const text = ask.kind === 'input';
    const body = text
      ? [words.by ? h('p.ask-by', words.by) : null, ask.text ? h('div.ask-plan.selectable', renderMarkdown(String(ask.text))) : null, h('p.ask-question.selectable', { id: 'ask-prompt', dir: 'auto' }, revealHidden(ask.prompt || (ask.secret ? 'It asks for a password.' : 'It asks for a line of text.')))]
      : q
      ? [words.by ? h('p.ask-by', words.by) : null, ...q.body]
      : [
          words.by ? h('p.ask-by', words.by) : null,
          warningsEl(words.warnings),
          ...askBody(ask, folder),
          words.said ? h('p.ask-said.selectable', h('span', 'Meccha says: '), revealHidden(words.said)) : null,
          words.why ? h('p.ask-by', withCode(revealHidden(words.why))) : null,
        ];
    const scroll = h('div.ask-body', { id: 'ask-body', class: ask.kind }, body.filter(Boolean));
    const toEnd = () => scroll.classList.toggle('end', scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 2);
    scroll.addEventListener('scroll', toEnd, { passive: true });
    clear(el).append(
      h(
        'header.ask-head',
        icon(words.icon, 16),
        h('h2', { id: 'ask-title', dir: 'auto' }, q && !ask.title ? 'Meccha asks' : revealHidden(words.title)),
        q && q.aside ? h('span.ask-aside', q.aside) : null,
        h('span.grow'),
        waiting.length > 1 ? h('span.badge.tnum', { 'aria-label': `The first of ${waiting.length} that wait` }, `1 of ${waiting.length}`) : null,
        // While a reply is written Stop is in the message box, once. A helper in the background may ask when none is.
        canClose(ask) || !engine.isRunning(chat().id) ? h('button.btn.quiet.sm', { type: 'button', dataset: { tip: canClose(ask) ? 'Close without an answer' : 'Say no and stop', keys: 'escape', tipSide: 'top' }, onclick: halt }, canClose(ask) ? 'Close' : 'Stop') : null
      ),
      scroll,
      h('div.ask-more', { 'aria-hidden': 'true' }, icon('chevron-down', 12), 'More below'),
      h('div.ask-answers', { class: ask.kind }, (text ? typed(ask) : q ? q.choices : yesNo(ask)).filter(Boolean))
    );
    el.setAttribute('aria-labelledby', 'ask-title');
    el.setAttribute('aria-describedby', 'ask-body');
    el.classList.toggle('answering', !!ask.answering || sending === ask.id);
    // Only what scrolls needs the keyboard to get to it.
    if (scroll.scrollHeight > scroll.clientHeight + 1) Object.assign(scroll, { tabIndex: 0 });
    scroll.classList.toggle('more', scroll.scrollHeight > scroll.clientHeight + 1);
    toEnd();
    if (had) focus();
  }

  const first = () => el.querySelector('.ask-choice, .ask-option, .ask-own, .ask-note, .ask-line');
  /** With a warning the card itself has the keyboard: Enter, meant for something else, does nothing. */
  const focus = () => {
    const to = shown && isRisky(shown) && !el.querySelector('.ask-note') ? el : first();
    if (to) to.focus({ preventScroll: true });
  };

  /** Whether the question may take the keyboard: nobody is in the middle of something. */
  const free = () => {
    const at = document.activeElement;
    if (menuIsOpen() || document.querySelector('dialog[open]') || voice.active) return false;
    if (at === input) return !input.value;
    return !at || at === document.body || el.contains(at);
  };

  function draw() {
    const waiting = list();
    const next = waiting.find((a) => a.id !== sending && !a.answering) || waiting[0] || null;
    if (next && shown && next.id === shown.id) {
      // The same one, with another count or on its way.
      const count = el.querySelector('.ask-head > .badge');
      if (!!count !== waiting.length > 1 || (count && count.textContent !== `1 of ${waiting.length}`)) redraw();
      shown = next;
      el.classList.toggle('answering', !!next.answering || sending === next.id);
      return;
    }
    const had = el.contains(document.activeElement);
    clearTimeout(timer);
    if (shown && !waiting.some((a) => a.id === shown.id)) given.delete(shown.id); // closed elsewhere
    if (!next || (line && line.id !== next.id)) line = null;
    shown = next;
    el.classList.toggle('hidden', !next);
    if (!next) {
      clear(el);
      if (had) focusHome();
      return;
    }
    const take = had || free();
    since = performance.now();
    keys = loneLetter({ letters: next.kind === 'question' || next.kind === 'input' ? '' : choicesOf(next).map((c) => c.key).join(''), since });
    redraw();
    el.classList.remove('new');
    void el.offsetWidth; // start the animation again
    el.classList.add('new');
    if (take) focus();
    else say(`Meccha asks: ${askWords(next).title}. Your answer is above the message box.`);
  }

  // ── The keyboard ──

  el.addEventListener('keydown', (ev) => {
    if (!shown || ev.isComposing || ev.defaultPrevented) return;
    const inField = ev.target.tagName === 'INPUT';
    if (ev.key === 'Escape') {
      ev.preventDefault();
      ev.stopPropagation();
      if (inField && ev.target.classList.contains('ask-note')) openNote(false);
      else halt();
      return;
    }
    if (ev.key === 'Enter' && inField) {
      ev.preventDefault();
      if (ev.target.classList.contains('ask-note')) deny();
      else el.querySelector('.ask-foot .btn.primary').click();
      return;
    }
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      if (ev.target.classList.contains('ask-body')) return; // it scrolls
      ev.preventDefault();
      const rows = [...el.querySelectorAll('.ask-choice, .ask-option, .ask-own:not(.hidden), .ask-note, .ask-line')];
      const at = rows.indexOf(ev.target);
      if (at < 0) rows[ev.key === 'ArrowDown' ? 0 : rows.length - 1].focus();
      else rows[(at + (ev.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length].focus();
      return;
    }
    if (inField) return;
    if ((ev.key === 'Enter' || ev.key === ' ') && early()) {
      ev.preventDefault(); // meant for what was there a moment ago
      return;
    }
    if (ev.key === 'Enter' && ev.target.tagName === 'BUTTON') {
      ev.preventDefault();
      if (!ev.repeat) ev.target.click(); // a key held down answers one question, not the next too
      return;
    }
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (ev.key.length !== 1 || ev.key === ' ') {
      const text = keys.drop();
      if (text) clearTimeout(timer);
      return;
    }
    ev.preventDefault();
    ev.stopPropagation();
    if (takeOption && /^[1-9]$/.test(ev.key) && !early()) {
      const option = el.querySelectorAll('.ask-option')[+ev.key - 1];
      if (option) option.click();
      return;
    }
    clearTimeout(timer);
    const hit = keys.press(ev.key, performance.now());
    if (!hit) return;
    if (hit.type) {
      type(hit.type);
      return;
    }
    const choice = choicesOf(shown).find((c) => c.key === hit.wait);
    const row = el.querySelector(`[data-choice="${choice.choice}"]`);
    if (row) row.focus();
    const asked = shown;
    timer = setTimeout(() => {
      // With a warning a letter only chooses the row; Enter says it.
      if (shown === asked && keys.settle(performance.now()) && !isRisky(asked)) choose(choice.choice);
    }, LONE_MS + 10);
  });
  // The keyboard went elsewhere: the letter was no answer.
  el.addEventListener('focusout', (ev) => {
    if (!keys || el.contains(ev.relatedTarget)) return;
    keys.drop();
    clearTimeout(timer);
  });

  on('ask', (chatId) => chat() && chatId === chat().id && draw());
  on('chat', () => {
    shown = null;
    draw();
  });
  action({ id: 'ask.focus', title: 'Go to Meccha’s question', group: 'Chat', icon: 'circle-help', keys: 'mod+shift+a', when: () => !!shown || !!mouse(), run: () => (shown ? focus() : mouse().focus()) });
  draw();
  return { el, waiting: () => !!shown, focus };
}
