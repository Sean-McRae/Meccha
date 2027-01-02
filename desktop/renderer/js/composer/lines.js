// What the first sign of a message makes of it, and the list of commands:
// "/name" is a command, "!" runs in the shell, "#" keeps a lesson. No page
// here; scripts/lines.test.js checks it.

import { FORMS, TAKES, formOf, inWords } from '../command-forms.js';

const str = (v) => (typeof v === 'string' ? v.trim() : '');

/** What comes after a command, in words, and an example: the window's own words where it knows the command. */
function takesOf(name, args, known) {
  const own = known && /[[<]/.test(args) && Object.hasOwn(TAKES, name) && TAKES[name];
  return own ? { takes: own[0], example: own[1] } : { takes: inWords(args), example: '' };
}

/**
 * One shape for what the session lists: [{ name, args, takes, example, what,
 * group, subs: [{ name, what, word, takes, example }], quiet, skill, plugin,
 * changed }]. `plugin` is the one that brought a skill, or ''. `name`
 * without its slash; `args` as the program writes them, `takes` for people.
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
    const subs = (item.subcommands || item.subs || []).map((s) => (Array.isArray(s) ? { name: str(s[0]), what: str(s[1]) } : { name: str(s.name) || str(s.usage), what: str(s.description) || str(s.what) })).filter((s) => s.name).map((s) => {
      const [, word, args] = /^(\S+)\s*(.*)$/.exec(s.name);
      return { ...s, word, ...takesOf(`${name} ${word}`, args, !skill) };
    });
    const args = str(item.args) || str(item.argument_hint) || rest;
    out.push({ name, args, ...takesOf(name, args, !skill && !/^yours$/i.test(group)), what: (str(item.description) || str(item.what)).replace(/\s+/g, ' '), group, subs, quiet: !!item.quiet, aliases: (item.aliases || []).map((a) => str(a).replace(/^\//, '')), skill, plugin: str(item.plugin), changed: Number(item.changed) || 0 });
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

/**
 * What a bare "/" offers: this person's commands of late, the skills that are
 * their own, the newest first, then the common ones.
 */
export function oftenUsed(list, used = [], most = 9) {
  const own = list.filter((c) => c.skill && !c.plugin && !used.includes(c.name)).sort((a, b) => b.changed - a.changed).slice(0, 5).map((c) => c.name);
  const names = [...new Set([...used, ...own, ...OFTEN])];
  const found = names.map((name) => list.find((c) => c.name === name)).filter((c) => c && !NOT_HERE.has(c.name)).slice(0, most + own.length);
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
    return word.length > 2 && `${c.what} ${c.group} ${(!c.skill && (formOf(`/${c.name}`) || {}).words) || ''}`.toLowerCase().includes(word) ? 5 : -1;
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

// They draw over the whole terminal, or wait for whoever sits at it.
const FILLS = new Set('vi vim nvim nano pico emacs micro hx helix kak joe top htop btop atop nmon mc ranger nnn lf vifm tmux screen lazygit lazydocker tig gitui k9s fzf watch dialog whiptail alsamixer cfdisk ncdu telnet ftp sftp mutt neomutt irssi weechat lynx w3m visidata'.split(' '));
// Without anything behind them they wait for lines of the person.
const TALKS = new Set('python python3 node irb ghci lua julia sqlite3 psql mysql redis-cli mongosh bash sh zsh fish pwsh powershell cmd'.split(' '));

/** Whether a command line starts a program that needs a terminal of its own. */
export function needsTerminal(line) {
  return String(line || '').split(/&&|\|\|?|;|\n/).some((part) => {
    const words = part.trim().split(/\s+/).filter((w, i, all) => !(/^\w+=/.test(w) && all.slice(0, i).every((b) => /^\w+=/.test(b))));
    if (words[0] === 'sudo') words.shift();
    const name = (words[0] || '').replace(/^.*[\\/]/, '').replace(/\.exe$/i, '').toLowerCase();
    const rest = words.slice(1);
    if (FILLS.has(name)) return !rest.some((w) => /^(-b|--?(batch|version|help))$/.test(w));
    if (name === 'ssh') return rest.length > 0 && rest.every((w, i) => /^-/.test(w) || i === rest.length - 1 || /^-[bcDEeFIiJLlmOopQRSWw]$/.test(rest[i - 1] || ''));
    return TALKS.has(name) && !rest.length && !/[|<]/.test(line);
  });
}

/** What programs say that were started without one. */
export const missedTerminal = (output) => /\b(not a (tty|terminal)|input device is not a tty|not from a terminal|inappropriate ioctl for device|open terminal failed|terminal is dumb|error opening terminal|no tty present|a terminal is required)\b/i.test(String(output || ''));

/**
 * What a message is: { kind: 'message' | 'command' | 'shell' | 'lesson', name?, args?, known? }.
 * `known`: false when the session lists no command of that name; null when the
 * list is not there yet.
 */
export function lineKind(text, list = null) {
  const line = String(text || '').trim();
  if (/^![^!\s=]/.test(line) || /^! \S/.test(line)) {
    const args = line.slice(1).trim();
    return { kind: 'shell', args, terminal: needsTerminal(args) };
  }
  // "# Title" with a text under it is a heading.
  if (/^#[^#\s!]/.test(line) || /^# \S/.test(line)) return line.includes('\n') ? { kind: 'message' } : { kind: 'lesson', args: line.slice(1).trim() };
  const call = /^\/([\p{L}\p{N}][^\s/]*)(?:\s+([\s\S]*))?$/u.exec(line);
  if (!call) return { kind: 'message' };
  const name = call[1].toLowerCase();
  const command = list && list.find((c) => c.name.toLowerCase() === name || c.aliases.includes(name));
  return { kind: 'command', name: command ? command.name : name, args: (call[2] || '').trim(), known: list ? !!command : null, command: command || null };
}

/**
 * Where a command leads in this window: { action, args }, or null when it goes
 * to the session and is answered in the conversation. Only without more words
 * behind it: "/model x" says all there is to say.
 */
export function placeOf({ kind, name, args, command }) {
  if (kind !== 'command') return null;
  // A command or skill of the person's own keeps its name.
  if (command && (command.skill || /^yours$/i.test(command.group))) return null;
  const found = formOf(`/${name} ${args || ''}`);
  if (!found || found.rest) return null;
  const [target, part] = found.target.split('#');
  const more = part ? [part] : [];
  if (found.form === 'screen') return { action: 'settings.open', args: [target, ...more] };
  if (found.form === 'panel') return { action: 'panel.show', args: [target] };
  if (found.form === 'menu') return { action: target, args: more };
  return null;
}

/** What to look for in the palette besides the actions: [{ line, title, words }], with the words of what stands under each. */
export function commandPlaces() {
  const names = Object.keys(FORMS);
  return names.filter((name) => !name.includes(' ') && placeOf({ kind: 'command', name })).map((name) => ({ line: `/${name}`, title: titleOfLine(`/${name}`), words: names.filter((n) => n === name || n.startsWith(`${name} `)).map((n) => `${n} ${FORMS[n].words}`).join(' ') }));
}

/** What the box says it will do with the line: { icon, text }, or null for a message. */
export function lineWords({ kind, args, command, known, terminal }, folder) {
  if (kind === 'shell' && terminal) return { icon: 'square-terminal', text: `Needs a terminal of its own. Enter opens it there, in ${folder}.` };
  if (kind === 'shell') return { icon: 'terminal', text: `Runs in ${folder}, not sent to Meccha as a message` };
  if (kind === 'lesson') return { icon: 'notebook-pen', text: 'Kept as a lesson Meccha follows from now on' };
  if (kind !== 'command' || known === false) return null;
  if (!command) return { icon: 'command', text: 'A command' };
  return { icon: command.skill ? 'blocks' : 'command', text: command.what || 'A command', usage: args || !command.takes ? '' : command.example ? `Add ${command.takes}. Example: ${command.example}` : `Add ${command.takes}` };
}
