// What a question from Meccha is made of, and which keys answer it. No page
// here: ask-view.js draws it, scripts/asks.test.js checks it.

/** An ask is not answered by a key pressed before it could be read. */
export const SEEN_MS = 700;
/** A letter answers only when no other key follows it for this long. */
export const LONE_MS = 420;

/**
 * Letters typed while a question is up. A letter that stands alone is an
 * answer; the start of a word is not, and goes where it was meant to go.
 *
 *   press(key, at) → { type: text } for the message box, { wait: letter }, or null
 *   settle(at)     → the letter that has stood alone long enough, or ''
 */
export function loneLetter({ letters, since }) {
  let held = null; // { key, at }
  return {
    press(key, at) {
      if ([...key].length !== 1) return null;
      if (held) {
        const text = held.key + key;
        held = null;
        return { type: text };
      }
      if (at - since < SEEN_MS || !letters.includes(key.toLowerCase())) return key.trim() ? { type: key } : null;
      held = { key, at };
      return { wait: key.toLowerCase() };
    },
    settle(at) {
      if (!held || at - held.at < LONE_MS) return '';
      const { key } = held;
      held = null;
      return key.toLowerCase();
    },
    /** What is held goes to the message box after all (another key came). */
    drop() {
      const text = held ? held.key : '';
      held = null;
      return text;
    },
  };
}

const flat = (text) => String(text == null ? '' : text).replace(/\s+/g, ' ').trim();

const ICONS = [
  [/^(Bash|Shell|PowerShell|Terminal|Script|Repl)$/, 'terminal'],
  [/^(Edit|MultiEdit|NotebookEdit|SymbolEdit|ApplyPatch)$/, 'file-pen'],
  [/^Write$/, 'file-plus'],
  [/^(WebFetch|WebSearch)$/, 'globe'],
  [/^Browser$/, 'app-window'],
  [/^Computer/i, 'monitor'],
  [/^(Agent|Task)$/, 'bot'],
  [/^mcp__/, 'plug'],
  [/^(Read|Glob|Grep)$/, 'file-search'],
  [/^GoalUpdate$/, 'rocket'],
];

// What the program says beside its warnings: what an answer covers, and why it
// asks at all. Only a line that is known to say no more than that is one of
// them; every other line tells what will happen, and is a warning.
const OF_YES = /^yes counts for\b/i;
const OF_ALWAYS = /^a lasting yes\b/i;
const OF_ASKING = /^your rule .+ asks every time$/i;
const linesOf = (ask, is) => (ask.warnings || []).map(flat).filter((w) => w && is(w));
const explains = (w) => OF_YES.test(w) || OF_ALWAYS.test(w) || OF_ASKING.test(w);

/** The words of an ask: { icon, title, by, warnings, why, said }. */
export function askWords(ask) {
  const warnings = linesOf(ask, (w) => !explains(w));
  const notes = linesOf(ask, (w) => OF_ASKING.test(w) || (OF_ALWAYS.test(w) && !flat(ask.always)));
  const reason = flat(ask.reason);
  const known = (line) => (ask.warnings || []).map(flat).some((w) => w.toLowerCase().includes(line.toLowerCase()));
  // "Bash requires approval" says nothing the question itself does not say.
  const why = !reason || /requires approval$/i.test(reason) || /^approve the plan/i.test(reason) || known(reason) || (/^ask rule `[^`]*`$/i.test(reason) && notes.length) ? '' : reason[0].toUpperCase() + reason.slice(1);
  const icon = ask.kind === 'plan' ? 'list-checks' : ask.kind === 'question' ? 'circle-help' : ask.kind === 'input' ? (ask.secret ? 'key-round' : 'keyboard') : (ICONS.find(([is]) => is.test(ask.tool || '')) || [0, 'hand'])[1];
  const agent = ask.agent && typeof ask.agent === 'object' ? ask.agent.description || ask.agent.type || ask.agent.name : ask.agent;
  const asked = ask.kind !== 'question' && ask.kind !== 'input';
  const title = flat(ask.title) || (asked && ask.kind !== 'plan' ? flat(ask.tool) : '');
  return { icon, title: (asked && title ? asQuestion(title) : title) || (ask.kind === 'plan' ? 'Start on this plan?' : ask.kind === 'question' ? 'Meccha asks' : ask.kind === 'input' ? 'A running command waits for you' : 'Allow this?'), by: agent ? `Asked by the helper “${flat(agent)}”` : '', warnings, why: [...notes, why].filter(Boolean).join('. '), said: flat(ask.said) };
}

/** It says what cannot be taken back: nothing is chosen until the person chooses. */
export const isRisky = (ask) => (ask.warnings || []).some((w) => flat(w));

const ACTS = [
  [/^spends\b/i, 'Buy'],
  [/^(sends|pushes)\b/i, 'Send'],
  [/^publishes\b/i, 'Publish'],
  [/^deletes\b/i, 'Delete'],
];

/**
 * The word that agrees: "Yes", and for what is bought, sent or deleted the act
 * itself. `effects` are the program's words for what a yes would do; several
 * different acts have no one name.
 */
export function yesWord(effects) {
  const acts = new Set((effects || []).map((e) => (ACTS.find(([is]) => is.test(flat(e))) || [])[1]).filter(Boolean));
  return acts.size === 1 ? [...acts][0] : 'Yes';
}

/** A mission asks at its start what it may send without asking each time. A no lets it go on. */
export const isBeforehand = (ask) => ask.kind === 'permission' && ask.tool === 'GoalUpdate';

/** A title that is answered with yes or no is a question. */
export const asQuestion = (title) => (/[?!.:…]$/.test(title) ? title : `${title}?`);

/** The ways to answer, in order: [{ choice, key, label, detail?, quiet? }]. */
export function choicesOf(ask) {
  const detail = { allow: linesOf(ask, (w) => OF_YES.test(w)).join('. '), always: linesOf(ask, (w) => OF_ALWAYS.test(w)).join('. ') };
  return waysOf(ask).map((way) => (detail[way.choice] ? { ...way, detail: detail[way.choice] } : way));
}

function waysOf(ask) {
  const always = flat(ask.always);
  if (ask.kind === 'plan') {
    return [
      always && { choice: 'always', key: 'a', label: always },
      { choice: 'allow', key: 'y', label: always ? 'Yes, and ask me about each edit' : 'Yes' },
      { choice: 'deny', key: 'n', label: 'No' },
    ].filter(Boolean);
  }
  // This yes sends nothing yet: it is for all that is sent there.
  if (isBeforehand(ask)) return [{ choice: 'allow', key: 'y', label: 'Yes' }, { choice: 'deny', key: 'n', label: flat(ask.deny) || 'No, ask me each time' }];
  const [yes, more, no] = [{ choice: 'allow', key: 'y', label: yesWord(ask.warnings) }, always && { choice: 'always', key: 'a', label: always }, { choice: 'deny', key: 'n', label: 'No' }];
  // Not asking again about what cannot be taken back is no equal of the other two.
  return (isRisky(ask) ? [yes, no, more && { ...more, quiet: true }] : [yes, more, no]).filter(Boolean);
}

/** Those still open, oldest first; the one on screen and how many there are. */
export function openAsks(asks) {
  return [...(asks || [])].filter(Boolean).sort((a, b) => (a.at || 0) - (b.at || 0));
}

/** Answers of a question being filled in: one { labels, other } per question. */
export function answersOf(questions, picked) {
  return questions.map((q, i) => {
    const { labels = [], other = '' } = picked[i] || {};
    const known = q.options ? q.options.map((o) => o.label) : [];
    const out = { labels: known.filter((l) => labels.includes(l)) };
    if (flat(other)) out.other = other.trim();
    return out;
  });
}

const optionOf = (q, label) => ((q && q.options) || []).find((o) => o.label === label);

/** The option that is chosen and takes a text of its own, or null. */
export const inputOption = (q, labels = []) => labels.map((l) => optionOf(q, l)).find((o) => o && o.input) || null;

/** Whether there is a field for own words: always without options, else unless the question says no. */
export const takesWords = (q, labels = []) => !((q && q.options) || []).length || (q && q.other) !== false || !!inputOption(q, labels);

export const isAnswered = (answer, q = null) => !!answer && (!!answer.other || (answer.labels.length > 0 && !inputOption(q, answer.labels)));

/**
 * Whether closing the ask without an answer leaves everything else running: a
 * list a command of the person's own shows, or a line a program waits for. What
 * Meccha asks in the middle of its work is ended by stopping that work.
 */
export const canClose = (ask) => ask.kind === 'input' || (ask.kind === 'question' && !ask.toolUseId);

/** The options that say something: one that only closes the question is the button that closes it. */
export const optionsOf = (ask, q) => ((q && q.options) || []).filter((o) => !(o.closes && canClose(ask)));

/** Pick or unpick an option. With one allowed, own words give way and the reverse. */
export function pick({ labels = [], other = '' } = {}, label, multi) {
  if (!multi) return { labels: [label], other: '' };
  return { labels: labels.includes(label) ? labels.filter((l) => l !== label) : [...labels, label], other };
}

// Signs that draw nothing, or turn the reading direction around: with them a
// command can look like another one. A tab and a line break are what they look like.
const HIDDEN = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/g;

/** The text with its hidden signs written out: nobody can agree to what they do not see. */
export const revealHidden = (text) => String(text == null ? '' : text).replace(/\r\n/g, '\n').replace(HIDDEN, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`);

/** The same for everything a tool is given, however deep it lies. */
export function revealIn(value) {
  if (typeof value === 'string') return revealHidden(value);
  if (Array.isArray(value)) return value.map(revealIn);
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [revealHidden(k), revealIn(v)]));
  return value;
}
