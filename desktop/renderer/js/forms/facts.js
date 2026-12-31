// The facts behind what a command says, as rows with their buttons. One way
// for every kind: a list is any array of objects, a row's name and the rest
// are found by the names the program uses, and what can be done about a row
// stands in its `actions` ({ label, line }). A kind nobody thought of here
// still shows. No page in the first half: scripts/facts.test.js checks it.
import { duration, tokens } from '../activity.js';
import { isCommand, yesWord } from '../composer/ask-rules.js';
import { modeInfo } from '../state.js';

const str = (v) => (typeof v === 'string' ? v : typeof v === 'number' ? String(v) : '').trim();
const first = (row, keys) => keys.map((k) => str(row[k])).find(Boolean) || '';

const HEADINGS = {
  background: 'Commands', tasks: 'Tasks', needs_you: 'Needs you', review: 'To look at', items: 'Waits for you', people: 'Who is there', prompts: 'By message', at_risk: 'May not work out', changed: 'What changed', timeline: 'In order',
  held: 'May Meccha do this?', decisions: 'Decided without you', questions: 'Questions', proof: 'Proof so far', missions: 'Missions', threads: 'Messages', files: 'Files', agents: 'Helpers', subagents: 'Helpers',
};
const NAMES = ['goal', 'question', 'action', 'title', 'prompt', 'name', 'label', 'command', 'target', 'path', 'mission', 'text', 'description', 'thread', 'id'];
const CODE = new Set(['command', 'target', 'path']);
const MORE = ['decision', 'detail', 'reason', 'text', 'description', 'about', 'summary', 'doing', 'last_line', 'error'];
const STATES = { running: 'Running', active: 'Working', working: 'Working', done: 'Done', complete: 'Done', completed: 'Done', ok: 'Done', failed: 'Failed', error: 'Failed', paused: 'Paused', stopped: 'Stopped', blocked: 'Waiting for you', waiting: 'Waiting', queued: 'Waiting', added: 'New', deleted: 'Deleted', removed: 'Deleted', modified: 'Changed' };

/** A list that is there and says something: [{ key, heading, rows }]. */
export function factLists(data) {
  const out = [];
  for (const [key, value] of Object.entries(data || {})) {
    if (key === 'actions' || !Array.isArray(value)) continue;
    const rows = value.filter((v) => v && typeof v === 'object').map(factRow).filter((r) => r.title);
    if (rows.length) out.push({ key, heading: HEADINGS[key] || '', rows });
  }
  return out;
}

/** One row: { title, code, detail, state, at, current, add, del, actions }. */
export function factRow(row) {
  const key = NAMES.find((k) => str(row[k])) || '';
  const title = str(row[key]);
  const said = first(row, ['state', 'status', 'stage']).toLowerCase();
  const files = (Array.isArray(row.files) ? row.files : []).map((f) => str(f && (f.name || f.path))).filter(Boolean).join(', ');
  return {
    title,
    code: CODE.has(key),
    detail: MORE.filter((k) => k !== key).map((k) => str(row[k])).find((text) => text && text !== title) || files,
    state: STATES[said] || (said && said.length < 24 ? said.charAt(0).toUpperCase() + said.slice(1).replace(/_/g, ' ') : ''),
    at: first(row, ['at', 'time', 'since', 'started_at', 'updated_at']),
    current: row.current === true,
    add: +row.added || 0,
    del: +row.removed || 0,
    actions: actionsOf(row),
    type: typedOf(row),
  };
}

// What was held for the person is answered with the words of every other question.
const ANSWERS = [
  [/^\/mission approve \S/, (row) => (isCommand(row.tool) ? 'Yes' : yesWord([row.reason]))],
  [/^\/mission always \S/, () => 'Yes, and don’t ask again in this mission'],
  [/^\/mission deny \S/, () => 'No'],
];
const labelOf = (row, { label, line }) => (ANSWERS.find(([is]) => is.test(str(line))) || [0, () => str(label).replace(/^Overrule:\s*/, 'Instead: ')])[1](row);

// The beginning of a line that the person's own words end.
const TYPED = { answer: 'In your words', reply: 'Reply', ask: 'Write', change: 'Change' };

/** What can be written about it: { label, line }, or null. */
export function typedOf(it) {
  const key = Object.keys(TYPED).find((k) => typeof (it || {})[k] === 'string' && /^\/\S.*\s$/.test(it[k]));
  if (key) return { label: TYPED[key], line: it[key] };
  // A decision can be another one than those it was chosen from.
  const other = actionsOf(it).map((a) => /^\/mission overrule \S+ /.exec(a.line)).find(Boolean);
  return other ? { label: 'Something else', line: other[0] } : null;
}

export const actionsOf = (it) => (Array.isArray(it && it.actions) ? it.actions : []).filter((a) => a && str(a.label) && /^\/\S/.test(str(a.line))).map((a) => ({ label: labelOf(it, a), line: str(a.line) }));

/** What cannot be put back asks once more. */
export const isFinal = (line) => /^\/\S+\s+(clear|forget|unseal|remove|delete)\b/i.test(line);

/**
 * Whether the rows can stand for the words: one can do something about them.
 * Else the words say it whole. A goal has more to say than its lists.
 */
export const standsIn = (data) => !!data && !str(data.goal) && factLists(data).some((l) => l.rows.some((r) => r.actions.length || r.type));

/**
 * Whether an answer only says that there is nothing: all its lists are empty,
 * or it is one line that says no. The form then says it in its own words.
 */
export function saysNothing({ ok, markdown, data }) {
  if (!ok) return false;
  if (!data.length) return /^\W*(no|nothing)\b[^\n]*$/i.test(markdown.trim());
  const lists = data.flatMap((d) => (str(d && d.goal) ? [[d]] : Object.entries(d || {}).filter(([key, v]) => key !== 'actions' && Array.isArray(v)).map(([, v]) => v)));
  return lists.length > 0 && lists.every((l) => !l.length);
}

const read = (n) => `${tokens(n)} tokens`;
/** What a line of the answer says, `- **folder:** …`, without the hints for a terminal. */
const line = (markdown, name) => ((new RegExp(`^- \\*\\*${name}:\\*\\* (.*)$`, 'm').exec(markdown) || [])[1] || '').replace(/\\(?=[^\w\s])/g, '').split(' · ').filter((part) => !/^\//.test(part) || name === 'folder');
const withCount = (n, markdown, name) => [read(n), ...line(markdown, name).slice(1)].join(', ');
const usage = (u, markdown) => [
  ['Read by the model', read((u || {}).input_tokens)],
  u && u.cache_read_input_tokens ? ['Of it read before', read(u.cache_read_input_tokens)] : null,
  ['Written by it', read((u || {}).output_tokens)],
  ['Price', (/\$[\d.,]*\d/.exec(markdown) || [])[0]],
  ['Counted', /since you resumed/.test(markdown) && 'Since this chat was opened again'],
];
const FACTS = {
  context: (d, md) => [['This chat', withCount(d.conversation, md, 'conversation')], ['What it remembers', withCount(d.memory, md, 'memory')], ['Its tools', withCount(d.tools, md, 'tools')], ['How Meccha works', read(d.own)]],
  usage: (d, md) => usage(d.usage, md),
  status: (d, md) => [
    // What is wrong with the connection stands there in place of the name.
    ['Model', line(md, 'model').join(' at ').replace(/\s*→.*$/, '') || str(d.model)],
    ['Permissions', modeInfo(d.mode).label],
    ['Folder', line(md, 'folder').join(', ') || str(d.folder)],
    ['Mission', line(md, 'mission').join(', ')],
    d.context && d.context.window ? ['In view of the model', `${tokens(d.context.used)} of ${read(d.context.window)}`] : null,
    ...usage(d.usage, md),
  ],
  mission_settings: (d) => [
    ['A question waits for you', d.questions_wait_secs ? duration(d.questions_wait_secs * 1000) : 'Not at all, Meccha decides'],
    ['While you are away', d.unattended_wait_secs ? `It waits ${duration(d.unattended_wait_secs * 1000)}` : 'Meccha decides at once'],
    ['You count as away', `After ${duration(d.away_after_secs * 1000)} without a key pressed or a look at Meccha`],
    ['Before Meccha decides', `It hears ${d.advisers} advisers, each on its own`],
    ['Their model', (d.models || []).join(', ')],
    ['Now', d.unattended && 'It treats you as away'],
  ],
};

/** An answer about this chat as names and words, [[name, words]], or null for a kind it does not know. */
export function factWords(data, markdown = '') {
  const of = data && Object.hasOwn(FACTS, data.kind) && FACTS[data.kind];
  return of ? of(data, markdown).filter((row) => row && row[1]) : null;
}

/** What is proven of a mission so far, and what it asks: the rest of it stands elsewhere. */
export function proofOf(data) {
  const list = (v) => (Array.isArray(v) ? v : []);
  return {
    proof: list(data && data.criteria).filter((c) => c && str(c.evidence)).map((c) => ({ title: str(c.text), about: str(c.evidence) })),
    questions: list(data && data.questions),
  };
}
