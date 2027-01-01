// What happened in a chat, read out of its messages: the plan, the files, the
// commands, the helpers and the sources. Pure functions, no page: panel.js
// draws the result, scripts/activity.test.js checks it.
//
// The shapes of the inputs and results are those of the CLI's tools (src/tools
// in the repository); an unknown tool is left out, never an error.

const str = (v) => (typeof v === 'string' ? v : '');
const oneLine = (v) => str(v).replace(/\s+/g, ' ').trim();
const firstLine = (v) => str(v).split('\n').map((l) => l.trim()).find(Boolean) || '';

/** A result without what the program adds to a long step for the model, "[took 8 s]": the window has a clock of its own. */
export const withoutCost = (text) => str(text).replace(/\n+\[took \d[^\]\n]*\](?=(?:\n\[[^\n]*\])*\s*$)/, '');

/** Every tool call of a chat in order. A call made through ToolSearch counts as the tool it calls. */
export function toolCalls(messages) {
  const calls = [];
  for (const msg of messages || []) {
    if (!msg || msg.role !== 'assistant') continue;
    for (const block of msg.blocks || []) {
      if (block.type !== 'tool') continue;
      const input = block.input && typeof block.input === 'object' ? block.input : {};
      const through = block.name === 'ToolSearch' && str(input.tool) && input.input && typeof input.input === 'object';
      calls.push({
        id: block.id,
        name: through ? input.tool : str(block.name),
        input: through ? input.input : input,
        result: withoutCost(block.result),
        status: block.status,
        startedAt: block.startedAt || 0,
        endedAt: block.endedAt || 0,
        block,
        msg,
      });
    }
  }
  return calls;
}

/** Changes whenever activityOf() would give something else. Cheap: called while a reply streams. */
export function activitySignature(messages) {
  let out = '';
  for (const msg of messages || []) {
    if (msg.role !== 'assistant') continue;
    out += msg.done ? '|' : '~';
    for (const b of msg.blocks || []) if (b.type === 'tool') out += `${b.id}${str(b.status)[0]}${b.job ? b.job.status : ''}`;
    if (!msg.done && msg.agents) out += JSON.stringify(msg.agents);
  }
  return out;
}

export function activityOf(messages, { cwd = '' } = {}) {
  const calls = toolCalls(messages);
  const last = (messages || [])[(messages || []).length - 1];
  const activity = {
    working: !!last && last.role === 'assistant' && !last.done,
    plan: planOf(calls),
    files: filesOf(calls, cwd),
    commands: commandsOf(calls),
    agents: agentsOf(calls),
    sources: sourcesOf(calls),
  };
  activity.empty = !activity.plan && !activity.files.length && !activity.commands.length && !activity.agents.length && !activity.sources.length;
  return activity;
}

/** 'a file' / 'n files' */
export const count = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** 800 → '0.8 s', 48200 → '48 s', 125000 → '2 min 5 s' */
export function duration(ms) {
  if (!(ms >= 0)) return '';
  if (ms < 950) return `${Math.max(0.1, Math.round(ms / 100) / 10)} s`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m} min ${s % 60} s` : `${m} min`;
  return m % 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${Math.floor(m / 60)} h`;
}

const failed = (call) => call.status === 'error' || call.status === 'denied';

// ── Plan ─────────────────────────────────────────────────────────────────

const STEP = new Set(['pending', 'in_progress', 'completed', 'stopped']);

function subjectIn(result) {
  const quoted = /"subject": ("(?:[^"\\]|\\.)*")/.exec(result);
  try {
    return quoted ? JSON.parse(quoted[1]) : '';
  } catch {
    return '';
  }
}

/** The list the model keeps: TodoWrite, or the Task tools, whichever was touched last. */
export function planOf(calls) {
  let todos = null;
  let todosAt = -1;
  let tasksAt = -1;
  const tasks = new Map();
  const set = (id, fields) => {
    const task = tasks.get(id) || { text: '', active: '', status: 'pending' };
    for (const [k, v] of Object.entries(fields)) if (str(v)) task[k] = str(v);
    tasks.set(id, task);
  };
  calls.forEach((call, at) => {
    if (failed(call)) return;
    const { name, input, result } = call;
    if (name === 'TodoWrite') {
      if (!Array.isArray(input.todos)) return;
      todos = input.todos;
      todosAt = at;
    } else if (name === 'TaskCreate') {
      const id = (/Created task (\S+?):/.exec(result) || [])[1] || call.id;
      set(id, { text: input.subject, active: input.activeForm });
      tasksAt = at;
    } else if (name === 'TaskUpdate' && str(input.taskId)) {
      // A task from before this chat's first message is known from the answer.
      if (!tasks.has(input.taskId)) set(input.taskId, { text: subjectIn(result) });
      set(input.taskId, { text: input.subject, active: input.activeForm, status: input.status });
      tasksAt = at;
    } else if (name === 'TaskList') {
      for (const m of result.matchAll(/^- (\S+) \[(\w+)\] (.*)$/gm)) set(m[1], { status: m[2], text: m[3] });
      if (tasks.size) tasksAt = at;
    } else if (name === 'TaskStop') {
      const id = str(input.task_id) || str(input.taskId);
      if (tasks.has(id)) set(id, { status: 'stopped' });
    }
  });
  const rows = tasksAt > todosAt
    ? [...tasks.values()]
    : (todos || []).map((t) => ({ text: str(t && t.content), active: str(t && t.activeForm), status: str(t && t.status) }));
  const steps = rows
    .filter((s) => s.text.trim())
    .map((s) => ({ text: oneLine(s.text), active: oneLine(s.active), status: STEP.has(s.status) ? s.status : 'pending' }));
  if (!steps.length) return null;
  return { steps, done: steps.filter((s) => s.status === 'completed').length, total: steps.length };
}

// ── Lines and counts ─────────────────────────────────────────────────────

export function linesOf(text) {
  const clean = str(text).replace(/\r\n/g, '\n');
  return clean === '' ? [] : clean.replace(/\n$/, '').split('\n');
}

/** Line by line from old to new: [{ kind: 'same' | 'del' | 'add', text }]. */
export function lineOps(oldText, newText) {
  const a = linesOf(oldText);
  const b = linesOf(newText);
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA -= 1;
    endB -= 1;
  }
  const ops = a.slice(0, start).map((text) => ({ kind: 'same', text }));
  const n = endA - start;
  const m = endB - start;
  if (n && m && n * m <= 3e6) {
    // Longest common run of lines, then walk it from the top.
    const w = m + 1;
    const len = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        len[i * w + j] = a[start + i] === b[start + j] ? len[(i + 1) * w + j + 1] + 1 : Math.max(len[(i + 1) * w + j], len[i * w + j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && a[start + i] === b[start + j]) {
        ops.push({ kind: 'same', text: a[start + i] });
        i += 1;
        j += 1;
      } else if (i < n && (j >= m || len[(i + 1) * w + j] >= len[i * w + j + 1])) {
        ops.push({ kind: 'del', text: a[start + i] });
        i += 1;
      } else {
        ops.push({ kind: 'add', text: b[start + j] });
        j += 1;
      }
    }
  } else {
    for (let i = start; i < endA; i += 1) ops.push({ kind: 'del', text: a[i] });
    for (let j = start; j < endB; j += 1) ops.push({ kind: 'add', text: b[j] });
  }
  for (let i = endA; i < a.length; i += 1) ops.push({ kind: 'same', text: a[i] });
  return ops;
}

/** The hunks of a unified diff in a tool's answer; `cut` when the answer left some out. */
export function readHunks(text) {
  const lines = str(text).split('\n');
  const hunks = [];
  let at = 0;
  let cut = false;
  while (at < lines.length) {
    const head = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(lines[at]);
    at += 1;
    if (!head) continue;
    let left = head[2] === undefined ? 1 : +head[2];
    let right = head[4] === undefined ? 1 : +head[4];
    const old = [];
    const now = [];
    while ((left > 0 || right > 0) && at < lines.length) {
      const line = lines[at];
      if (line[0] === '-') {
        old.push(line.slice(1));
        left -= 1;
      } else if (line[0] === '+') {
        now.push(line.slice(1));
        right -= 1;
      } else if (line[0] === ' ' || (line === '' && !/^\[\.\.\. \d+ chars/.test(lines[at + 1] || ''))) {
        old.push(line.slice(1));
        now.push(line.slice(1));
        left -= 1;
        right -= 1;
      } else if (line[0] !== '\\') break;
      at += 1;
    }
    if (left > 0 || right > 0) cut = true;
    if (old.length || now.length) hunks.push({ old: old.join('\n'), new: now.join('\n'), line: +head[3] || 1 });
    if (cut) break; // what follows the gap starts in the middle of a hunk
  }
  return { hunks, cut };
}

// ── Files ────────────────────────────────────────────────────────────────

const ABSOLUTE = /^(?:[a-z]:[\\/]|[\\/]|~[\\/])/i;
const IMAGE = /\.(?:png|jpe?g|gif|webp|bmp|svg)$/i;

/** One file however it is written: relative to the folder, with either slash, in any case on Windows. */
export function pathInfo(path, cwd = '') {
  const windows = /^[a-z]:|^\\\\/i.test(cwd) || /^[a-z]:|^\\\\/i.test(path) || path.includes('\\');
  const joined = ABSOLUTE.test(path) || !cwd ? path : `${cwd}/${path}`;
  const unc = /^[\\/]{2}/.test(joined) ? '/' : '';
  const parts = [];
  for (const part of joined.split(/[\\/]+/)) {
    if (part === '.' || (part === '' && parts.length)) continue;
    if (part === '..' && parts.length > 1) parts.pop();
    else parts.push(part);
  }
  const fold = (p) => (windows ? p.toLowerCase() : p);
  const full = unc + parts.join('/');
  const root = str(cwd).replace(/[\\/]+/g, '/').replace(/\/$/, '');
  const inside = root && fold(full).startsWith(`${fold(root)}/`);
  const rel = inside ? full.slice(root.length + 1) : full;
  const cut = rel.lastIndexOf('/');
  return {
    key: fold(full),
    path: windows ? full.replace(/\//g, '\\') : full,
    name: rel.slice(cut + 1) || rel,
    dir: cut > 0 ? rel.slice(0, cut) : '',
  };
}

const tally = (parts) => {
  let add = 0;
  let del = 0;
  for (const p of parts) {
    for (const op of lineOps(p.old, p.new)) {
      if (op.kind === 'add') add += 1;
      else if (op.kind === 'del') del += 1;
    }
  }
  return { add, del };
};

/** The sections of an ApplyPatch patch, each as a change to one file. */
export function readPatch(patch) {
  const files = [];
  let file = null;
  let part = null;
  for (const line of str(patch).replace(/\r\n/g, '\n').split('\n')) {
    const head = /^\s*\*\*\* (Add|Update|Delete) File:\s*(.+?)\s*$/.exec(line);
    if (head) {
      file = { path: head[2], kind: { Add: 'created', Update: 'changed', Delete: 'deleted' }[head[1]], parts: [] };
      files.push(file);
      part = null;
      continue;
    }
    const move = /^\s*\*\*\* Move to:\s*(.+?)\s*$/.exec(line);
    if (move && file) {
      file.from = file.path;
      file.path = move[1];
      continue;
    }
    if (!file || /^\s*\*\*\* /.test(line)) continue;
    if (line.startsWith('@@')) {
      part = null;
      continue;
    }
    if (!part) {
      part = { old: [], new: [] };
      file.parts.push(part);
    }
    if (line[0] !== '+') part.old.push(line.slice(1));
    if (line[0] !== '-') part.new.push(line.slice(1));
  }
  for (const f of files) f.parts = f.parts.map((p) => ({ old: p.old.join('\n'), new: p.new.join('\n') }));
  return files;
}

/** What one call did to files: [{ path, kind, parts, add, del, edits, text, partial }]. */
function changesIn({ name, input, result }) {
  const path = str(input.file_path) || str(input.path);
  if (name === 'Edit' || name === 'MultiEdit' || name === 'SymbolEdit') {
    const edits = (Array.isArray(input.edits) ? input.edits : name === 'SymbolEdit' ? [] : [input])
      .filter((e) => e && str(e.old_string))
      .map((e) => ({ old: str(e.old_string), new: str(e.new_string), all: !!e.replace_all }));
    // The answer has the real lines and their numbers; the input is what is left when it was cut.
    const { hunks, cut } = readHunks(result);
    const useAnswer = hunks.length > 0 && (!cut || !edits.length);
    const parts = useAnswer ? hunks : edits.length ? edits.map((e) => ({ old: e.old, new: e.new })) : str(input.text) ? [{ old: '', new: str(input.text) }] : [];
    return [{ path, kind: 'changed', parts, edits: edits.length ? edits : null, partial: useAnswer && cut, ...tally(parts) }];
  }
  if (name === 'Write') {
    const text = str(input.content);
    if (/^(?:Overwrote|Updated)\b/.test(result)) {
      const { hunks, cut } = readHunks(result);
      return [{ path, kind: 'changed', parts: hunks, text, partial: cut, ...tally(hunks) }];
    }
    return [{ path, kind: 'created', parts: [{ old: '', new: text, line: 1 }], text, add: linesOf(text).length, del: 0 }];
  }
  if (name === 'NotebookEdit') {
    const parts = [{ old: '', new: str(input.new_source) }];
    return [{ path: str(input.notebook_path) || path, kind: 'changed', parts: input.edit_mode === 'delete' ? [] : parts, ...(input.edit_mode === 'delete' ? { add: 0, del: 0 } : tally(parts)) }];
  }
  if (name === 'ApplyPatch') return readPatch(input.patch).map((f) => ({ ...f, ...tally(f.parts) }));
  if (name === 'Paint' || (name === 'Generate' && /^(?:run|finish)$/.test(input.action) && !(input.count > 1))) {
    return [{ path: str(input.to), kind: 'created', parts: [], add: 0, del: 0 }];
  }
  return [];
}

const FILE_TOOLS = new Set(['Edit', 'MultiEdit', 'SymbolEdit', 'Write', 'NotebookEdit', 'ApplyPatch', 'Paint', 'Generate']);
const changeCache = new WeakMap(); // block -> { status, changes }: a finished call never changes again

function changesOf(call) {
  const hit = changeCache.get(call.block);
  if (hit && hit.status === call.status) return hit.changes;
  const changes = changesIn(call).filter((c) => c.path);
  changeCache.set(call.block, { status: call.status, changes });
  return changes;
}

function applyEdits(text, edits) {
  let out = text;
  for (const e of edits) {
    if (!out.includes(e.old)) return null;
    out = e.all ? out.split(e.old).join(e.new) : out.replace(e.old, () => e.new);
  }
  return out;
}

/**
 * Files created or changed, the latest first. Calls that failed or were
 * refused changed nothing and are left out. A file made in this chat is shown
 * as one new file however often it was edited after that.
 */
export function filesOf(calls, cwd = '') {
  const files = new Map();
  calls.forEach((call, at) => {
    if (!FILE_TOOLS.has(call.name) || failed(call) || call.status === 'stopped') return;
    const running = call.status === 'running';
    for (const change of changesOf(call)) {
      const info = pathInfo(change.path, cwd);
      const from = change.from ? files.get(pathInfo(change.from, cwd).key) : null;
      if (from && !running) files.delete(from.key);
      const file = files.get(info.key) || (from && !running ? { ...from, ...info } : { ...info, id: info.key, kind: change.kind, image: IMAGE.test(info.name), changes: [], text: null, isNew: false, running: false });
      files.set(info.key, file);
      file.last = at;
      file.running = running;
      file.at = call.endedAt || call.startedAt;
      if (running) continue;
      if (change.from) file.from = pathInfo(change.from, cwd).name;
      if (change.kind === 'created') file.isNew = true;
      file.kind = change.kind === 'deleted' ? 'deleted' : file.isNew ? 'created' : 'changed';
      if (change.text !== undefined) file.text = change.text;
      else if (change.kind === 'created') file.text = change.parts.map((p) => p.new).join('\n');
      else if (file.text !== null) file.text = change.edits ? applyEdits(file.text, change.edits) : null;
      file.changes.push({ parts: change.parts, add: change.add, del: change.del, partial: !!change.partial, at: file.at });
    }
  });
  return [...files.values()]
    .map((file) => {
      if (file.kind === 'created' && file.text) {
        return { ...file, changes: [{ parts: [{ old: '', new: file.text, line: 1 }], add: linesOf(file.text).length, del: 0, partial: false, at: file.at }], add: linesOf(file.text).length, del: 0, version: `${file.changes.length}` };
      }
      const sum = (k) => (file.kind === 'deleted' ? 0 : file.changes.reduce((n, c) => n + c[k], 0));
      return { ...file, add: sum('add'), del: sum('del'), version: `${file.changes.length}` };
    })
    .sort((a, b) => b.last - a.last);
}

// ── Commands ─────────────────────────────────────────────────────────────

const SHELLS = new Set(['Bash', 'PowerShell', 'Shell']);
// eslint-disable-next-line no-control-regex
const ESCAPES = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-_])/g;

/** Commands and scripts, the latest first. */
export function commandsOf(calls) {
  const commands = [];
  const background = new Map(); // bg_1 -> command
  for (const call of calls) {
    const { name, input, result } = call;
    if (name === 'BashOutput' || name === 'TaskStop') {
      const cmd = background.get(str(input.task_id) || str(input.taskId) || str(input.bash_id) || str(input.shell_id));
      if (!cmd || failed(call)) continue;
      if (name === 'TaskStop') cmd.status = 'stopped';
      else {
        const state = (/^Task \S+ \[([^·\]]+)/.exec(result) || [])[1] || '';
        const code = /exited (\d+)/.exec(state);
        if (code) {
          cmd.exit = +code[1];
          cmd.status = cmd.exit ? 'error' : 'ok';
        } else if (/stopped/.test(state)) cmd.status = 'stopped';
        const fresh = (/\n\nNew output:\n([\s\S]*?)(?:\n\nStill running\.[^\n]*)?$/.exec(result) || [])[1];
        if (fresh && !/^\(no new output/.test(fresh)) cmd.output = `${cmd.output}\n${fresh}`.trim();
      }
      continue;
    }
    let code = '';
    if (SHELLS.has(name)) code = str(input.command);
    else if (name === 'Terminal' && input.action === 'start') code = str(input.command) || 'shell';
    else if (name === 'Script' || (name === 'Repl' && (!input.action || input.action === 'exec'))) code = str(input.code);
    if (!code.trim()) continue;
    const exit = /(?:^|\n)Exit code: (-?\d+)\s*$/.exec(result);
    const cmd = {
      id: call.id,
      code: code.trim(),
      title: oneLine(input.description) || (name === 'Script' || name === 'Repl' ? firstLine(code) : oneLine(code)),
      described: !!oneLine(input.description),
      status: call.status,
      exit: exit ? +exit[1] : null,
      startedAt: call.startedAt,
      ms: call.endedAt && call.startedAt ? call.endedAt - call.startedAt : null,
      output: (exit ? result.slice(0, exit.index) : result).replace(ESCAPES, '').trim(),
    };
    const bg = (/\bbg_\d+\b/.exec(result) || [])[0];
    if (bg && call.status === 'ok' && (input.run_in_background || /still running/i.test(result))) {
      cmd.status = 'background';
      cmd.job = bg;
      cmd.over = !!call.msg.done;
      // How it ended, as long as the program could still say so (engine.js).
      if (call.block.job) Object.assign(cmd, call.block.job);
      background.set(bg, cmd);
    }
    commands.push(cmd);
  }
  return commands.reverse();
}

// ── Agents ───────────────────────────────────────────────────────────────

const agentId = (result) => (/\[agent_id: ([^\]\s]+)\]\s*$/.exec(result) || /\b(\S+-sub-[\w-]+)/.exec(result) || [])[1] || '';
export const reportText = (result) => result.replace(/\n*\[agent_id: [^\]]*\]\s*$/, '').trim();

/** Helpers: those still working first, then the latest. */
export function agentsOf(calls) {
  const agents = [];
  const byId = new Map();
  for (const call of calls) {
    const { name, input, result } = call;
    if (name === 'AgentWait' || name === 'Agent' || name === 'Task') {
      // A background helper's report arrives with a later call.
      for (const m of result.matchAll(/<agent-report id="([^"]+)"[^>]*status="([^"]*)">\n([\s\S]*?)\n<\/agent-report>/g)) {
        const agent = byId.get(m[1]);
        if (!agent) continue;
        agent.status = m[2] === 'error' ? 'error' : 'ok';
        agent.report = reportText(m[3]);
        agent.ms = call.endedAt && agent.startedAt ? call.endedAt - agent.startedAt : null;
      }
    }
    if (name === 'TaskStop' && !failed(call) && byId.has(str(input.task_id))) byId.get(input.task_id).status = 'stopped';
    if (name !== 'Agent' && name !== 'Task') continue;
    const agent = {
      id: call.id,
      title: oneLine(input.description) || firstLine(input.prompt) || 'Helper',
      type: str(input.subagent_type),
      task: str(input.prompt).trim(),
      status: call.status,
      startedAt: call.startedAt,
      ms: call.endedAt && call.startedAt ? call.endedAt - call.startedAt : null,
      report: reportText(result),
      session: agentId(result),
    };
    const id = agent.session;
    if (id) byId.set(id, agent);
    if (call.status === 'ok' && /^(?:Started|Queued) background agent|^Still at work after|^(?:The person|Another agent) wrote to you while/.test(result)) {
      // Background helpers end with the reply that started them.
      const state = str((call.msg.agents || {})[id]);
      agent.status = call.msg.done ? (call.msg.stopped ? 'stopped' : 'ok') : state === 'queued' ? 'queued' : 'running';
      agent.ms = null;
      agent.report = '';
    }
    agents.push(agent);
  }
  const live = (a) => (a.status === 'running' || a.status === 'queued' ? 1 : 0);
  return agents.reverse().sort((a, b) => live(b) - live(a));
}

// ── Sources ──────────────────────────────────────────────────────────────

export function hostOf(url) {
  try {
    return new URL(url).host.replace(/^www\./, '');
  } catch {
    return '';
  }
}

const isWeb = (url) => /^https?:\/\//i.test(url);

function browserUrls(input) {
  const params = input.params && typeof input.params === 'object' ? input.params : input;
  if (Array.isArray(params.steps)) return params.steps.flatMap((s) => (s && typeof s === 'object' ? browserUrls(s) : []));
  return /^(?:navigate|goto|go_to_url|open|fetch)$/.test(str(input.action)) && isWeb(str(params.url)) ? [params.url] : [];
}

/** Pages opened and searches made, the latest first; a page opened twice counts once. */
export function sourcesOf(calls) {
  const pages = new Map();
  const searches = new Map();
  let order = 0;
  const page = (url, call, title = '') => {
    const key = url.replace(/#.*$/, '').replace(/\/$/, '');
    const known = pages.get(key);
    pages.set(key, {
      kind: 'page',
      id: `page:${key}`,
      url,
      host: hostOf(url),
      title: title || (known && known.title) || '',
      status: call.status,
      note: failed(call) ? str(call.result) : '',
      at: (order += 1),
    });
  };
  const titles = new Map(); // what searches called the pages they found
  for (const call of calls) {
    const { name, input, result } = call;
    if (name === 'WebFetch' && isWeb(str(input.url))) {
      page(input.url, call, oneLine((/^Title: (.+)$/m.exec(result.slice(0, 2000)) || [])[1]));
    } else if (name === 'Browser') {
      for (const url of browserUrls(input)) page(url, call);
    } else if (name === 'WebSearch' && oneLine(input.query)) {
      const results = [...result.matchAll(/^\d+\. (.+)\n\s+(https?:\/\/\S+)/gm)].map((m) => ({ title: m[1].trim(), url: m[2], host: hostOf(m[2]) }));
      for (const r of results) titles.set(r.url.replace(/#.*$/, '').replace(/\/$/, ''), r.title);
      const query = oneLine(input.query);
      searches.set(query.toLowerCase(), { kind: 'search', id: `search:${query.toLowerCase()}`, query, results, status: call.status, at: (order += 1) });
    }
  }
  for (const [key, p] of pages) if (!p.title && titles.has(key)) p.title = titles.get(key);
  return [...pages.values(), ...searches.values()].sort((a, b) => b.at - a.at);
}

// ── What a live session says of itself ───────────────────────────────────

const USES_COMPUTER = /^(Computer(Use)?|Screen|Desktop)$/i;
/** It hears what the computer plays, and touches no window. */
const onlyListens = ({ input }) => /^(listen|hear)$/i.test((input || {}).action || '') || (/^wait$/i.test((input || {}).action || '') && typeof input.until === 'string');
const lastReply = (chat) => [...((chat && chat.messages) || [])].reverse().find((m) => m.role === 'assistant') || null;
const viewsIn = (msg) => ((msg && msg.blocks) || []).flatMap((b) => (b.type === 'tool' && Array.isArray(b.views) ? b.views.map((view) => ({ view, block: b })) : []));

/** What Meccha saw last of the computer or a page: { view, live } or null. */
export function screenOf(chat) {
  const messages = (chat && chat.messages) || [];
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const views = viewsIn(messages[i]);
    if (views.length) return { view: views[views.length - 1].view, live: !messages[i].done && i === messages.length - 1 };
  }
  return null;
}

/**
 * What waits for the person, in all chats. Each session counts what waits
 * anywhere (`live.needs`), its own questions too, so the counts are not added.
 */
export const needsCount = (chats) => Math.max(chats.reduce((n, c) => n + (c.asks || []).length, 0), ...chats.map((c) => Number((c.live || {}).needs) || 0));

/** Meccha asks for the one mouse there is: an ask that the line above the message box holds. */
export const isMouseAsk = (ask) => !!ask && ask.about === 'mouse';

const WAITS = { pause: 'Waiting until you pause', window: 'Waiting: you are in this window', stop: 'Stopping' };

/** What the line above the message box says of Meccha's work beside the person. */
export function controlWords({ app = '', wait = '', ask = null } = {}) {
  if (ask) return 'May Meccha use your mouse for a moment?';
  return WAITS[wait] || `Working in ${app || 'another window'}`;
}

/** While the running reply works in a window of this computer: { app, what, wait, window }, else null. */
export function controlOf(chat) {
  const msg = lastReply(chat);
  if (!msg || msg.done) return null;
  const at = msg.blocks.findLastIndex((b) => b.type === 'tool' && ((USES_COMPUTER.test(b.name) && !onlyListens(b)) || (b.views || []).some((v) => v.source === 'computer')));
  if (at < 0) return null;
  // Three steps of something else, and the computer is the person's again.
  if (msg.blocks[at].status !== 'running' && msg.blocks.slice(at + 1).filter((b) => b.type === 'tool').length > 2) return null;
  const views = (msg.blocks[at].views || []).filter((v) => v.source === 'computer');
  const last = views[views.length - 1];
  const { app, what, wait, window } = last || {};
  return { app: oneLine(app), what: oneLine(what), wait: msg.status === 'Stopping' ? 'stop' : WAITS[wait] ? wait : '', window: window || null };
}

/**
 * What Meccha hears of this computer's sound just now: { names, what }, else
 * null. The session names it; a step that listens says how far it is, in the
 * words "Listening to Firefox · 0:12 · the last words".
 */
export function listeningOf(chat) {
  const names = ((chat && chat.live && chat.live.listening) || []).map(oneLine).filter(Boolean);
  const msg = lastReply(chat);
  const step = msg && !msg.done && msg.blocks.findLast((b) => b.type === 'tool' && b.status === 'running' && (b.tail || []).some((line) => /^Listening to /.test(line)));
  const [, said, what] = (step && /^Listening to (.+?) · (.*)$/.exec(oneLine(step.tail.findLast((line) => /^Listening to /.test(line))))) || [];
  if (said && !names.includes(said)) names.push(said);
  return names.length ? { names, what: what || '' } : null;
}

/**
 * What Meccha watches along just now: { names, what }, else null. The camera
 * has a sign of its own (camera.js), so it is asked for by itself.
 */
export function watchingOf(chat, camera = false) {
  const all = ((chat && chat.live && chat.live.watching) || []).filter((w) => !!w.camera === camera);
  if (!all.length) return null;
  const once = (list) => [...new Set(list.map(oneLine).filter(Boolean))];
  const cost = all.reduce((sum, w) => sum + (Number(w.tokens_a_minute) || 0), 0);
  const to = once(all.map((w) => w.to));
  const unseen = all.filter((w) => w.unseen).map((w) => (all.length > 1 ? `${w.name}: ${w.unseen}` : w.unseen));
  return {
    names: once(all.map((w) => w.name)),
    what: [...once(unseen), to.length && `Small pictures go to ${to.join(', ')}`, cost && `about ${cost.toLocaleString('en-US')} tokens a minute`].filter(Boolean).join(' · ').replace(/^./, (c) => c.toUpperCase()),
  };
}

/**
 * Those that can be ended one by one: [{ id, name }], when more than one thing
 * is watched. The camera has a button of its own; an older program names no ids.
 */
export function watchedApart(chat) {
  const all = (chat && chat.live && chat.live.watching) || [];
  return all.length > 1 ? all.filter((w) => !w.camera && Number.isSafeInteger(w.id)).map((w) => ({ id: w.id, name: oneLine(w.name) })) : [];
}

/** What Meccha films just now: { names, what: the files }, else null. */
export function recordingOf(chat) {
  const all = (chat && chat.live && chat.live.recording) || [];
  if (!all.length) return null;
  const once = (list) => [...new Set(list.map(oneLine).filter(Boolean))];
  return { names: once(all.map((r) => r.name)), what: once(all.map((r) => String(r.to || '').split(/[\\/]/).pop())).join(' · ') };
}

/** Meccha hears, sees or films something along: this goes on between replies too. */
export const isAlong = (chat) => !!(listeningOf(chat) || watchingOf(chat) || watchingOf(chat, true) || recordingOf(chat));

/** { share: 0..1, used, window } or null. */
export function contextOf(live) {
  const c = live && live.context;
  if (!c || !(c.window > 0) || !(c.used >= 0)) return null;
  return { used: c.used, window: c.window, share: Math.min(1, c.used / c.window) };
}

// What fills the window, in the order of the bar.
const PARTS = [
  ['messages', 'Messages'],
  ['tool_results', 'What its steps found', 'result', 'results'],
  ['pictures', 'Pictures', 'picture', 'pictures'],
  ['memory', 'Memory', 'note', 'notes'],
  ['tools', 'Tools', 'tool', 'tools'],
  ['servers', 'Tools of connected servers', 'tool', 'tools'],
  ['skills', 'Skills and plugins', 'skill', 'skills'],
  ['own', 'Meccha’s own instructions'],
];
const size = (v) => (Number.isFinite(v) && v > 0 ? v : 0);

/**
 * All that is known of the window of a chat: { used, window, share, level,
 * parts, rows: [{ name, label, tokens, count }], at (where the older part is
 * summed up), left, times, last, old }, or null. `old`: no session runs that
 * would say it is so now.
 */
export function contextFacts(chat) {
  const now = chat && contextOf(chat.live);
  const all = now || contextOf({ context: chat && chat.context });
  if (!all) return null;
  const c = now ? chat.live.context : chat.context;
  const told = (Array.isArray(c.parts) ? c.parts : []).filter((p) => p && size(p.tokens));
  const named = [...PARTS.map(([name]) => told.find((p) => p.name === name)).filter(Boolean), ...told.filter((p) => !PARTS.some(([name]) => name === p.name))];
  const rows = named.map((p) => {
    const [, label, one, many] = PARTS.find(([name]) => name === p.name) || ['', oneLine(p.name).replace(/_/g, ' ') || 'Something else'];
    return { name: PARTS.some(([name]) => name === p.name) ? p.name : 'other', label, tokens: p.tokens, count: one && size(p.count) ? `${p.count.toLocaleString('en')} ${p.count === 1 ? one : many}` : '' };
  });
  const answer = size(c.answer);
  const rest = all.used - rows.reduce((sum, r) => sum + r.tokens, 0);
  // What the parts leave open is said, not spread over them.
  if (rows.length && rest > all.window * 0.005) rows.push({ name: 'other', label: 'Not told apart', tokens: rest, count: '' });
  if (!rows.length && all.used) rows.push({ name: 'messages', label: 'In use', tokens: all.used, count: '' });
  const free = all.window - Math.max(all.used, rows.reduce((sum, r) => sum + r.tokens, 0)) - answer;
  if (free > 0) rows.push({ name: 'free', label: 'Free', tokens: free, count: '' });
  if (answer) rows.push({ name: 'answer', label: 'Kept free for the answer', tokens: answer, count: '' });
  const at = size(c.compacts_at) <= all.window ? size(c.compacts_at) : 0;
  const { times = 0, last = null } = c.compacted || {};
  const full = all.used / (at || all.window);
  return { ...all, level: all.share >= 0.95 || full >= 1 ? 'full' : full >= 0.85 ? 'near' : 'calm', parts: named.length > 0, rows, at, left: at ? at - all.used : 0, times: size(times), last: (typeof last === 'number' ? (last < 1e12 ? last * 1000 : last) : Date.parse(last)) || null, old: !now };
}

/** 950 → '950', 12400 → '12k', 1250000 → '1.3M' */
export function tokens(n) {
  if (!(n >= 1000)) return String(Math.round(n || 0));
  if (n < 999500) return `${n < 9950 ? (n / 1000).toFixed(1).replace(/\.0$/, '') : Math.round(n / 1000)}k`;
  return `${(n / 1e6).toFixed(1).replace(/\.0$/, '')}M`;
}

const GOING = /^(running|started|starting|active)$/i;

/** Commands that go on in the background: running ones first, then the last to end. */
export function tasksOf(live) {
  const tasks = ((live && live.tasks) || []).map((t) => {
    const state = str(t.status) || 'running';
    const code = +(/-?\d+/.exec(state) || [0])[0];
    const from = Date.parse(t.started_at) || 0;
    const to = Date.parse(t.ended_at) || 0;
    return {
      id: str(t.id),
      code: str(t.command),
      title: oneLine(t.command) || 'Command',
      about: oneLine(t.description),
      status: GOING.test(state) ? 'running' : /stop|kill/i.test(state) ? 'stopped' : /fail|error/i.test(state) || code ? 'error' : 'ok',
      exit: code || null,
      tail: (Array.isArray(t.tail) ? t.tail : str(t.tail).split('\n')).filter((l) => typeof l === 'string'),
      startedAt: from,
      ms: from && to ? to - from : null,
      at: to,
    };
  });
  return tasks.sort((a, b) => (b.status === 'running') - (a.status === 'running') || b.at - a.at);
}

/** Whether a background command is the one a step started. A later program gives the same ids anew, so the command counts too. */
const sameJob = (task, id, code) => task.id === id && task.code.trim() === code;

/**
 * The commands that do not stand among the background ones already. One that
 * was started in a reply that is over, and that the program does not know any
 * more, goes on no longer; unless the chat is at work `elsewhere`.
 */
export const notInBackground = (commands, tasks, elsewhere = false) =>
  commands.filter((c) => !tasks.some((t) => sameJob(t, c.job, c.code))).map((c) => (c.status === 'background' && c.over && !elsewhere ? { ...c, status: 'ended' } : c));

/** The step that started a background command, the latest that fits, or null. */
export function jobStep(messages, task) {
  for (const msg of [...(messages || [])].reverse()) {
    for (const block of msg.role === 'assistant' ? msg.blocks || [] : []) {
      if (block.type !== 'tool' || (/\bbg_\d+\b/.exec(str(block.result)) || [])[0] !== task.id) continue;
      if (sameJob(task, task.id, str((block.input || {}).command || (block.input || {}).code).trim())) return block;
    }
  }
  return null;
}

/** The sources that do not stand under "On the web" already, where more is said of them. `web` is what webOf gives. */
export function notOnTheWeb(sources, web) {
  const bare = (url) => str(url).replace(/#.*$/, '').replace(/\/$/, '');
  const there = new Set(((web && web.items) || []).flatMap((it) => (it.kind === 'page' ? [`page:${bare(it.url)}`] : [`search:${oneLine(it.query)}`])));
  return sources.filter((s) => !there.has(s.kind === 'page' ? `page:${bare(s.url)}` : `search:${oneLine(s.query)}`));
}

/** How many helpers and background commands are at work. */
export const atWork = (live) => ({
  helpers: ((live && live.agents) || []).filter((a) => a.running).length,
  jobs: ((live && live.tasks) || []).filter((t) => GOING.test(str(t.status) || 'running')).length,
});

/** "3 helpers, 1 job"; '' when nobody is at work. */
export const crewWords = ({ helpers, jobs }) => [helpers && count(helpers, 'helper'), jobs && count(jobs, 'job')].filter(Boolean).join(', ');

/**
 * Helpers as the session knows them, with what the messages tell of those it
 * no longer lists. Each stands under the one that started it (`depth`, `by`),
 * what failed comes first, and then what still works. `asks`: what waits for
 * the person.
 */
export function helpersOf(live, fromMessages, asks = []) {
  const waits = new Set(asks.map((a) => a.agent_id));
  const now = ((live && live.agents) || []).map((a) => ({
    id: str(a.id),
    session: str(a.id),
    parent: str(a.parentId),
    title: oneLine(a.description) || oneLine(a.type) || 'Helper',
    type: str(a.type),
    model: str(a.model),
    depth: 0,
    by: '',
    doing: oneLine(a.doing),
    step: a.step || null,
    asks: waits.has(a.id),
    waits: str(a.waits),
    tokens: a.tokens || 0,
    steps: a.steps || 0,
    task: '',
    report: str(a.summary),
    status: a.running ? (a.waits === 'queued' ? 'queued' : 'running') : a.ended || (a.ok === false ? 'error' : 'ok'),
    startedAt: a.startedAt || 0,
    ms: a.durationMs || null,
    old: !!a.old,
  }));
  if (!now.length) return fromMessages;
  const byId = new Map(now.map((a) => [a.id, a]));
  const rest = [];
  for (const old of fromMessages) {
    const same = (old.session && byId.get(old.session)) || (!old.session && now.find((a) => !a.task && a.title === old.title));
    if (!same) rest.push(old);
    else {
      same.task = old.task || ' ';
      same.report = old.report || same.report;
      if (['running', 'queued'].includes(same.status)) continue;
      // One that was stopped comes back to the reply as an error; it did not fail.
      if (same.status === 'ok' && (old.status === 'error' || old.status === 'stopped')) same.status = old.status;
    }
  }
  const going = (a) => a.status === 'running' || a.status === 'queued';
  const under = new Map();
  for (const a of now) {
    a.task = a.task.trim();
    const parent = a.parent !== a.id && byId.get(a.parent);
    if (parent) a.by = parent.title;
    const key = parent ? parent.id : '';
    under.set(key, [...(under.get(key) || []), a]);
  }
  const busy = new Map();
  const isBusy = (a) => {
    if (!busy.has(a)) {
      busy.set(a, going(a)); // before its own helpers: lines that name each other must not go round
      if ((under.get(a.id) || []).filter(isBusy).length) busy.set(a, true);
    }
    return busy.get(a);
  };
  // One that failed is not lost among many: it comes first, unless that was long ago.
  const ranks = new Map();
  const rank = (a) => {
    if (!ranks.has(a)) {
      ranks.set(a, 0); // for two that name each other
      const own = under.get(a.id) || [];
      ranks.set(a, a.status === 'error' && !a.old ? 3 : own.some((b) => rank(b) > 1) ? 2 : isBusy(a) ? 1 : 0);
    }
    return ranks.get(a);
  };
  const out = [];
  const put = (list, depth) => {
    for (const a of [...list].sort((x, y) => rank(y) - rank(x) || (rank(x) === 1 ? x.startedAt - y.startedAt : y.startedAt - x.startedAt))) {
      if (out.includes(a)) continue;
      out.push(Object.assign(a, { depth, busy: isBusy(a) }));
      put(under.get(a.id) || [], depth + 1);
    }
  };
  put(under.get('') || [], 0);
  put(now.filter((a) => !out.includes(a)), 0);
  return [...out, ...rest];
}

const DONE = /^(met|done|passed|pass|complete|completed|verified|ok|true)$/i;
const FAILED = /^(failed|fail|unmet|broken)$/i;

/** Where a mission stands, for people: the machine has a word for each step. */
export function phaseWords(phase, { blocked = false } = {}) {
  const word = oneLine(phase).toLowerCase();
  if (blocked || /wait|block|held|question/.test(word)) return 'Waiting for you';
  if (/pause/.test(word)) return 'Paused';
  if (/stop|cancel/.test(word)) return 'Stopped';
  if (/^(done|complete|completed|finished|met)$/.test(word)) return 'Done';
  if (/fail/.test(word)) return 'Not reached';
  if (/verif|audit|check|review|test/.test(word)) return 'Checking';
  if (/plan|understand|chart|spec|research|explore/.test(word)) return 'Planning';
  return 'Working';
}

/** Where a mission may send without asking, and to whom: "To Anna in Mail". */
export function sendWords({ place, recipient }) {
  const where = oneLine(place);
  const at = `${/[.:]/.test(where) ? 'on' : 'in'} ${where}`;
  return oneLine(recipient) ? `To ${oneLine(recipient)} ${at}` : `Whatever it publishes ${at}`;
}

/** The mission in the panel's words, or null. */
export function missionOf(live) {
  const m = live && live.mission;
  if (!m || !oneLine(m.goal)) return null;
  const line = (v) => oneLine(typeof v === 'string' ? v : v && (v.text || v.description || v.title || v.criterion || v.question));
  const criteria = (m.criteria || []).map((c) => {
    const state = String((c && (c.state ?? c.status ?? c.met)) ?? '');
    return { text: line(c), status: DONE.test(state) ? 'completed' : FAILED.test(state) ? 'stopped' : /progress|active|working|checking/i.test(state) ? 'in_progress' : 'pending' };
  }).filter((c) => c.text);
  const list = (v) => (Array.isArray(v) ? v : v ? [v] : []).map(line).filter(Boolean);
  const blockers = list(m.blockers);
  const sends = (Array.isArray(m.sends) ? m.sends : []).filter((s) => s && oneLine(s.place)).map(sendWords);
  return { goal: oneLine(m.goal), phase: phaseWords(m.phase || m.status), criteria, done: criteria.filter((c) => c.status === 'completed').length, next: list(m.next), blockers, sends };
}

/** The plan the session keeps itself, in the same shape as planOf. */
export function livePlan(live) {
  const todos = (live && live.todos) || [];
  if (!todos.length) return null;
  const steps = todos.map((t) => ({ text: oneLine(t.content || t.subject || t.text), active: oneLine(t.activeForm || t.active), status: STEP.has(t.status) ? t.status : 'pending' })).filter((t) => t.text);
  return steps.length ? { steps, done: steps.filter((s) => s.status === 'completed').length, total: steps.length } : null;
}
