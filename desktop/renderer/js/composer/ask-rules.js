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

const upper = (text) => text.charAt(0).toUpperCase() + text.slice(1);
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
  let warnings = linesOf(ask, (w) => !explains(w));
  const sends = sendsOf(ask);
  // One line for each thing sent comes first; the title and the message say those.
  if (sends.length && warnings.slice(0, sends.length).every(isMessage)) warnings = [...sends.filter((s) => s.unsure && !s.to).map((s) => `Meccha cannot read to whom${flat(s.title) ? `. What is open there: “${flat(s.title)}”` : ''}`), ...warnings.slice(sends.length)];
  const notes = linesOf(ask, (w) => OF_ASKING.test(w) || (OF_ALWAYS.test(w) && !flat(ask.always)));
  const reason = flat(ask.reason);
  const known = (line) => (ask.warnings || []).map(flat).some((w) => w.toLowerCase().includes(line.toLowerCase()));
  // "Bash requires approval" says nothing the question itself does not say.
  const why = !reason || /requires approval$/i.test(reason) || /^approve the plan/i.test(reason) || known(reason) || (/^ask rule `[^`]*`$/i.test(reason) && notes.length) ? '' : upper(reason);
  const icon = ask.kind === 'plan' ? 'list-checks' : ask.kind === 'question' ? 'circle-help' : ask.kind === 'input' ? (ask.secret ? 'key-round' : 'keyboard') : (ICONS.find(([is]) => is.test(ask.tool || '')) || [0, 'hand'])[1];
  const agent = ask.agent && typeof ask.agent === 'object' ? ask.agent.description || ask.agent.type || ask.agent.name : ask.agent;
  const asked = ask.kind !== 'question' && ask.kind !== 'input';
  const act = asked ? actOf(ask) : null;
  // "Click [4] “Send”": the number is for the program.
  const title = (act && act.title) || flat(ask.title).replace(/ \[\d+\](?= ["“])/g, '') || (asked && ask.kind !== 'plan' ? flat(ask.tool) : '');
  return { icon, title: (asked && title ? asQuestion(title) : title) || (ask.kind === 'plan' ? 'Start on this plan?' : ask.kind === 'question' ? 'Meccha asks' : ask.kind === 'input' ? 'A running command waits for you' : 'Allow this?'), by: agent ? `Asked by the helper “${flat(agent)}”` : '', warnings, why: [...notes, why].filter(Boolean).join('. '), said: flat(ask.said) };
}

const LINE = 300;
/** An ask in one line, away from its card: its title, and what that leaves to the card. */
export function askLine(ask) {
  const cut = (text) => (text.length > LINE ? `${text.slice(0, LINE)}…` : text);
  if (ask.kind === 'question') {
    const all = (ask.questions || []).map((q) => flat(q.question)).filter(Boolean);
    return all.length ? cut(revealHidden(all[0])) + (all.length > 1 ? ` (and ${all.length - 1} more)` : '') : 'It asks you something.';
  }
  const title = askWords(ask).title.replace(/\?$/, '');
  const input = ask.input && typeof ask.input === 'object' ? ask.input : {};
  const act = actOf(ask);
  const to = act ? act.messages.map((m) => m.to).filter(Boolean).join(', ') : '';
  const target = act ? (to ? `to ${to}` : flat(act.text || act.code)) : flat(input.command || input.file_path || input.notebook_path || input.url || input.code);
  const line = cut(revealHidden(target && !title.includes(target) ? `${title}: ${target}` : title));
  return /[.!…]$/.test(line) ? line : `${line}.`;
}

/** It says what cannot be taken back: nothing is chosen until the person chooses. */
export const isRisky = (ask) => (ask.warnings || []).some((w) => flat(w));

const ACTS = [
  [/^spends\b/i, 'Buy'],
  [/^sends\b/i, 'Send'],
  [/^pushes\b/i, 'Yes'], // an act, and no message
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

/** The yes to a command is a yes: what it does is not one act with a name of its own. */
export const isCommand = (tool) => /^(Bash|Shell|PowerShell|Terminal)$/.test(tool || '');

/** A message with who gets it: that is what will happen, not only what is dangerous about it. */
export const isMessage = (line) => /^sends\b/i.test(flat(line));

/** A mission asks at its start what it may send without asking each time. A no lets it go on. */
export const isBeforehand = (ask) => ask.kind === 'permission' && ask.tool === 'GoalUpdate';

/** A title that is answered with yes or no is a question. */
export const asQuestion = (title) => (/[?!.:…]$/.test(title) ? title : `${title}?`);

// What a hand does, by the names the Browser and the Computer tool have for it.
const HANDS = {
  click: 'Click', mouse_click: 'Click', touch_tap: 'Click', double: 'Double-click', right: 'Right-click', hover: 'Point at', mouse_move: 'Point at', drag: 'Drag', mouse_drag: 'Drag', drag_native: 'Drag',
  input: 'Type', type: 'Type', type_paced: 'Type', set: 'Set', fill: 'Fill in', select_dropdown: 'Choose', key: 'Press', key_press: 'Press', send_keys: 'Press', hold: 'Hold', key_hold: 'Hold',
  navigate: 'Open', open: 'Open', upload_file: 'Upload', js: 'Run', evaluate: 'Run',
};
const INTO = { Type: 'into' };
const SAID = { Type: ['text', 'value'], Choose: ['text', 'value'], Set: ['value', 'text'], Press: ['keys', 'key', 'text'], Hold: ['keys', 'key'], Open: ['url', 'name', 'path'], Upload: ['path'], Drag: ['to'], Run: ['code'] };
const quoted = (text) => `“${text}”`;
const call = (step) => (step && typeof step === 'object' ? { ...step, ...(step.params && typeof step.params === 'object' ? step.params : {}) } : {});

const PUT = { Browser: '@page', Computer: '@desk' };
/** What the program knows of the place a call acts in: { sites, acts, names, of, sends, alone }. */
const putOf = ({ tool, input }) => (Object.hasOwn(PUT, tool || '') && input && input[PUT[tool]]) || {};
/** What a call sends: [{ place, to, unsure, title, what }]. */
export const sendsOf = (ask) => (Array.isArray(putOf(ask).sends) ? putOf(ask).sends : []);

/**
 * What a call of the Browser or the Computer does, in words, or null for
 * another tool: one { line, rest, verb, on, value } for each step. `rest` is
 * what else it is given that a person can read; numbers and switches are not
 * in it. `verb` is '' for an act nobody has a word for.
 */
export function stepsOf({ tool, title, input }) {
  if (!Object.hasOwn(PUT, tool || '')) return null;
  const whole = call(input);
  // The names of what it points at, as the page or the window has them, and what each belongs to: a row, a card.
  const { names = {}, of = {} } = putOf({ tool, input });
  const steps = Array.isArray(whole.steps) && whole.steps.length ? whole.steps.map(call) : [whole];
  return steps.map((step) => {
    const used = ['action', 'params', 'steps', '@page', '@desk', 'target', 'index', 'x', 'y', 'times'];
    const action = String(step.action || '');
    const verb = HANDS[action] || upper(action.replace(/_/g, ' '));
    const key = (SAID[verb] || []).find((k) => ['string', 'number', 'boolean'].includes(typeof step[k]) && step[k] !== '');
    if (key) used.push(key);
    const raw = key ? String(step[key]) : '';
    const value = key ? (/^(Press|Hold|Open|Run)$/.test(verb) ? raw : quoted(raw)) : '';
    const own = typeof step.target === 'string' ? step.target : '';
    const at = [step.target, step.index, step.x == null ? null : `${step.x}, ${step.y}`].find((k) => k != null && k !== '');
    const known = (map) => (at != null && map && Object.hasOwn(map, at) ? flat(map[at]) : '');
    const name = known(names) || own;
    // What it belongs to, or words that say more than the name, tell which of several it is.
    const which = known(of) || (own.length > name.length && own.includes(name) ? own : '');
    const on = name ? quoted(name) + (which ? ` (${which})` : '') : at == null ? '' : 'something that has no name';
    const order = /^(Set|Drag)$/.test(verb) ? [on, value && 'to', value] : [value, value && on && (INTO[verb] || 'in'), on];
    const line = [verb, ...order, step.times > 1 && `${step.times} times`].filter(Boolean).join(' ');
    const read = ([k, v]) => !used.includes(k) && (typeof v === 'string' ? !!v.trim() && !(k === 'program' && String(title).includes(v)) : (!!v && typeof v === 'object') || (k === 'submit' && v === true));
    return { line, rest: Object.fromEntries(Object.entries(step).filter(read)), verb: HANDS[action] || '', on, name, of: known(of), value: raw };
  });
}

const SHORT = 60; // longer than that it is read below the title
const DELETES = 'deletes something for good'; // as src/permissions/acts.rs has it

/** "on mail.example", "in Mail", "on a.example and 2 more". */
function placed(places) {
  const all = [...new Set(places.map(flat).filter(Boolean))].map((p) => (p === 'file://' ? 'local pages' : p));
  if (!all.length) return '';
  return ` ${/[.:]/.test(all[0]) ? 'on' : 'in'} ${all.length > 2 ? `${all[0]} and ${all.length - 1} more` : all.join(' and ')}`;
}

/**
 * The act of a Browser or Computer call as a question, told only from what the
 * program gives as such, or null for another tool:
 * { title, steps, messages: [{ to, text, short }], text, code }. The rest is
 * what the title does not say. An act that cannot be told is called what it is.
 */
export function actOf(ask) {
  const steps = stepsOf(ask);
  if (!steps) return null;
  const { tool, input } = ask;
  const put = putOf(ask);
  const acts = Array.isArray(put.acts) ? put.acts : [];
  const sends = sendsOf(ask);
  const program = flat((input || {}).program);
  const where = placed(tool === 'Browser' ? put.sites || [] : [program || (put.sites || [])[0] || '']);
  const one = steps.length === 1 ? steps[0] : null;
  const bare = one && !Object.keys(one.rest).length;
  const told = (title, more = {}) => ({ title: `${title}?`, steps: bare ? [] : steps.map((s) => (s === one ? { ...s, line: '' } : s)), messages: [], text: '', code: '', ...more });
  const listed = (title) => told(title, { steps });

  if (sends.length) {
    const spot = placed(sends.map((s) => s.place)) || where;
    // Cut short by the program, it may stand whole in the call. One from before `cut` stops at 200 characters.
    const isCut = (s, what) => s.cut === true || (s.cut === undefined && [...what].length === 201 && what.endsWith('…'));
    const whole = (what) => (what && steps.map((s) => s.value).find((v) => flat(v).startsWith(flat(what.replace(/…$/, ''))))) || what;
    const messages = sends.map((s) => {
      const what = String(s.what || '');
      const text = isCut(s, what) ? whole(what) : what;
      return { to: flat(s.to), text, short: isCut(s, what) && text === what };
    });
    const only = sends.length === 1 ? messages[0] : null;
    const said = only && only.to && only.to.length <= SHORT;
    const more = { messages: messages.map((m) => (said ? { ...m, to: '' } : m)), ...(put.alone === true ? { steps: [] } : { steps }) };
    if (acts.every((a) => a === 'sends or publishes something') && (put.alone === true || one)) {
      if (only && (only.to || sends[0].unsure)) return told(`Send this${said ? ` to ${only.to}` : ''}${spot}`, more);
      if (!only) return told(`Send or publish ${sends.length} things${spot}`, more);
      if (!(one && one.name)) return told(`Send or publish this${spot}`, more);
    }
    if (one && one.verb && one.on) return told(`${one.verb} ${one.on}${spot}`, more);
    return told(steps.length > 1 ? `Do ${steps.length} things${spot}` : `Send or publish this${spot}`, more);
  }
  if (!one) return listed(`Do ${steps.length} things${where}`);
  const { verb, on, name, value, line } = one;
  if (verb === 'Click' && one.of && name && !/\s/.test(name) && acts.length === 1 && acts[0] === DELETES) return told(`Delete ${quoted(one.of)}${where}`);
  if (verb === 'Type') return told(on ? `Type into ${on}${where}` : `Type this${where}`, { text: value });
  if (verb === 'Run') return told(`Run a script${where}`, { code: value });
  if (verb === 'Fill in') return told(`Fill in a form${where}`);
  if (verb === 'Open' && value) return value.length <= SHORT ? told(`Open ${value}${/^\w+:/.test(value) || value === program ? '' : where}`) : told(`Open an address${where}`, { text: value });
  if (verb === 'Upload' && value) return told(`Upload ${quoted(value.split(/[\\/]/).pop())}${where}`, { text: value });
  if (verb && (on || value)) return line.length <= 2 * SHORT ? told(line + where) : on ? told(`${verb} ${on}${where}`, { text: value }) : told(`${verb} this${where}`, { text: value });
  // The program has words for acts of the computer that have none here.
  if (tool === 'Computer' && flat(ask.title)) return { ...listed(''), title: '' };
  if (tool === 'Computer') return listed(`Use ${program || 'this computer'}`);
  return listed(`Use the browser${where}`);
}

/** What is given to a tool of Meccha's own beside what it does: names in sight, numbers and switches behind "Details". */
export function plainAndTechnical(input) {
  const entries = Object.entries(input || {}).filter(([k, v]) => !k.startsWith('@') && v != null && v !== '');
  const technical = ([, v]) => typeof v === 'number' || typeof v === 'boolean';
  return { plain: Object.fromEntries(entries.filter((e) => !technical(e))), technical: Object.fromEntries(entries.filter(technical)) };
}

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
  const [yes, more, no] = [{ choice: 'allow', key: 'y', label: isCommand(ask.tool) ? 'Yes' : yesWord(ask.warnings) }, always && { choice: 'always', key: 'a', label: always }, { choice: 'deny', key: 'n', label: 'No' }];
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
