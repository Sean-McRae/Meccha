// The facts behind what a command says, as rows with their buttons. One way
// for every kind: a list is any array of objects, a row's name and the rest
// are found by the names the program uses, and what can be done about a row
// stands in its `actions` ({ label, line }). A kind nobody thought of here
// still shows. No page in the first half: scripts/facts.test.js checks it.

const str = (v) => (typeof v === 'string' ? v : typeof v === 'number' ? String(v) : '').trim();
const first = (row, keys) => keys.map((k) => str(row[k])).find(Boolean) || '';

const HEADINGS = {
  background: 'Commands', tasks: 'Tasks', needs_you: 'Needs you', review: 'To look at', at_risk: 'May not work out', changed: 'What changed', timeline: 'In order',
  held: 'Waits for your yes', decisions: 'Decided without you', questions: 'Questions', missions: 'Missions', threads: 'Messages', files: 'Files', agents: 'Helpers', subagents: 'Helpers',
};
const NAMES = ['goal', 'question', 'title', 'name', 'label', 'command', 'target', 'path', 'mission', 'text', 'description', 'id'];
const CODE = new Set(['command', 'target', 'path']);
const MORE = ['decision', 'reason', 'text', 'description', 'about', 'summary', 'doing', 'last_line', 'error'];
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
  const said = first(row, ['state', 'status']).toLowerCase();
  return {
    title,
    code: CODE.has(key),
    detail: MORE.filter((k) => k !== key).map((k) => str(row[k])).find((text) => text && text !== title) || '',
    state: STATES[said] || (said && said.length < 24 ? said.charAt(0).toUpperCase() + said.slice(1).replace(/_/g, ' ') : ''),
    at: first(row, ['at', 'time', 'started_at', 'updated_at']),
    current: row.current === true,
    add: +row.added || 0,
    del: +row.removed || 0,
    actions: actionsOf(row),
  };
}

export const actionsOf = (it) => (Array.isArray(it && it.actions) ? it.actions : []).filter((a) => a && str(a.label) && /^\/\S/.test(str(a.line))).map((a) => ({ label: str(a.label).replace(/^Overrule:\s*/, 'Instead: '), line: str(a.line) }));

/** What cannot be put back asks once more. */
export const isFinal = (line) => /^\/\S+\s+(clear|forget|unseal|remove|delete)\b/i.test(line);

/** Whether the facts can stand for the words: they hold rows, or something to press. */
export const showsFacts = (data) => factLists(data).length > 0 || actionsOf(data).length > 0;
