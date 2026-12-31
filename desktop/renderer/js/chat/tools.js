// Work Meccha did between two pieces of text: one quiet line that says what
// happened, a list of its steps behind it, and behind each step what it was:
// a command with its output, a change as a diff, a search with its hits.
//
//   describeStep(block, root)  → { icon, live, done, target, mono, path, where }
//   summarize(blocks, root)    → { icon, lead, target, mono, failed, denied, added, removed }
//   workGroup(options)         → { el, update(blocks, state), tick() }
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { keepFocus } from '../ui/focus.js';
import { workingFox } from '../fox.js';
import { markdownView, renderMarkdown } from './markdown.js';
import { codeBlock, copyButton, highlightLines, languageOf, tokenNodes } from './highlight.js';
import { diffLines, diffView, giveWay, parseUnified, countChanges } from './diff.js';
import { duration, reportText, withoutCost } from '../activity.js';
import { viewEl, viewWords } from './view.js';
import { isPicture, picturesOf, thumb } from './pictures.js';
import { wordLine } from './words.js';

// ── Words ────────────────────────────────────────────────────────────────

const flat = (text) => String(text == null ? '' : text).replace(/\s+/g, ' ').trim();
const cut = (text, max) => (text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text);
const fileName = (path) => String(path || '').split(/[\\/]/).filter(Boolean).pop() || String(path || '');
const digits = new Intl.NumberFormat(); // toLocaleString() makes one each time, and a long chat says thousands
export const plural = (count, one, many = `${one}s`) => `${digits.format(count)} ${count === 1 ? one : many}`;
const hostOf = (url) => (/^https?:\/\/([^/?#]+)/i.exec(String(url || '')) || ['', ''])[1].replace(/^www\./, '') || flat(url);
const spaced = (name) => name.replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/[_-]+/g, ' ').toLowerCase();
const upper = (text) => text.charAt(0).toUpperCase() + text.slice(1);
const lower = (text) => text.charAt(0).toLowerCase() + text.slice(1);

/** A path the way the folder's own people write it. */
export function relPath(path, root) {
  const text = String(path || '');
  const base = String(root || '').replace(/[\\/]+$/, '');
  if (base && text.toLowerCase().startsWith(base.toLowerCase()) && /[\\/]/.test(text[base.length] || '')) return text.slice(base.length + 1).replace(/\\/g, '/');
  return text;
}

/** Whole seconds that have passed, for a clock that runs. */
export function formatDuration(ms) {
  const s = Math.floor((ms || 0) / 1000);
  return s ? duration(s * 1000) : '0 s';
}

/** The command without the "cd into the folder we are in" before it. */
function commandOf(input, root) {
  const text = String(input.command || input.text || '');
  const m = /^\s*cd\s+(?:"([^"]+)"|'([^']+)'|([^\s;&]+))\s*(?:&&|;)\s*/.exec(text);
  const dir = m && (m[1] || m[2] || m[3]);
  const same = (p) => String(p || '').replace(/[\\/]+/g, '/').replace(/\/$/, '').toLowerCase();
  return dir && root && same(dir) === same(root) ? text.slice(m[0].length) : text;
}

const PATH_KEYS = ['file_path', 'notebook_path', 'path', 'file'];
const pathOf = (input) => PATH_KEYS.map((k) => input[k]).find((v) => typeof v === 'string' && v) || '';

// kind → icon, what one step says while it runs and after, what many say.
const KINDS = {
  read: { icon: 'file-text', live: 'Reading', done: 'Read', many: (c) => `read ${plural(c, 'file')}` },
  edit: { icon: 'file-pen', live: 'Editing', done: 'Edited', many: (c) => `edited ${plural(c, 'file')}` },
  create: { icon: 'file-plus', live: 'Writing', done: 'Created', many: (c) => `created ${plural(c, 'file')}` },
  command: { icon: 'terminal', live: 'Running', done: 'Ran', many: (c) => `ran ${plural(c, 'command')}` },
  search: { icon: 'search', live: 'Searching for', done: 'Searched for', many: (c) => `searched ${c === 1 ? 'once' : c === 2 ? 'twice' : `${c} times`}` },
  find: { icon: 'folder-search', live: 'Looking for', done: 'Looked for', many: (c) => `looked for files${c === 1 ? '' : c === 2 ? ' twice' : ` ${c} times`}` },
  page: { icon: 'globe', live: 'Reading', done: 'Read', many: (c) => `read ${plural(c, 'web page')}` },
  web: { icon: 'globe', live: 'Searching the web for', done: 'Searched the web for', many: (c) => `searched the web${c === 1 ? '' : c === 2 ? ' twice' : ` ${c} times`}` },
  browser: { icon: 'app-window', live: 'Using the browser', done: 'Used the browser', many: () => 'used the browser' },
  computer: { icon: 'app-window', live: 'Working in an app', done: 'Worked in an app', many: () => 'worked in an app' },
  plan: { icon: 'list-todo', live: 'Updating the plan', done: 'Updated the plan', many: () => 'updated the plan' },
  agent: { icon: 'bot', live: 'Helper at work:', done: 'Helper finished:', many: (c) => `used ${plural(c, 'helper')}` },
  skill: { icon: 'book-open', live: 'Opening the skill', done: 'Used the skill', many: (c) => `used ${plural(c, 'skill')}` },
  ask: { icon: 'circle-help', live: 'Asking', done: 'Asked', many: (c) => `asked ${plural(c, 'question')}` },
  connector: { icon: 'plug', live: 'Using', done: 'Used', many: (c, name) => `used ${name}${c === 1 ? '' : ` ${c} times`}` },
  other: { icon: 'wrench', live: 'Using', done: 'Used', many: (c, name) => `used ${name}${c === 1 ? '' : ` ${c} times`}` },
  tell: { icon: 'message-square', live: 'Writing to', done: 'Wrote to', many: (c) => `wrote ${plural(c, 'message')}` },
  heard: { icon: 'message-square', live: 'Reading from', done: 'Read from', many: (c) => `read ${plural(c, 'message')}` },
  thought: { icon: 'brain', live: 'Thinking', done: 'Thought', many: () => '' },
};

const NAMED = {
  Read: 'read', Edit: 'edit', MultiEdit: 'edit', NotebookEdit: 'edit', SymbolEdit: 'edit', ApplyPatch: 'edit', Write: 'create',
  Bash: 'command', Terminal: 'command', Shell: 'command', PowerShell: 'command', Script: 'command', Repl: 'command',
  Grep: 'search', CodeSearch: 'search', AstGrep: 'search', Glob: 'find', WebFetch: 'page', WebSearch: 'web', Browser: 'browser', Computer: 'computer',
  TodoWrite: 'plan', TaskCreate: 'plan', TaskUpdate: 'plan', TaskList: 'plan', TaskGet: 'plan', GoalUpdate: 'plan',
  Agent: 'agent', Task: 'agent', Skill: 'skill', AskUserQuestion: 'ask', Tell: 'tell',
};

// Tools whose own verb says it better than "Used".
const OWN_WORDS = {
  BashOutput: ['Checking on a running command', 'Checked on a running command', 'terminal'],
  TaskStop: ['Stopping background work', 'Stopped background work', 'circle-stop'],
  AgentWait: ['Waiting for the helpers', 'Waited for the helpers', 'bot'],
  Wait: ['Waiting', 'Waited', 'clock'],
  TaskCreate: ['Adding to the plan:', 'Added to the plan:', 'list-todo'],
  TaskList: ['Looking at the plan', 'Looked at the plan', 'list-todo'],
  TaskGet: ['Looking at the plan', 'Looked at the plan', 'list-todo'],
  GoalUpdate: ['Updating the goal', 'Updated the goal', 'list-todo'],
  EnterPlanMode: ['Starting a plan', 'Started a plan', 'notebook-pen'],
  ExitPlanMode: ['Finishing the plan', 'Finished the plan', 'notebook-pen'],
  ToolSearch: ['Looking for a tool', 'Looked for a tool', 'wrench'],
  Memory: ['Updating its memory', 'Updated its memory', 'notebook-pen'],
  MemorySearch: ['Recalling', 'Recalled', 'notebook-pen'],
  History: ['Looking back in this chat', 'Looked back in this chat', 'history'],
  CodeMap: ['Mapping the code', 'Mapped the code', 'network'],
  Compare: ['Comparing', 'Compared', 'scan-search'],
  Watch: ['Watching', 'Watched', 'eye'],
  Generate: ['Generating', 'Generated', 'wand-sparkles'],
  Paint: ['Painting', 'Painted', 'palette'],
  LookUp: ['Looking up', 'Looked up', 'globe'],
};

const connectorOf = (name) => {
  const m = /^mcp__(.+?)__(.+)$/.exec(String(name || ''));
  return m ? { server: spaced(m[1]), tool: spaced(m[2]) } : null;
};

const succeeded = (block) => block.status !== 'error' && block.status !== 'denied' && block.status !== 'stopped';

function kindOf(block) {
  if (block.type === 'thinking') return 'thought';
  if (block.type === 'word') return 'heard';
  if (connectorOf(block.name)) return 'connector';
  const kind = NAMED[block.name] || 'other';
  // Writing over a file that was there is a change to it.
  if (kind === 'create' && /^(Updated|Wrote|Replaced|No change)/.test(block.result || '')) return 'edit';
  return kind;
}

/** What a look before the work is about: [words]. Empty when nothing has to be looked up. */
const lookedUp = (input) => (Array.isArray(input.look) ? input.look : []).map((one) => flat(one && one.for)).filter(Boolean);

/** One step in words. `target` may be long; the row cuts it. */
export function describeStep(block, root = '') {
  const kind = kindOf(block);
  const k = KINDS[kind];
  const input = block.input && typeof block.input === 'object' ? block.input : {};
  const step = { kind, icon: k.icon, live: k.live, done: k.done, target: '', mono: false, path: '' };
  if (kind === 'thought') return step;
  if (kind === 'heard' || kind === 'tell') return { ...step, target: [block.who || flat(input.to), flat(block.text || input.text).replace(/`/g, '')].filter(Boolean).join(': ') || flat(block.summary) };
  if (kind === 'connector') {
    const { server, tool } = connectorOf(block.name);
    return { ...step, live: `Using ${server}:`, done: `Used ${server}:`, target: tool, many: server };
  }
  const act = (kind === 'browser' || kind === 'computer') && (block.views || []).findLast((v) => v.what && !v.helper);
  if (kind === 'read' || kind === 'edit' || kind === 'create') {
    step.path = pathOf(input);
    step.target = relPath(step.path, root) || flat(block.summary);
    step.mono = true;
  } else if (kind === 'command') {
    step.target = flat(commandOf(input, root)) || flat(input.code || input.script || block.summary);
    step.mono = true;
  } else if (kind === 'search') {
    step.target = flat(input.pattern || input.query || block.summary);
    step.mono = !!input.pattern;
    step.where = input.path ? relPath(input.path, root) : '';
  } else if (kind === 'find') {
    step.target = flat(input.pattern || block.summary);
    step.mono = true;
  } else if (kind === 'page') step.target = hostOf(input.url || block.summary);
  else if (kind === 'web') step.target = flat(input.query || block.summary);
  else if (kind === 'browser' && !act) {
    const to = input.url || (input.params && input.params.url);
    const action = flat(input.action).replace(/_/g, ' ');
    if (to) step.target = `at ${hostOf(to)}`;
    else if (action) step.target = `to ${action}`;
  } else if (act) [, step.done, step.target] = /^(\S+) ?(.*)$/.exec(viewWords(act)); // it said itself what it did
  else if (kind === 'agent') step.target = flat(input.description || block.summary || input.prompt);
  else if (kind === 'skill') step.target = flat(input.skill || block.summary);
  else if (kind === 'ask') {
    const first = Array.isArray(input.questions) ? input.questions[0] : input;
    step.target = flat((first && first.question) || block.summary);
  } else if (kind === 'other' || OWN_WORDS[block.name]) step.target = '';
  const own = OWN_WORDS[block.name];
  if (own) {
    [step.live, step.done, step.icon] = own;
    if (block.name === 'TaskCreate') step.target = flat(input.subject);
    else if (block.name === 'LookUp') {
      step.target = lookedUp(input).join(', ');
      if (step.target) step.sum = 'looked things up';
      else Object.assign(step, { live: 'Deciding what to look up', done: 'Found nothing to look up' });
    }
    else if (kind === 'other' && /^(MemorySearch|Compare|Watch|Generate|Paint)$/.test(block.name)) step.target = flat(input.query || fileName(input.result || input.file || input.to || '') || input.name || block.summary);
    step.many = spaced(block.name);
  } else if (kind === 'other') {
    const name = spaced(block.name || 'a tool');
    step.live = `Using ${name}${block.summary ? ':' : ''}`;
    step.done = `Used ${name}${block.summary ? ':' : ''}`;
    step.target = flat(block.summary);
    step.many = name;
  }
  return step;
}

// ── Changes ──────────────────────────────────────────────────────────────

const changeCache = new WeakMap();

/** The lines an Edit, MultiEdit or Write changed; null when there are none to show. */
export function changesOf(block) {
  const kind = kindOf(block);
  if ((kind !== 'edit' && kind !== 'create') || block.type !== 'tool') return null;
  const key = `${block.status}:${(block.result || '').length}`;
  const hit = changeCache.get(block);
  if (hit && hit.key === key) return hit.rows;
  const input = block.input || {};
  let rows = parseUnified(block.result);
  if (!rows && Array.isArray(input.edits)) {
    rows = input.edits.flatMap((e, i) => [...(i ? [{ type: 'gap' }] : []), ...diffLines((e && e.old_string) || '', (e && e.new_string) || '')]);
  } else if (!rows && (input.old_string != null || input.new_string != null)) rows = diffLines(input.old_string || '', input.new_string || '');
  else if (!rows && typeof input.content === 'string') rows = diffLines('', input.content);
  changeCache.set(block, { key, rows });
  return rows;
}

// ── The line ─────────────────────────────────────────────────────────────

/** What a finished run of steps comes to, in one sentence. */
export function summarize(blocks, root = '', { count = true } = {}) {
  const tools = blocks.filter((b) => b.type === 'tool' || b.type === 'word');
  const out = { icon: 'brain', lead: 'Thought', target: '', mono: false, failed: 0, denied: 0, stopped: 0, added: 0, removed: 0 };
  for (const block of tools) {
    if (block.status === 'error') out.failed += 1;
    else if (block.status === 'denied') out.denied += 1;
    else if (block.status === 'stopped') out.stopped += 1;
    if (!count || !succeeded(block) || block.status === 'running') continue;
    const rows = changesOf(block);
    if (!rows) continue;
    const { added, removed } = countChanges(rows);
    out.added += added;
    out.removed += removed;
  }
  if (!tools.length) {
    const took = blocks.reduce((sum, b) => sum + (b.endedAt && b.startedAt ? b.endedAt - b.startedAt : 0), 0);
    return took >= 1000 ? { ...out, lead: `Thought for ${formatDuration(took)}` } : out;
  }
  if (tools.length === 1) {
    const step = describeStep(tools[0], root);
    const tried = !succeeded(tools[0]);
    return { ...out, icon: step.icon, lead: tried ? triedWords(step, tools[0].status) : step.done, target: step.path ? fileName(step.path) : step.target, mono: step.mono, where: step.where || '' };
  }
  const groups = new Map();
  const happened = tools.filter((b) => b.status !== 'denied');
  if (!happened.length) return { ...out, icon: 'shield-alert', lead: `Tried ${plural(tools.length, 'step')}` };
  for (const block of happened) {
    const step = describeStep(block, root);
    const key = step.many ? `${step.kind}:${step.many}` : step.kind;
    const group = groups.get(key) || { ...step, things: new Set(), count: 0 };
    group.count += 1;
    group.things.add(step.path || `${group.count}`);
    groups.set(key, group);
  }
  const all = [...groups.values()];
  const words = (g) => g.sum || (OWN_WORDS_BY_NAME.has(g.many) ? lower(g.done.replace(/:$/, '')) : KINDS[g.kind].many(g.things.size, g.many));
  // One or two files read better by name.
  if (all.length === 1 && all[0].path && all[0].things.size <= 2) {
    return { ...out, icon: all[0].icon, lead: `${all[0].done} ${[...all[0].things].map(fileName).join(' and ')}` };
  }
  const weight = { edit: 0, create: 0, command: 1, agent: 1 };
  const shown = all.length > 3 ? [...all].sort((a, b) => (weight[a.kind] ?? 2) - (weight[b.kind] ?? 2)).slice(0, 2) : all;
  const rest = all.filter((g) => !shown.includes(g)).reduce((sum, g) => sum + g.count, 0);
  const parts = all.filter((g) => shown.includes(g)).map(words);
  const lead = upper([...new Set(parts)].join(', ')) + (rest ? ` and ${plural(rest, 'other step')}` : '');
  const main = [...all].sort((a, b) => (weight[a.kind] ?? 2) - (weight[b.kind] ?? 2))[0];
  return { ...out, icon: all.length === 1 ? all[0].icon : main.icon, lead };
}
const OWN_WORDS_BY_NAME = new Set(Object.keys(OWN_WORDS).map(spaced));

// A step that did not work out, or was not allowed at all, did not happen.
const TRIED = { read: 'read', edit: 'edit', create: 'write', page: 'read', agent: 'start a helper:', tell: 'write to', skill: 'use the skill' };
const REFUSED = { command: 'run', web: 'search the web for', search: 'search for', find: 'look for' };
const triedWords = (step, status) => {
  const verb = TRIED[step.kind] || (status === 'denied' && REFUSED[step.kind]);
  return verb ? `Tried to ${verb}` : step.done;
};

/** What is going on right now. `crew`: how many helpers work for the chat, theirs too (atWork); else those of these steps are counted. */
export function liveWords(blocks, root = '', agents = null, crew = 0) {
  const running = blocks.filter((b) => b.type === 'tool' && b.status === 'running');
  if (!running.length) return { lead: 'Thinking', target: '', mono: false, since: null };
  const since = Math.min(...running.map((b) => b.startedAt || Date.now()));
  const working = running.filter((b) => kindOf(b) === 'agent');
  if (working.length > 1) {
    const waiting = Object.values(agents || {}).filter((s) => s === 'queued').length;
    const all = Math.max(crew, working.length);
    return { lead: waiting && waiting < all ? `${plural(all - waiting, 'helper')} at work, ${waiting} waiting for a turn` : `${plural(all, 'helper')} at work`, target: '', mono: false, since };
  }
  const steps = running.map((b) => describeStep(b, root));
  const same = steps.length > 1 && steps.every((s) => s.kind === steps[0].kind);
  if (same && steps[0].path) return { lead: `${steps[0].live} ${plural(new Set(steps.map((s) => s.path)).size, 'file')}`, target: '', mono: false, since };
  const step = steps[0];
  return { lead: step.live, target: step.path ? fileName(step.path) : step.target, mono: step.mono, since: running[0].startedAt || since };
}

// ── Details ──────────────────────────────────────────────────────────────

const openFile = (el, path, reveal = false) => el.dispatchEvent(new CustomEvent('open-file', { bubbles: true, detail: { path, reveal } }));

function fileLink(path, root, line) {
  const shown = relPath(path, root);
  const at = shown.replace(/\\/g, '/').lastIndexOf('/') + 1;
  const el = h('button.file-link', { type: 'button', dataset: { tip: 'Open file' } }, at ? h('span.dir', shown.slice(0, at)) : null, h('span', shown.slice(at)), line ? h('span.dir', `:${line}`) : null);
  el.addEventListener('click', () => openFile(el, path));
  return el;
}

const label = (text) => h('div.work-step-label', text);
export const cleanOutput = (text) =>
  String(text || '')
    // eslint-disable-next-line no-control-regex
    .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)|\u001b\[[0-9;?]*[ -/]*[@-~]|\u001b[@-_]/g, '')
    .replace(/\r\n/g, '\n')
    .replace(/[^\n]*\r(?=[^\n])/g, '')
    .replace(/\r/g, '');

/** Lines in a box: the first or the last of them, and a button for the rest. */
function lineBox(lines, { max = 12, from = 'start', row = (line) => h('span', line, '\n'), cls = '', what = 'lines' } = {}) {
  const body = h('pre.box-body');
  const el = h('div.box.selectable', { class: cls, dir: 'ltr' }, body);
  if (lines.length <= max + 3) {
    body.append(...lines.map(row));
    return el;
  }
  const at = from === 'end' ? lines.length - max : 0;
  body.append(...lines.slice(at, at + max).map((line, i) => row(line, at + i)));
  const more = h('button.unfold', { type: 'button' }, `Show all ${digits.format(lines.length)} ${what}`);
  more.addEventListener('click', () => {
    if (from === 'end') body.prepend(...lines.slice(0, at).map(row));
    else body.append(...lines.slice(max).map((line, i) => row(line, max + i)));
    el.classList.add('tall');
    giveWay(more, body, `All ${digits.format(lines.length)} ${what}`);
  });
  if (from === 'end') el.prepend(more);
  else el.append(more);
  return el;
}

export const textBox = (text, options) => lineBox(cleanOutput(text).replace(/\s+$/, '').split('\n'), options);

export function listing(text, path, first = 1, max = 16) {
  const lines = String(text).replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n');
  const tokens = highlightLines(lines.join('\n'), languageOf(path));
  const digits = String(first + lines.length - 1).length;
  const el = lineBox(tokens, { max, cls: 'numbered', row: (line, i) => h('span.line', h('span.line-no', { 'aria-hidden': 'true' }, String(first + i)), h('span', tokenNodes(line), '\n')) });
  el.style.setProperty('--digits', digits);
  return el;
}

/** A file as Read gives it: lines with their numbers in front. */
export function numberedLines(result) {
  const lines = [];
  let first = 0;
  let extra = '';
  for (const line of String(result || '').split('\n')) {
    const m = /^\s*(\d+)\t(.*)$/.exec(line);
    if (m) {
      if (!first) first = +m[1];
      lines.push(m[2]);
    } else if (lines.length && line.trim()) extra = extra || line.trim();
  }
  const more = /^\[\.\.\. ([\d,]+) more lines/.exec(extra);
  return lines.length ? { first, lines, more: more ? +more[1].replace(/,/g, '') : 0 } : null;
}

/** A command's result → its output, its errors and its exit code. */
export function shellResult(result) {
  let text = withoutCost(String(result || ''));
  let code = null;
  text = text.replace(/\n*Exit code: (-?\d+)\s*$/, (_, c) => {
    code = +c;
    return '';
  });
  let err = '';
  if (/^stdout:\n|^stderr:\n/.test(text)) {
    const at = text.startsWith('stderr:\n') ? 0 : text.indexOf('\n\nstderr:\n');
    if (at >= 0) {
      err = text.slice(at).replace(/^\s*stderr:\n/, '');
      text = text.slice(0, at);
    }
    text = text.replace(/^stdout:\n/, '');
  }
  if (text.trim() === '(no output)') text = '';
  return { out: text, err, code };
}

/** Search hits by file: [{ path, count?, hits: [{ line, text }] }]. */
export function searchHits(result, mode = '') {
  const files = new Map();
  const note = [];
  for (const raw of String(result || '').split('\n')) {
    const line = raw.replace(/\r$/, '');
    if (!line.trim()) continue;
    if (/^\[Meccha:|^Total matches:|^No (matches|files)/i.test(line)) {
      note.push(line.replace(/^\[Meccha:\s*/, '').replace(/\]$/, ''));
      continue;
    }
    const hit = mode === 'files_with_matches' ? null : /^((?:[A-Za-z]:)?[^:\n]+):(\d+)(?::\s?(.*))?$/.exec(line);
    const path = hit ? hit[1] : line.trim();
    const file = files.get(path) || { path, hits: [] };
    if (hit && hit[3] != null) file.hits.push({ line: +hit[2], text: hit[3].trim() });
    else if (hit) file.count = +hit[2];
    files.set(path, file);
  }
  return { files: [...files.values()], note: note.join(' ') };
}

/** WebSearch's list → [{ title, url, text }]. */
export function webHits(result) {
  const out = [];
  for (const m of String(result || '').matchAll(/^\d+\. (.+)\n {3}(https?:\/\/\S+)((?:\n {3}(?!via ).+)*)/gm)) out.push({ title: m[1], url: m[2], text: flat(m[3]) });
  return out;
}

/** The plan in a TodoWrite or TaskList step: [{ text, status }]. */
export function planItems(block) {
  const input = block.input || {};
  if (Array.isArray(input.todos)) return input.todos.filter(Boolean).map((t) => ({ text: flat(t.status === 'in_progress' ? t.activeForm || t.content : t.content), status: t.status || 'pending' }));
  if (block.name === 'TaskList' || block.name === 'TaskCreate' || block.name === 'TaskGet' || block.name === 'TaskUpdate') {
    try {
      const at = String(block.result || '').search(/[[{]/);
      const data = JSON.parse(String(block.result).slice(at));
      return (Array.isArray(data) ? data : [data]).filter((t) => t && t.subject).map((t) => ({ text: flat(t.subject), status: t.status || 'pending' }));
    } catch {}
  }
  return null;
}

const PLAN_WORDS = { completed: 'Done', in_progress: 'In progress', pending: 'To do' };
const checklist = (items) =>
  h(
    'ul.plan-list.selectable',
    items.map((t) => h('li', { class: t.status }, h('span.plan-mark', { role: 'img', 'aria-label': PLAN_WORDS[t.status] || 'To do' }, icon(t.status === 'completed' ? 'circle-check' : t.status === 'in_progress' ? 'circle-dot' : 'circle', 14)), h('span', t.text)))
  );

const link = (url, text) => h('a', { href: '#', dataset: { tip: cut(url, 240) }, onclick: (ev) => { ev.preventDefault(); if (/^https?:/i.test(url)) window.meccha.openExternal(url); } }, text);

const parsed = (text) => {
  const s = String(text || '').trim();
  if (!/^[[{]/.test(s) || s.length > 400000) return undefined;
  try {
    return JSON.parse(s);
  } catch {
    return undefined;
  }
};

function code(text, lang) {
  const view = codeBlock();
  view.update({ text, lang, open: false });
  return view.el;
}

function valueEl(value) {
  if (Array.isArray(value) && value.every((v) => typeof v !== 'object') && value.join(', ').length < 300) return h('span', value.join(', '));
  if (value && typeof value === 'object') return textBox(JSON.stringify(value, null, 2), { max: 10, cls: 'plain' });
  const text = String(value);
  return text.length > 300 || text.split('\n').length > 4 ? textBox(text, { max: 6, cls: 'plain wrap' }) : h('span', text);
}

/** What a tool was given, as names and values instead of JSON. */
export function fields(input, skip = []) {
  const entries = Object.entries(input || {}).filter(([k, v]) => !skip.includes(k) && v != null && v !== '');
  if (!entries.length) return null;
  return h('dl.fields.selectable', entries.map(([k, v]) => [h('dt', upper(spaced(k))), h('dd', valueEl(v))]));
}

function resultEl(text, { md = false } = {}) {
  const value = String(text || '');
  if (!value.trim()) return null;
  const data = parsed(value);
  if (data !== undefined) return textBox(JSON.stringify(data, null, 2), { max: 14 });
  if (md) return h('div.report', renderMarkdown(value));
  return textBox(value, { max: 14, cls: 'wrap' });
}

function picture(path) {
  const img = h('img.work-step-picture', { alt: fileName(path) });
  window.meccha
    .thumbnail({ path, size: 480 })
    .then((res) => (res && res.ok ? (img.src = res.dataUrl) : img.remove()))
    .catch(() => img.remove());
  img.addEventListener('click', () => openFile(img, path));
  return img;
}

/** The last lines a running command wrote, or how far another step says it is. */
const tailOf = (block) => cleanOutput((block.tail || []).join('\n')).replace(/\s+$/, '').split('\n').filter((line, i, all) => line.trim() || all.length > 1);

const DECIDED = { allow: 'You said yes', always: 'You said yes, and not to ask again', deny: 'You said no', stop: 'You stopped it' };

/** Everything about one step: what the person answered, what it was, what Meccha saw. */
export function stepDetail(block, root) {
  const el = detail(block, root);
  const { decision } = block;
  if (decision && DECIDED[decision.choice]) el.prepend(h('div.work-step-note.selectable', `${DECIDED[decision.choice]}${decision.note ? `: ${decision.note}` : ''}`));
  // The step's own picture is in its detail already.
  const last = kindOf(block) === 'read' ? null : picturesOf(block, root).pop();
  if (last) el.append(viewEl(last, { label: 'Open the file', onclick: (at, view) => openFile(at, view.file) }));
  return el;
}

/** Made for its kind. */
function detail(block, root) {
  const input = block.input && typeof block.input === 'object' ? block.input : {};
  const step = describeStep(block, root);
  const el = h('div.work-step-detail');
  const bad = block.status === 'error' || block.status === 'denied';
  const add = (...nodes) => el.append(...nodes.flat().filter(Boolean));
  const file = step.path ? h('div.work-step-file', fileLink(step.path, root), copyButton(() => step.path, { tip: 'Copy path' }), revealButton(step.path)) : null;

  if (step.kind === 'command') {
    const command = commandOf(input, root) || input.code || input.script || '';
    if (input.description) add(h('div.work-step-note', flat(input.description)));
    const { out, err, code: exit } = shellResult(block.result);
    const box = h('div.shell', h('div.shell-command', h('span.prompt', { 'aria-hidden': 'true' }, '$'), h('code.selectable', { dir: 'ltr' }, highlightLines(command, 'bash').flatMap((line, i) => [i ? '\n' : '', ...tokenNodes(line)])), copyButton(() => command, { tip: 'Copy command' })));
    if (out.trim()) box.append(textBox(out, { max: 14, from: 'end' }));
    if (err.trim()) box.append(out.trim() ? label('Errors') : '', textBox(err, { max: 14, from: 'end' }));
    const tail = block.status === 'running' ? tailOf(block) : [];
    if (tail.length) box.append(lineBox(tail, { max: 14, from: 'end' }));
    else if (!out.trim() && !err.trim()) box.append(h('div.shell-empty', block.status === 'running' ? 'No output yet' : 'No output'));
    add(box);
    if (exit) add(h('div.work-step-note.bad', `Ended with exit code ${exit}`));
    return el;
  }
  if (step.kind === 'edit' || step.kind === 'create') {
    add(file);
    const rows = changesOf(block);
    if (bad) add(textBox(block.result, { max: 8, cls: 'wrap bad' }));
    if (rows && rows.length) add(step.kind === 'create' && typeof input.content === 'string' ? listing(input.content, step.path) : diffView(null, null, { path: step.path, rows }));
    else if (!bad) add(fields(input, PATH_KEYS), resultEl(block.result));
    return el;
  }
  if (step.kind === 'read') {
    add(file);
    const found = bad ? null : numberedLines(block.result);
    if (isPicture(step.path) && !bad) add(picture(step.path));
    else if (found) {
      add(listing(found.lines.join('\n'), step.path, found.first));
      if (found.more) add(h('div.work-step-note', `${plural(found.more, 'more line')} in the file`));
    } else add(resultEl(block.result) || h('div.work-step-note', block.status === 'running' ? 'Reading' : 'The file is empty'));
    return el;
  }
  if ((step.kind === 'search' || step.kind === 'find') && !bad) {
    const { files, note } = searchHits(block.result, step.kind === 'find' ? 'files_with_matches' : input.output_mode);
    if (input.glob && step.kind === 'search') add(h('div.work-step-note', `Only in files like ${input.glob}`));
    if (files.length) {
      const max = files.some((f) => f.hits.length) ? 8 : 12;
      const row = (f) => h('li', h('div.search-file', fileLink(f.path, root), f.count ? h('span.dir', plural(f.count, 'match', 'matches')) : null), f.hits.slice(0, 5).map((x) => h('div.search-hit', h('span.line-no', String(x.line)), h('code', cut(x.text, 300)))), f.hits.length > 5 ? h('div.search-hit', h('span.line-no'), h('span.dir', `${f.hits.length - 5} more`)) : null);
      const ul = h('ul.hits.selectable', files.slice(0, max).map(row));
      add(ul);
      if (files.length > max) {
        const more = h('button.unfold', { type: 'button' }, `Show all ${digits.format(files.length)} files`);
        more.addEventListener('click', () => {
          const rows = files.slice(max).map(row);
          ul.append(...rows);
          giveWay(more, rows[0]);
        });
        add(more);
      }
    } else add(h('div.work-step-note', block.status === 'running' ? 'Searching' : 'Nothing found'));
    if (files.length && note) add(h('div.work-step-note', upper(note)));
    return el;
  }
  if (step.kind === 'web' && !bad) {
    const hits = webHits(block.result);
    if (hits.length) add(h('ul.web-hits.selectable', hits.map((x) => h('li', link(x.url, x.title), h('div.dir', hostOf(x.url)), x.text ? h('p', cut(x.text, 220)) : null))));
    else add(resultEl(block.result) || h('div.work-step-note', block.status === 'running' ? 'Searching' : 'Nothing found'));
    return el;
  }
  if (step.kind === 'page' && !bad) {
    const url = String(input.url || '');
    const title = (/^Title: (.+)$/m.exec(block.result || '') || [])[1];
    add(h('div.work-step-file.selectable', link(url, title || url)));
    if (title) add(h('div.work-step-note.selectable', url));
    if (input.prompt) add(h('div.work-step-note.selectable', `Looking for: ${flat(input.prompt)}`));
    add(textBox(String(block.result || '').replace(/^(URL|Content-Type|Title): .*\n/gm, '').trim() || (block.status === 'running' ? 'Loading' : 'Empty page'), { max: 10, cls: 'wrap prose' }));
    return el;
  }
  const word = wordLine(block);
  if (word) {
    add(h('div.work-step-note', { dir: 'auto' }, word.who), word.note ? h('div.work-step-note', word.note) : null, h('div.report.selectable', { dir: 'auto' }, renderMarkdown(word.text)));
    return el;
  }
  const items = step.kind === 'plan' && !bad ? planItems(block) : null;
  if (items && items.length) {
    add(checklist(items));
    return el;
  }
  if (step.kind === 'agent') {
    const type = flat(input.subagent_type || input.subagentType);
    if (type || input.run_in_background) add(h('div.work-step-note', [type && `${upper(spaced(type))} helper`, input.run_in_background && 'in the background'].filter(Boolean).join(', ')));
    if (input.prompt) add(label('Task'), textBox(input.prompt, { max: 5, cls: 'wrap prose' }));
    if (block.result) add(label(bad ? 'What went wrong' : 'Report'), bad ? textBox(block.result, { cls: 'wrap bad' }) : resultEl(reportText(withoutCost(block.result)), { md: true }));
    return el;
  }
  if (step.kind === 'ask') {
    const questions = Array.isArray(input.questions) ? input.questions : [input];
    add(questions.filter((q) => q && q.question).map((q) => h('div.question.selectable', h('p', flat(q.question)), Array.isArray(q.options) ? h('ul', q.options.map((o) => h('li', flat((o && o.label) || o)))) : null)));
    if (block.result) add(label('Answer'), textBox(String(block.result).replace(/^User answers:\n/, ''), { cls: 'wrap' }));
    return el;
  }
  if (typeof input.plan === 'string') {
    add(h('div.report', renderMarkdown(input.plan)));
    return el;
  }
  const said = block.status === 'running' ? tailOf(block) : [];
  if (block.name === 'LookUp' && !bad) {
    const about = lookedUp(input);
    if (about.length) add(h('ul.selectable', about.map((words) => h('li', { dir: 'auto' }, words))));
    add(said.length ? textBox(said.join('\n'), { cls: 'wrap prose' }) : resultEl(block.result) || h('div.work-step-note', 'Nothing to show yet'));
    return el;
  }
  const given = step.kind === 'skill' ? null : fields(input);
  if (given) add(given);
  const result = bad ? textBox(block.result || 'No reason given', { cls: 'wrap bad' }) : resultEl(block.result);
  if (result) add(given ? label(bad ? 'What went wrong' : 'Result') : null, result);
  if (said.length) add(textBox(said.join('\n'), { cls: 'wrap prose' }));
  if (!given && !result && !said.length) add(h('div.work-step-note', block.status === 'running' ? 'Nothing to show yet' : 'Nothing more to show'));
  return el;
}

function revealButton(path) {
  const el = h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Show in folder' } }, icon('folder-open', 14));
  el.addEventListener('click', () => openFile(el, path, true));
  return el;
}

// ── Steps ────────────────────────────────────────────────────────────────

const STATUS_WORDS = { error: 'Failed', denied: 'Not allowed', stopped: 'Stopped' };
const stamp = (b) => (b.type === 'thinking' ? `k${(b.text || '').length}${b.live ? 'l' : ''}` : `${b.status}:${(b.result || '').length}:${b.status === 'running' ? (b.tail || []).join('\n') : ''}:${(b.views || []).length}:${b.who || ''}:${b.note || ''}`);

/** A small fact at the end of a step's row: lines changed, lines read, hits. */
function factEl(block, step) {
  if (block.type !== 'tool' || !succeeded(block) || block.status === 'running') return null;
  if (step.kind === 'edit' || step.kind === 'create') {
    const rows = changesOf(block);
    return rows ? changeCount(countChanges(rows)) : null;
  }
  if (step.kind === 'read') {
    const found = numberedLines(block.result);
    return found ? h('span.fact.tnum', found.first > 1 || found.more ? `lines ${found.first}–${found.first + found.lines.length - 1}` : plural(found.lines.length, 'line')) : null;
  }
  if (step.kind === 'search' || step.kind === 'find') {
    const { files } = searchHits(block.result, step.kind === 'find' ? 'files_with_matches' : (block.input || {}).output_mode);
    const hits = files.reduce((sum, f) => sum + f.hits.length, 0);
    return h('span.fact.tnum', !files.length ? 'nothing found' : hits ? `${plural(hits, 'hit')} in ${plural(files.length, 'file')}` : plural(files.length, 'file'));
  }
  if (step.kind === 'web') {
    const count = webHits(block.result).length;
    return count ? h('span.fact.tnum', plural(count, 'result')) : null;
  }
  return null;
}

export function changeCount({ added, removed }) {
  if (!added && !removed) return null;
  return h('span.changes.tnum', added ? h('span.plus', `+${digits.format(added)}`) : null, removed ? h('span.minus', `−${digits.format(removed)}`) : null);
}

const openSteps = new WeakSet(); // blocks whose detail is open, also after coming back to the chat
export const isStepOpen = (block) => openSteps.has(block);

function thoughtBody() {
  const view = markdownView();
  view.el.classList.add('thought');
  return view;
}

function stepRow(root, all) {
  const mark = h('span.work-step-mark');
  const words = h('span.work-step-words');
  const side = h('span.work-step-side');
  const time = h('span.work-step-time.tnum');
  const main = h('button.work-step-main', { type: 'button', 'aria-expanded': 'false' }, mark, words, side, time, h('span.work-step-chevron', icon('chevron-right', 14)));
  const pic = thumb({ all });
  const body = h('div.work-step-body', { hidden: true });
  const el = h('li.work-step', h('div.work-step-head', main, pic.el), body);
  let block = null;
  let key = '';
  let drawn = '';
  let thought = null;

  const drawBody = () => {
    const open = openSteps.has(block);
    main.setAttribute('aria-expanded', String(open));
    body.hidden = !open;
    if (!open || drawn === key) return;
    drawn = key;
    if (block.type === 'thinking') {
      if (!thought) {
        thought = thoughtBody();
        clear(body).append(thought.el);
      }
      thought.update(block.text, !!block.live);
    } else keepFocus(body, () => clear(body).append(stepDetail(block, root)), main);
  };
  main.addEventListener('click', () => {
    if (openSteps.has(block)) openSteps.delete(block);
    else openSteps.add(block);
    drawBody();
  });

  return {
    el,
    update(next) {
      const nextKey = `${next.type}:${stamp(next)}`;
      if (next !== block && block && openSteps.has(block) && block.type === next.type && (block.type === 'thinking' || block.id === next.id)) openSteps.add(next);
      if (next === block && nextKey === key) return;
      block = next;
      key = nextKey;
      const step = describeStep(block, root);
      const running = block.type === 'thinking' ? !!block.live : block.status === 'running';
      const tried = block.type === 'tool' && !succeeded(block);
      el.className = `work-step ${block.type === 'tool' ? block.status : ''}`;
      mark.replaceChildren(icon(running ? 'circle-dashed' : step.icon, 14));
      const target = block.type === 'thinking' ? cut(flat(block.text).replace(/[*_`#]/g, ''), 160) : step.target;
      words.replaceChildren(h('span.verb', running ? step.live : tried ? triedWords(step, block.status) : step.done), target ? h('span.target', { class: step.mono ? 'mono' : '', dir: step.mono ? 'ltr' : 'auto' }, cut(target, 240)) : '', step.where ? h('span.where', `in ${step.where}`) : '');
      side.replaceChildren(STATUS_WORDS[block.status] ? h('span.flag', { class: block.status }, STATUS_WORDS[block.status]) : factEl(block, step) || '');
      const took = block.endedAt && block.startedAt ? block.endedAt - block.startedAt : 0;
      time.textContent = !running && took >= 1000 && (step.kind === 'command' || step.kind === 'agent' || took >= 5000) ? formatDuration(took) : '';
      pic.update(picturesOf(block, root));
      drawBody();
    },
    tick(now) {
      if (block.type === 'tool' && block.status === 'running' && block.startedAt && now - block.startedAt >= 1000) time.textContent = formatDuration(now - block.startedAt);
    },
  };
}

/**
 * The line and what is behind it. options: root (the chat's folder), open,
 * onToggle(open), fox (the one of the reply, to stand in the line while it is
 * live), pictures() (all of the chat, for the large view). update(blocks, { live, waits, agents, crew }), and tick(now) once a
 * second while it is live.
 */
export function workGroup({ root = '', open = false, onToggle = () => {}, fox = null, pictures = null } = {}) {
  const mark = h('span.work-mark');
  const words = h('span.work-words');
  const flags = h('span.work-flags');
  const time = h('span.work-time.tnum');
  const line = h('button.work-line', { type: 'button', 'aria-expanded': String(open) }, mark, words, flags, time, h('span.work-chevron', icon('chevron-right', 14)));
  const crew = h('ul.crew', { hidden: true });
  const tail = h('pre.work-tail', { hidden: true, 'aria-hidden': 'true', dir: 'ltr' });
  const body = h('div.work-body', { hidden: true });
  const pic = thumb({ all: pictures, large: true });
  const el = h('div.work', h('div.work-head', line, pic.el), crew, tail, body);
  let blocks = [];
  let state = { live: false, agents: null, crew: 0 };
  let key = '';
  let lineKey = '';
  let markKey = '';
  let steps = null; // rows, once opened
  let single = null; // the one step's detail, without a row around it
  let since = Date.now();
  let shownAt = 0;
  let later = null;

  const setMark = (next, make) => {
    if (markKey === next) return;
    mark.classList.toggle('left', markKey === 'fox');
    markKey = next;
    mark.replaceChildren(make());
  };

  const drawBody = () => {
    line.setAttribute('aria-expanded', String(open));
    body.hidden = !open;
    if (!open) {
      // How it is laid out is settled anew when it opens, never under the
      // eyes and the keyboard of somebody who is in it.
      if (steps && blocks.length === 1) {
        steps = null;
        clear(body);
      }
      return;
    }
    const lone = blocks.length === 1 && !state.live && !steps;
    if (lone) {
      const next = `${stamp(blocks[0])}`;
      if (single === next) return;
      single = next;
      body.className = 'work-body lone';
      if (blocks[0].type === 'thinking') {
        const view = thoughtBody();
        view.update(blocks[0].text, false);
        clear(body).append(view.el);
      } else keepFocus(body, () => clear(body).append(stepDetail(blocks[0], root)), line);
      return;
    }
    if (!steps) {
      single = null;
      steps = [];
      body.className = 'work-body';
      keepFocus(body, () => clear(body).append(h('ul.work-steps')), line);
    }
    const ul = body.firstChild;
    while (steps.length > blocks.length) steps.pop().el.remove();
    blocks.forEach((block, i) => {
      if (!steps[i]) {
        steps[i] = stepRow(root, pictures);
        ul.append(steps[i].el);
      }
      steps[i].update(block);
      if (state.live) steps[i].tick(Date.now());
    });
  };

  line.addEventListener('click', () => {
    open = !open;
    onToggle(open);
    drawTail();
    drawBody();
  });

  const wordsEl = ({ lead, target, mono, where }) => {
    words.replaceChildren(h('span.lead', lead), target ? h('span.target', { class: mono ? 'mono' : '', dir: mono ? 'ltr' : 'auto' }, cut(target, 200)) : '', where ? h('span.where', `in ${where}`) : '');
  };

  const drawLine = () => {
    clearTimeout(later);
    el.classList.toggle('live', state.live);
    if (state.live) {
      const now = state.waits ? { lead: 'Waiting for you' } : liveWords(blocks, root, state.agents, state.crew);
      const next = `live:${now.lead}:${now.target}`;
      if (next !== lineKey) {
        // Quick steps would make the words flicker: each stays a moment.
        const wait = lineKey.startsWith('live') ? shownAt + 380 - performance.now() : 0;
        if (wait > 0) {
          later = setTimeout(drawLine, wait);
          return;
        }
        lineKey = next;
        shownAt = performance.now();
        since = now.since || Date.now();
        wordsEl(now);
        flags.replaceChildren();
        time.textContent = '';
      }
      setMark('fox', () => {
        if (fox) return fox.el;
        const own = workingFox();
        own.does('use');
        return own.el;
      });
    } else {
      const sum = summarize(blocks, root);
      const took = blocks.length === 1 && blocks[0].endedAt && blocks[0].startedAt ? blocks[0].endedAt - blocks[0].startedAt : 0;
      const next = JSON.stringify([sum, took]);
      if (next === lineKey) return;
      lineKey = next;
      wordsEl(sum);
      time.textContent = took >= 1000 && /^(command|agent)$/.test(kindOf(blocks[0])) ? formatDuration(took) : '';
      const alone = blocks.filter((b) => b.type === 'tool').length === 1;
      const flag = (count, tone) => (count ? h('span.flag', { class: tone }, alone ? STATUS_WORDS[tone] : `${count} ${STATUS_WORDS[tone].toLowerCase()}`) : '');
      flags.replaceChildren(changeCount(sum) || '', flag(sum.failed, 'error'), flag(sum.denied, 'denied'), flag(sum.stopped, 'stopped'));
      setMark(sum.icon, () => icon(sum.icon, 16));
    }
  };

  const drawCrew = () => {
    const agents = state.live ? blocks.filter((b) => b.type === 'tool' && b.status === 'running' && kindOf(b) === 'agent') : [];
    const many = agents.length > 1 && !open;
    crew.hidden = !many;
    const next = many ? agents.map((b) => b.id).join() : '';
    if (crew.dataset.key === next) return;
    crew.dataset.key = next;
    crew.replaceChildren(...(many ? agents.slice(0, 5).map((b) => h('li', { dir: 'auto' }, cut(describeStep(b, root).target, 120))) : []), ...(agents.length > 5 ? [h('li', `and ${agents.length - 5} more`)] : []));
  };

  /** The last lines of a step that runs, under the quiet line. What it does on this computer stands above the message box. */
  const drawTail = () => {
    const running = state.live && !open ? blocks.filter((b) => b.type === 'tool' && b.status === 'running' && kindOf(b) !== 'computer' && (b.tail || []).length) : [];
    const lines = running.length === 1 ? tailOf(running[0]).slice(kindOf(running[0]) === 'command' ? -4 : -5) : [];
    const indent = Math.min(...lines.filter((l) => l.trim()).map((l) => /^\s*/.exec(l)[0].length));
    const text = lines.map((l) => cut(l.slice(indent), 200)).join('\n');
    tail.hidden = !text.trim();
    tail.classList.toggle('in-words', !!text && kindOf(running[0]) !== 'command');
    if (tail.textContent !== text) tail.textContent = text;
  };

  return {
    el,
    /** Open it without anybody having asked for it: the page stays where it is. */
    open() {
      if (open) return;
      open = true;
      drawTail();
      drawBody();
    },
    update(nextBlocks, nextState) {
      const live = !!nextState.live;
      const nextKey = `${live}${!!nextState.waits}|${nextBlocks.map(stamp).join()}|${nextState.agents ? Object.values(nextState.agents).join() : ''}|${nextState.crew || 0}`;
      if (nextKey === key) return;
      if (live && !state.live) since = Date.now();
      key = nextKey;
      blocks = nextBlocks;
      state = { live, waits: !!nextState.waits, agents: nextState.agents || null, crew: nextState.crew || 0 };
      pic.update(blocks.flatMap((b) => picturesOf(b, root)));
      drawLine();
      drawCrew();
      drawTail();
      drawBody();
    },
    tick(now) {
      if (!state.live) return;
      time.textContent = now - since >= 2000 ? formatDuration(now - since) : '';
      if (steps && open) for (const step of steps) step.tick(now);
    },
  };
}
