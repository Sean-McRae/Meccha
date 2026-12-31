// A question the Meccha program asks while a setting is changed: what a plugin
// would start, what a folder brings, which language. Only a press on an answer
// answers it; closing the dialog says no.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { withCode, warningsEl } from '../composer/ask-body.js';
import { openDialog } from '../ui/dialog.js';
import { askWords, choicesOf, optionsOf } from '../composer/ask-rules.js';

const NO = { choice: 'deny' };
const paragraphs = (text) => String(text || '').split(/\n{2,}/).map((p) => p.trim()).filter(Boolean).map((p) => h('p.selectable.q-words', p));

/** → { answer: a promise of what goes into liveAnswer (null: it closed by itself), close() } */
export function askDialog(ask) {
  let gone = false;
  let dialog = null;
  const shown = (spec) => new Promise((resolve) => {
    if (gone) return resolve(null);
    dialog = openDialog({ className: 'set-ask', ...spec((value) => dialog.closeWith(value)), onClose: (value) => resolve(value === undefined ? NO : value) });
    return undefined;
  });
  const steps = ask.kind === 'question' ? questions : ask.kind === 'input' ? input : permission;
  return {
    answer: steps(ask, shown).then((given) => (gone ? null : given)),
    close: () => {
      gone = true;
      if (dialog && dialog.open) dialog.closeWith(NO);
    },
  };
}

function permission(ask, shown) {
  const { command, file_path: file } = ask.input || {};
  const words = askWords(ask);
  const ways = choicesOf(ask);
  const label = (choice) => ways.find((w) => w.choice === choice).label;
  return shown(() => ({
    title: words.title,
    body: [warningsEl(words.warnings), ...paragraphs(ask.text), command || file ? h('pre.selectable.q-code', String(command || file)) : null, words.why ? h('p.selectable.q-words', withCode(words.why)) : null, ...ways.filter((w) => w.detail).map((w) => h('p.selectable.q-words', w.detail))].filter(Boolean),
    actions: [
      { label: label('deny'), value: NO, autofocus: true },
      ask.always ? { label: label('always').replaceAll('`', ''), value: { choice: 'always' } } : null,
      { label: label('allow'), kind: 'primary', value: { choice: 'allow' } },
    ].filter(Boolean),
  }));
}

function input(ask, shown) {
  const field = h('input.field', { type: ask.secret ? 'password' : 'text', autocomplete: 'off', spellcheck: 'false', 'aria-label': ask.prompt || ask.title || 'Answer' });
  return shown((close) => {
    const send = () => (field.value.trim() ? close({ text: field.value }) : field.focus());
    field.addEventListener('keydown', (ev) => ev.key === 'Enter' && send());
    return {
      title: ask.title || ask.prompt || 'Meccha asks',
      body: [ask.title && ask.prompt ? h('p.q-words', ask.prompt) : null, field].filter(Boolean),
      actions: [{ label: 'Cancel', value: NO }, { label: 'OK', kind: 'primary', run: () => { send(); return false; } }],
    };
  }).finally(() => { field.value = ''; });
}

async function questions(ask, shown) {
  const answers = [];
  for (const q of ask.questions || []) {
    const given = await shown((close) => question(ask, q, close));
    if (!given || given.choice) return given;
    answers.push(given);
  }
  return { answers };
}

function question(ask, q, close) {
  const chosen = new Set();
  const own = h('input.field', { type: 'text', autocomplete: 'off', spellcheck: 'false' });
  const ownRow = h('div.q-own.hidden', own, h('button.btn.primary', { type: 'button', onclick: () => sendOwn() }, 'OK'));
  let ownFor = '';
  const sendOwn = () => {
    if (!own.value.trim()) return own.focus();
    return close({ labels: ownFor ? [ownFor] : [], other: own.value });
  };
  own.addEventListener('keydown', (ev) => ev.key === 'Enter' && sendOwn());
  const askOwn = (label, { placeholder = '', secret = false } = {}) => {
    ownFor = label;
    own.type = secret ? 'password' : 'text';
    own.placeholder = placeholder;
    own.setAttribute('aria-label', label || 'Your own answer');
    ownRow.classList.remove('hidden');
    own.focus();
  };
  const option = (o) => {
    const button = h('button.q-choice', {
      type: 'button',
      'aria-pressed': q.multi ? 'false' : null,
      'aria-current': o.current ? 'true' : null,
      onclick: () => {
        if (o.input) return askOwn(o.label, o.input);
        if (!q.multi) return close({ labels: [o.label] });
        const on = !chosen.has(o.label);
        chosen[on ? 'add' : 'delete'](o.label);
        return button.setAttribute('aria-pressed', String(on));
      },
    }, h('span.q-choice-words', h('span.q-choice-label', o.label), o.description ? h('span.q-choice-detail', o.description) : null), h('span.q-choice-mark', icon('check', 16)));
    return button;
  };
  const free = q.other === undefined || q.other === true;
  const options = optionsOf({ kind: 'question' }, q);
  // Only one thing to say to it: that is its button.
  const only = options.length === 1 && !q.multi && !free && !options[0].input ? options[0] : null;
  return {
    title: ask.title || q.question || 'Meccha asks',
    body: [
      ...paragraphs(ask.text),
      ...(ask.title ? paragraphs(q.question) : []),
      only ? (only.description ? h('p.q-words', only.description) : null) : h('div.q-choices', { role: 'group', 'aria-label': q.question || ask.title }, options.map(option)),
      free ? h('button.btn.sm.quiet', { type: 'button', onclick: () => askOwn('') }, 'Something else') : null,
      ownRow,
    ].filter(Boolean),
    actions: [
      { label: 'Cancel', value: NO, autofocus: true },
      q.multi ? { label: 'OK', kind: 'primary', run: () => { if (chosen.size) close({ labels: [...chosen] }); return false; } } : null,
      only ? { label: only.label, kind: 'primary', value: { labels: [only.label] } } : null,
    ].filter(Boolean),
  };
}
