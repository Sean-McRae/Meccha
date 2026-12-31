// What a yes would let through, uncut: the command, the change, the page, or
// every value a tool is given.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { renderMarkdown } from '../chat/markdown.js';
import { highlightLines, tokenNodes } from '../chat/highlight.js';
import { diffView } from '../chat/diff.js';
import { changesOf, fields, listing, relPath } from '../chat/tools.js';
import { cuttable } from './ask-cut.js';
import { actOf, isBeforehand, isCommand, isMessage, plainAndTechnical, revealHidden, revealIn } from './ask-rules.js';

const place = (path, root, ask) => {
  const shown = relPath(path, root);
  // Said once: the title or the warning often has it whole.
  const title = [ask.title, ...(ask.warnings || [])].join('\n');
  return /[\\/]/.test(shown) && !title.includes(shown) ? h('p.ask-place', { dir: 'ltr' }, shown) : null;
};
const linesOf = (text) => String(text).replace(/\r\n/g, '\n').replace(/^\n+|\s+$/g, '').split('\n');
/** Code of any length, by its lines. */
const block = (code, lang, cut) => {
  const lines = linesOf(code);
  const tokens = highlightLines(lines.join('\n'), lang);
  return cuttable({ ...cut, count: lines.length, draw: (from, to) => h('pre.ask-code.selectable', { dir: 'ltr' }, tokens.slice(from, to).flatMap((line, i) => [i ? '\n' : '', ...tokenNodes(line)])) });
};
/** Words a person wrote or will read, by their lines. */
const words = (text, cut) => {
  const lines = linesOf(text);
  return cuttable({ ...cut, note: '', count: lines.length, draw: (from, to) => h('p.ask-text.selectable', { dir: 'auto' }, lines.slice(from, to).join('\n')) });
};

const written = (text, path, cut) => {
  const lines = String(text).replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n');
  return cuttable({ ...cut, count: lines.length, draw: (from, to) => listing(lines.slice(from, to).join('\n'), path, from + 1, Infinity) });
};

const LONG = 200;
/** What a tool is given, by name; a long text has its beginning and its end. */
const values = (input, cut) => {
  const el = fields(input);
  if (!el) return null;
  const entries = Object.entries(input).filter(([, v]) => v != null && v !== '');
  entries.forEach(([, v], i) => typeof v === 'string' && v.length > LONG && el.children[2 * i + 1].replaceChildren(words(v, cut)));
  return el;
};

/** What says nothing to most people and all to some, closed. */
const technically = (input) => {
  const list = fields(input);
  return list && h('details.ask-details', h('summary', icon('chevron-right', 12), 'Details'), list);
};
/** What a tool is given beside what stands above it. */
const beside = (input, skip) => {
  const { plain, technical } = plainAndTechnical(Object.fromEntries(Object.entries(input).filter(([k]) => !skip.includes(k))));
  return [fields(plain), technically(technical)];
};

/** The nodes for one ask, in the order they are read. `cut`: what cuttable() is told of it. */
export function askBody(ask, root, cut = {}) {
  if (ask.kind === 'plan') return [h('div.ask-plan.selectable', renderMarkdown(String(ask.text || (ask.input && ask.input.plan) || '')))];
  if (isBeforehand(ask)) return []; // its warnings name every place and who gets it there
  const tool = ask.tool || '';
  const input = revealIn(ask.input && typeof ask.input === 'object' ? ask.input : {});
  const path = input.file_path || input.notebook_path || '';
  const act = actOf({ ...ask, input });
  if (act) {
    // The title has said what it says; the program's own is the act itself where there is no other.
    const plain = (line) => line.replace(/["“”]/g, '').replace(/ \[\d+\]/g, '');
    const steps = act.title ? act.steps : act.steps.map((s) => (plain(ask.title || '').includes(plain(s.line)) ? { ...s, line: '' } : s)).filter((s) => s.line || Object.keys(s.rest).length);
    const { '@page': page, '@desk': desk, ...given } = input;
    return [
      ...act.messages.flatMap(({ to, text, short }) => [to ? h('p.ask-to.selectable', { dir: 'auto' }, h('span', 'To '), to) : null, text ? words(text, cut) : null, short ? h('p.ask-by', 'This is only its beginning. The Meccha program does not give the rest here.') : null]),
      act.text ? words(act.text, cut) : null,
      act.code ? block(act.code, 'javascript', cut) : null,
      steps.length ? h('ol.ask-steps.selectable', { class: steps.length > 1 ? 'many' : '' }, steps.map(({ line, rest }) => h('li', { dir: 'auto' }, line || null, values(rest, cut)))) : null,
      technically(given),
    ];
  }
  if (typeof input.command === 'string' && !/^mcp__/.test(tool)) return [block(input.command, 'bash', cut), ...beside(input, isCommand(tool) ? ['command', 'description'] : ['command'])];
  if (/^(Script|Repl)$/.test(tool) && input.code) return [block(input.code, input.language || '', cut), ...beside(input, ['code', 'description'])];
  if (tool === 'Write' && typeof input.content === 'string') return [place(path, root, ask), written(input.content, path, cut)];
  const rows = changesOf({ type: 'tool', name: tool, input, status: 'running', result: '' });
  if (rows && rows.length) return [place(path, root, ask), cuttable({ ...cut, count: rows.length, draw: (from, to) => diffView(null, null, { path, rows: rows.slice(from, to), max: Infinity, line: 0 }) }), input.replace_all ? h('p.ask-place', 'Everywhere in the file') : null];
  if (tool === 'WebFetch' && input.url) return [block(input.url, '', cut), fields(input, ['url'])];
  if (/^(Agent|Task)$/.test(tool) && input.prompt) return [input.description ? h('p.selectable', input.description) : null, words(input.prompt, cut), technically(Object.fromEntries(Object.entries(input).filter(([k]) => !['prompt', 'description'].includes(k))))];
  if (tool === 'Read' && path) return [block(relPath(path, root), '', cut)];
  return [values(input, cut) || h('p.ask-place', 'Nothing more is given to it.')];
}

/** Words of the program with its `code` as code. */
export const withCode = (text) => String(text).split(/`([^`]+)`/).map((part, i) => (i % 2 ? h('code', part) : part));

const danger = (line) => h('li', icon('triangle-alert', 14, 2), h('span', revealHidden(line)));
export const warningsEl = (warnings) => (warnings.length ? h('ul.ask-warnings.selectable', warnings.map(danger)) : null);

/** The first in full, and how many more there are; onopen() when they are wanted. */
export function foldedEl(warnings, onopen) {
  const el = warningsEl(warnings);
  if (!el || warnings.length < 2) return el;
  [...el.children].slice(1).forEach((li) => li.classList.add('hidden'));
  el.children[0].append(h('button.ask-fold', { type: 'button', 'aria-expanded': 'false', onclick: onopen }, `${warnings.length - 1} more ${warnings.length === 2 ? 'warning' : 'warnings'}`));
  return el;
}

/**
 * layer({ ask, words, root, what?, text?, onfold, onopen })
 *   → { lay(shape, folded), trim(size, open), first(), whole(), cuts }
 * lay gives { body, dangers }: the nodes to scroll, in the order that shape
 * reads them, and the dangers that stand below them. trim cuts what is long,
 * once it is on the page. first(): what must have begun before one can answer;
 * whole(): what must be seen to its end.
 * `what` is the question itself where one is asked.
 */
export function layer({ ask, words, root, what = null, text = null, onfold = () => {}, onopen = () => {} }) {
  // What a mission may send is what happens; every other warning is a danger of it.
  const messages = words.warnings.filter((w) => isBeforehand(ask) || isMessage(w));
  const dangers = words.warnings.filter((w) => !messages.includes(w));
  // Where a danger stands in it, as the program says it: [{ warning, text }]. Without that, nobody can tell.
  const named = (Array.isArray(ask.parts) ? ask.parts : []).filter((p) => p && p.text);
  const told = new Set(named.map((p) => (ask.warnings || [])[p.warning]));
  const all = (what || askBody(ask, root, { parts: named.map((p) => revealHidden(p.text)), note: dangers.length ? 'A warning may be about them' : '', placed: !!told.size && told.size >= dangers.length && !told.has(undefined), onopen })).filter(Boolean);
  const does = all.filter((el) => !el.matches('details'));
  const act = does.length ? h('div.ask-what', does) : null;
  const sent = warningsEl(messages);
  const above = text && h('div.ask-plan.selectable', renderMarkdown(String(text)));
  const by = words.by ? h('p.ask-by', words.by) : null;
  const about = [words.said ? h('p.ask-said.selectable', h('span', 'Meccha says: '), revealHidden(words.said)) : null, words.why ? h('p.ask-by', withCode(revealHidden(words.why))) : null, ...all.filter((el) => !does.includes(el))];
  const cuts = act ? [...act.querySelectorAll('.ask-cut')] : [];
  return {
    cuts,
    lay(shape, folded = true) {
      if (!shape) return { body: [by, warningsEl(dangers), sent, above, act, ...about].filter(Boolean), dangers: null };
      return { body: [sent, act, above, by, ...about].filter(Boolean), dangers: folded ? foldedEl(dangers, onfold) : warningsEl(dangers) };
    },
    trim: (size, open) => cuts.forEach((el) => el.trim(size, open)),
    first: () => [sent, act, above].filter(Boolean),
    whole: () => (what ? [] : [sent, act]).filter(Boolean),
  };
}
