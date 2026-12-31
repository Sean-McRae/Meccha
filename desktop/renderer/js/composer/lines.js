// What the first sign of a message makes of it, and the list of commands:
// "/name" is a command, "!" runs in the shell, "#" keeps a lesson. No page
// here; scripts/lines.test.js checks it.

const str = (v) => (typeof v === 'string' ? v.trim() : '');

/**
 * One shape for what the session lists: [{ name, args, what, group, subs:
 * [{ name, what }], quiet, skill }]. `name` without its slash.
 */
export function commandList(data) {
  const raw = Array.isArray(data) ? data : (data && (data.commands || data.items)) || [];
  const out = [];
  for (const item of raw) {
    if (!item) continue;
    const usage = str(item.usage) || str(item.name) || str(item.command) || (typeof item === 'string' ? item : '');
    const [, name, rest] = /^\/?(\S+)\s*(.*)$/.exec(usage) || [];
    if (!name) continue;
    const skill = item.kind === 'skill' || /^skills$/i.test(str(item.group));
    const group = str(item.group) || (skill ? 'Skills' : 'Commands');
    const subs = (item.subcommands || item.subs || []).map((s) => (Array.isArray(s) ? { name: str(s[0]), what: str(s[1]) } : { name: str(s.name) || str(s.usage), what: str(s.description) || str(s.what) })).filter((s) => s.name);
    out.push({ name, args: str(item.args) || str(item.argument_hint) || rest, what: (str(item.description) || str(item.what)).replace(/\s+/g, ' '), group, subs, quiet: !!item.quiet, aliases: (item.aliases || []).map((a) => str(a).replace(/^\//, '')), skill });
  }
  return out;
}

const TITLES = { rewind: 'Go back', undo: 'Undo', compact: 'Sum up the chat', cost: 'Tokens used', diff: 'Changes', inbox: 'Needs you', catchup: 'While you were away', digest: 'What missions did', org: 'The team', subagents: 'Helpers', agents: 'Kinds of helpers', todos: 'Plan', tasks: 'In the background', mcp: 'Connectors', swarm: 'Helpers at once', doctor: 'Is everything working', quick: 'A side question', ship: 'Review and commit', init: 'Learn this project', evolve: 'Turn into a skill', checkpoints: 'Files changed' };

/** "/memory search dates" → "Memory": what a line is called when it stands in the conversation. */
export function titleOfLine(line) {
  const name = ((/^\/(\S+)/.exec(line) || [])[1] || '').toLowerCase();
  const words = (Object.hasOwn(TITLES, name) && TITLES[name]) || name.replace(/[-_:]+/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

// What people ask for most, until this person's own use says otherwise.
const OFTEN = ['mission', 'plan', 'review', 'diff', 'rewind', 'inbox', 'memory', 'model', 'resume', 'help'];

/** What a bare "/" offers: this person's commands of late, then the common ones. */
export function oftenUsed(list, used = [], most = 9) {
  const names = [...new Set([...used, ...OFTEN])];
  const found = names.map((name) => list.find((c) => c.name === name)).filter((c) => c && !NOT_HERE.has(c.name)).slice(0, most);
  return found.length > 3 ? found.map((command) => ({ command })) : findCommands(list, '').slice(0, most);
}

// What the window does itself in another way, or does not need.
const NOT_HERE = new Set(['exit', 'transcript']);

/** The rows for "/que": [{ command }] or [{ command, sub }]; with no words all of them, group by group. */
export function findCommands(list, query) {
  const all = list.filter((c) => !NOT_HERE.has(c.name));
  const [word, ...more] = query.toLowerCase().split(/\s+/);
  if (more.length) {
    const command = all.find((c) => c.name.toLowerCase() === word || c.aliases.includes(word));
    if (!command) return [];
    const rest = more.join(' ');
    return command.subs.filter((s) => s.name.toLowerCase().startsWith(rest)).map((sub) => ({ command, sub }));
  }
  if (!word) {
    const groups = [...new Set(all.map((c) => c.group))];
    return groups.flatMap((g) => all.filter((c) => c.group === g)).map((command) => ({ command }));
  }
  const rank = (c) => {
    const name = c.name.toLowerCase();
    if (name === word) return 0;
    if (name.startsWith(word)) return 1;
    if (c.aliases.some((a) => a.startsWith(word))) return 2;
    if (name.split(/[-_:.]/).some((part) => part.startsWith(word))) return 3;
    if (name.includes(word)) return 4;
    return word.length > 2 && `${c.what} ${c.group}`.toLowerCase().includes(word) ? 5 : -1;
  };
  return all
    .map((command, i) => ({ command, i, rank: rank(command) }))
    .filter((r) => r.rank >= 0)
    .sort((a, b) => a.rank - b.rank || (a.command.skill ? 1 : 0) - (b.command.skill ? 1 : 0) || a.i - b.i)
    .map(({ command }) => ({ command }));
}

/** The "/word" or "/word sub" being typed at the start, or null: { start, end, query }. */
export function commandAt(value, caret) {
  const hit = /^\/([^\s/]*(?: [^\s]*)?)$/.exec(value.slice(0, caret));
  if (!hit) return null;
  const rest = /^[^\s/]*/.exec(value.slice(caret))[0];
  if (value[caret + rest.length] === '/') return null;
  return { start: 0, end: caret + rest.length, query: hit[1] };
}

/**
 * What a message is: { kind: 'message' | 'command' | 'shell' | 'lesson', name?, args?, known? }.
 * `known`: false when the session lists no command of that name; null when the
 * list is not there yet.
 */
export function lineKind(text, list = null) {
  const line = String(text || '').trim();
  if (/^![^!\s=]/.test(line) || /^! \S/.test(line)) return { kind: 'shell', args: line.slice(1).trim() };
  // "# Title" with a text under it is a heading.
  if (/^#[^#\s!]/.test(line) || /^# \S/.test(line)) return line.includes('\n') ? { kind: 'message' } : { kind: 'lesson', args: line.slice(1).trim() };
  const call = /^\/([\p{L}\p{N}][^\s/]*)(?:\s+([\s\S]*))?$/u.exec(line);
  if (!call) return { kind: 'message' };
  const name = call[1].toLowerCase();
  const command = list && list.find((c) => c.name.toLowerCase() === name || c.aliases.includes(name));
  return { kind: 'command', name: command ? command.name : name, args: (call[2] || '').trim(), known: list ? !!command : null, command: command || null };
}

/**
 * Commands that have a place of their own in this window: { action, arg }. Only without words after them:
 * "/model x" says all there is to say. The rest answers in the conversation.
 */
const PLACES = {
  model: ['model.pick'],
  provider: ['settings.open', 'model'],
  login: ['settings.open', 'model'],
  permissions: ['mode.pick'],
  permission: ['mode.pick'],
  perms: ['mode.pick'],
  config: ['settings.open', 'general'],
  settings: ['settings.open', 'general'],
  appearance: ['settings.open', 'appearance'],
  theme: ['settings.open', 'appearance'],
  background: ['settings.open', 'appearance'],
  bg: ['settings.open', 'appearance'],
  voice: ['settings.open', 'voice'],
  skills: ['settings.open', 'capabilities'],
  mcp: ['settings.open', 'capabilities'],
  resume: ['chat.search'],
  sessions: ['chat.search'],
  clear: ['chat.new'],
  new: ['chat.new'],
  reset: ['chat.new'],
  rename: ['chat.rename'],
  export: ['chat.export'],
  copy: ['reply.copy'],
  shortcuts: ['shortcuts.show'],
  help: ['help.show'],
  notify: ['settings.open', 'general'],
  mission: ['mission.show'],
  goal: ['mission.show'],
  inbox: ['needs.show'],
  talk: ['needs.show'],
  catchup: ['needs.show', 'away'],
  digest: ['needs.show', 'others'],
  org: ['team.show', 'board'],
  subagents: ['team.show'],
  subagent: ['team.show'],
  diff: ['changes.show'],
  checkpoints: ['changes.show', 'prompts'],
  rewind: ['rewind.show'],
  context: ['context.show'],
  cost: ['context.show', 'cost'],
  usage: ['context.show', 'cost'],
  status: ['context.show', 'status'],
  tasks: ['panel.show', 'tasks'],
  bashes: ['panel.show', 'tasks'],
  agents: ['panel.show', 'agents'],
  todos: ['panel.show', 'plan'],
  todo: ['panel.show', 'plan'],
};

export function placeOf({ kind, name, args, command }) {
  if (kind !== 'command' || args) return null;
  // A command or skill of the person's own keeps its name.
  if (command && (command.skill || /^yours$/i.test(command.group))) return null;
  const place = Object.hasOwn(PLACES, name) ? PLACES[name] : null;
  return place && { action: place[0], arg: place[1] };
}

/** What the box says it will do with the line: { icon, text }, or null for a message. */
export function lineWords({ kind, args, command, known }, folder) {
  if (kind === 'shell') return { icon: 'terminal', text: `Runs in ${folder}, not sent to Meccha as a message` };
  if (kind === 'lesson') return { icon: 'notebook-pen', text: 'Kept as a lesson Meccha follows from now on' };
  if (kind !== 'command' || known === false) return null;
  if (!command) return { icon: 'command', text: 'A command' };
  return { icon: command.skill ? 'blocks' : 'command', text: command.what || 'A command', usage: args ? '' : command.args };
}
