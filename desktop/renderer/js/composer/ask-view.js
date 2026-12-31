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
import { keysEl } from '../ui/keys.js';
import { focusHome } from '../ui/focus.js';
import { menuIsOpen } from '../ui/menu.js';
import { say } from '../ui/say.js';
import { toast } from '../ui/toast.js';
import { voice } from '../voice.js';
import { askBody, warningsEl } from './ask-body.js';
import { LONE_MS, SEEN_MS, answersOf, askWords, choicesOf, isAnswered, loneLetter, openAsks, pick, revealHidden } from './ask-rules.js';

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
  const el = h('section.ask.hidden', { role: 'group' });
  let shown = null; // the ask on screen
  let since = 0; // when it came on screen
  let keys = null;
  let timer = null;
  let sending = '';

  const chat = () => currentChat();
  const list = () => openAsks((chat() || {}).asks);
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
    if (shown === ask) draw();
  }

  // Denying a question has no meaning; stopping the turn has.
  const halt = () => send(shown.kind === 'question' ? null : { choice: 'stop' });

  // ── Yes, no ──

  function openNote(on) {
    fill(shown).noteOpen = on;
    drawAnswers();
    (on ? el.querySelector('.ask-note') : el.querySelector('[data-choice="deny"]')).focus({ preventScroll: true });
  }

  function choose(choice) {
    if (choice === 'deny') openNote(true);
    else send({ choice });
  }

  const deny = () => {
    const note = fill(shown).note.trim();
    send(note ? { choice: 'deny', note } : { choice: 'deny' });
  };

  function yesNo(ask) {
    const mine = fill(ask);
    return choicesOf(ask).map(({ choice, key, label }) => {
      if (choice === 'deny' && mine.noteOpen) {
        const note = h('input.field.ask-note', { type: 'text', dir: 'auto', autocomplete: 'off', placeholder: 'What should Meccha do instead? You can leave this empty.', 'aria-label': `${label}. What should Meccha do instead? You can leave this empty.` });
        note.value = mine.note;
        note.addEventListener('input', () => (mine.note = note.value));
        return h('div.ask-no', note, h('button.btn', { type: 'button', onclick: deny }, 'Send no'), h('button.btn.quiet', { type: 'button', onclick: () => openNote(false) }, 'Back'));
      }
      return h('button.ask-choice', { type: 'button', dataset: { choice }, class: choice === 'allow' || (choice === 'always' && ask.kind === 'plan') ? 'yes' : '', onclick: () => choose(choice) }, h('span', label), keysEl(key));
    });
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
      if (!isAnswered(answers()[at])) return;
      if (last) send({ answers: answers() });
      else step(at + 1);
    };
    const next = h('button.btn.primary', { type: 'button', onclick: go }, last ? 'Send' : 'Next');
    const own = h('input.field.ask-own', { type: 'text', dir: 'auto', autocomplete: 'off', placeholder: (q.options || []).length ? 'Something else' : 'Your answer', 'aria-label': (q.options || []).length ? 'Something else, in your own words' : 'Your answer' });
    own.value = now().other;
    const rows = (q.options || []).map((o, i) =>
      h(
        'button.ask-option',
        { type: 'button', role: q.multi ? 'checkbox' : 'radio', dataset: { label: o.label }, onclick: () => take(o.label) },
        h('span.ask-tick', icon('check', 12, 3)),
        h('span.ask-option-text', h('span', revealHidden(o.label)), o.description ? h('span.ask-option-detail', revealHidden(o.description)) : null),
        i < 9 ? keysEl(String(i + 1)) : null
      )
    );
    const mark = () => {
      const { labels, other } = now();
      for (const row of rows) row.setAttribute('aria-checked', String(labels.includes(row.dataset.label)));
      if (own.value !== other) own.value = other;
      next.disabled = !isAnswered(answers()[at]);
    };
    const take = (label) => {
      mine.picked[at] = pick(now(), label, q.multi);
      mark();
      // One choice is the answer; with several the person says when it is all.
      if (!q.multi) go();
    };
    own.addEventListener('input', () => {
      mine.picked[at] = { labels: q.multi || !own.value.trim() ? now().labels : [], other: own.value };
      mark();
    });
    mark();
    const body = [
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
    foot.replaceChildren(...(shown.kind === 'question' ? question(shown).choices : yesNo(shown)).filter(Boolean));
  }

  function redraw(keepFocus = false) {
    const had = keepFocus || el.contains(document.activeElement);
    const ask = shown;
    const words = askWords(ask);
    const waiting = list();
    const q = ask.kind === 'question' ? question(ask) : null;
    takeOption = q && q.take;
    const folder = (chat() || {}).workspace || state.activeWorkspace;
    const body = q
      ? [words.by ? h('p.ask-by', words.by) : null, ...q.body]
      : [
          words.by ? h('p.ask-by', words.by) : null,
          warningsEl(words.warnings),
          ...askBody(ask, folder),
          words.said ? h('p.ask-said.selectable', h('span', 'Meccha says: '), revealHidden(words.said)) : null,
          words.why ? h('p.ask-by', words.why) : null,
        ];
    const scroll = h('div.ask-body', { id: 'ask-body', class: ask.kind }, body.filter(Boolean));
    clear(el).append(
      h(
        'header.ask-head',
        icon(words.icon, 16),
        h('h2', { id: 'ask-title', dir: 'auto' }, q && !ask.title ? 'Meccha asks' : revealHidden(words.title)),
        q && q.aside ? h('span.ask-aside', q.aside) : null,
        h('span.grow'),
        waiting.length > 1 ? h('span.badge.tnum', { 'aria-label': `The first of ${waiting.length} that wait` }, `1 of ${waiting.length}`) : null,
        h('button.btn.quiet.sm', { type: 'button', dataset: { tip: 'Say no and stop the reply', keys: 'escape', tipSide: 'top' }, onclick: halt }, 'Stop')
      ),
      scroll,
      h('div.ask-answers', { class: ask.kind }, (q ? q.choices : yesNo(ask)).filter(Boolean))
    );
    el.setAttribute('aria-labelledby', 'ask-title');
    el.setAttribute('aria-describedby', 'ask-body');
    el.classList.toggle('answering', !!ask.answering || sending === ask.id);
    // Only what scrolls needs the keyboard to get to it.
    if (scroll.scrollHeight > scroll.clientHeight + 1) Object.assign(scroll, { tabIndex: 0 });
    scroll.classList.toggle('more', scroll.scrollHeight > scroll.clientHeight + 1);
    if (had) focus();
  }

  const first = () => el.querySelector('.ask-choice, .ask-option, .ask-own, .ask-note');
  const focus = () => first() && first().focus({ preventScroll: true });

  /** Whether the question may take the keyboard: nobody is in the middle of something. */
  const free = () => {
    const at = document.activeElement;
    if (menuIsOpen() || document.querySelector('dialog[open]') || voice.active || voice.busy) return false;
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
    shown = next;
    el.classList.toggle('hidden', !next);
    if (!next) {
      clear(el);
      if (had) focusHome();
      return;
    }
    const take = had || free();
    since = performance.now();
    keys = loneLetter({ letters: next.kind === 'question' ? '' : choicesOf(next).map((c) => c.key).join(''), since });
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
      const rows = [...el.querySelectorAll('.ask-choice, .ask-option, .ask-own, .ask-note')];
      const at = rows.indexOf(ev.target);
      rows[(at + (ev.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length].focus();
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
    timer = setTimeout(() => shown === asked && keys.settle(performance.now()) && choose(choice.choice), LONE_MS + 10);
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
  action({ id: 'ask.focus', title: 'Go to Meccha’s question', group: 'Chat', icon: 'circle-help', keys: 'mod+shift+a', when: () => !!shown, run: focus });
  draw();
  return { el, waiting: () => !!shown, focus };
}
