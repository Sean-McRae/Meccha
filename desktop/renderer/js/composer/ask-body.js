// What a yes would let through, uncut: the command, the change, the page, or
// every value a tool is given.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { renderMarkdown } from '../chat/markdown.js';
import { highlightLines, tokenNodes } from '../chat/highlight.js';
import { diffView } from '../chat/diff.js';
import { changesOf, fields, listing, relPath, textBox } from '../chat/tools.js';
import { isBeforehand, isCommand, isMessage, plainAndTechnical, revealHidden, revealIn, stepsOf } from './ask-rules.js';

const ALL = 400; // lines drawn at once; a button brings the rest

const place = (path, root, ask) => {
  const shown = relPath(path, root);
  // Said once: the title or the warning often has it whole.
  const title = [ask.title, ...(ask.warnings || [])].join('\n');
  return /[\\/]/.test(shown) && !title.includes(shown) ? h('p.ask-place', { dir: 'ltr' }, shown) : null;
};
const block = (code, lang) => h('pre.ask-code.selectable', { dir: 'ltr' }, highlightLines(code, lang).flatMap((line, i) => [i ? '\n' : '', ...tokenNodes(line)]));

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

/** The nodes for one ask, in the order they are read. */
export function askBody(ask, root) {
  if (ask.kind === 'plan') return [h('div.ask-plan.selectable', renderMarkdown(String(ask.text || (ask.input && ask.input.plan) || '')))];
  if (isBeforehand(ask)) return []; // its warnings name every place and who gets it there
  const tool = ask.tool || '';
  const input = revealIn(ask.input && typeof ask.input === 'object' ? ask.input : {});
  const path = input.file_path || input.notebook_path || '';
  const steps = stepsOf({ ...ask, input });
  if (steps) {
    // The title may have said it: the Computer tool's is what it does.
    const plain = (line) => line.replace(/["“”]/g, '').replace(/ \[\d+\]/g, '');
    const told = steps.length === 1 && plain(ask.title || '').includes(plain(steps[0].line));
    const list = steps.filter(({ rest }) => !told || Object.keys(rest).length);
    const { '@page': page, '@desk': desk, ...given } = input;
    return [list.length ? h('ol.ask-steps.selectable', { class: steps.length > 1 ? 'many' : '' }, list.map(({ line, rest }) => h('li', { dir: 'auto' }, told ? null : line, fields(rest)))) : null, technically(given)];
  }
  if (typeof input.command === 'string' && !/^mcp__/.test(tool)) return [block(input.command.replace(/^\n+|\s+$/g, ''), 'bash'), ...beside(input, isCommand(tool) ? ['command', 'description'] : ['command'])];
  if (/^(Script|Repl)$/.test(tool) && input.code) return [block(input.code, input.language || ''), ...beside(input, ['code', 'description'])];
  if (tool === 'Write' && typeof input.content === 'string') return [place(path, root, ask), listing(input.content, path, 1, ALL)];
  const rows = changesOf({ type: 'tool', name: tool, input, status: 'running', result: '' });
  if (rows && rows.length) return [place(path, root, ask), diffView(null, null, { path, rows, max: ALL, line: 0 }), input.replace_all ? h('p.ask-place', 'Everywhere in the file') : null];
  if (tool === 'WebFetch' && input.url) return [block(input.url, ''), fields(input, ['url'])];
  if (/^(Agent|Task)$/.test(tool) && input.prompt) return [input.description ? h('p.selectable', input.description) : null, textBox(input.prompt, { max: ALL, cls: 'wrap prose' }), technically(Object.fromEntries(Object.entries(input).filter(([k]) => !['prompt', 'description'].includes(k))))];
  if (tool === 'Read' && path) return [block(relPath(path, root), '')];
  return [fields(input) || h('p.ask-place', 'Nothing more is given to it.')];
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
  el.children[0].append(h('button.ask-fold', { type: 'button', 'aria-expanded': 'false', onclick: onopen }, `${warnings.length - 1} more`));
  return el;
}

/**
 * layer({ ask, words, root, what?, text?, onfold }) → { lay(shape, folded), first() }
 * lay gives { body, dangers }: the nodes to scroll, in the order that shape
 * reads them, and the dangers that stand below them. first(): what must be
 * seen before one can answer. `what` is the question itself where one is asked.
 */
export function layer({ ask, words, root, what = null, text = null, onfold = () => {} }) {
  // A message with who gets it is what happens; every other warning is a danger of it.
  const messages = words.warnings.filter((w) => isMessage(w) || isBeforehand(ask));
  const dangers = words.warnings.filter((w) => !messages.includes(w));
  const all = (what || askBody(ask, root)).filter(Boolean);
  const does = all.filter((el) => !el.matches('details'));
  const act = does.length ? h('div.ask-what', does) : null;
  const sent = warningsEl(messages);
  const above = text && h('div.ask-plan.selectable', renderMarkdown(String(text)));
  const by = words.by ? h('p.ask-by', words.by) : null;
  const about = [words.said ? h('p.ask-said.selectable', h('span', 'Meccha says: '), revealHidden(words.said)) : null, words.why ? h('p.ask-by', withCode(revealHidden(words.why))) : null, ...all.filter((el) => !does.includes(el))];
  return {
    lay(shape, folded = true) {
      if (!shape) return { body: [by, warningsEl(dangers), sent, above, act, ...about].filter(Boolean), dangers: null };
      return { body: [sent, act, above, by, ...about].filter(Boolean), dangers: folded ? foldedEl(dangers, onfold) : warningsEl(dangers) };
    },
    first: () => [sent, act, above].filter(Boolean),
  };
}
