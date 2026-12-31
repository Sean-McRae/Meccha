// What a yes would let through, uncut: the command, the change, the page, or
// every value a tool is given.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { renderMarkdown } from '../chat/markdown.js';
import { highlightLines, tokenNodes } from '../chat/highlight.js';
import { diffView } from '../chat/diff.js';
import { changesOf, fields, listing, relPath, textBox } from '../chat/tools.js';
import { isBeforehand, revealHidden, revealIn } from './ask-rules.js';

const ALL = 400; // lines drawn at once; a button brings the rest

const place = (path, root, ask) => {
  const shown = relPath(path, root);
  // Said once: the title or the warning often has it whole.
  const title = [ask.title, ...(ask.warnings || [])].join('\n');
  return /[\\/]/.test(shown) && !title.includes(shown) ? h('p.ask-place', { dir: 'ltr' }, shown) : null;
};
const block = (code, lang) => h('pre.ask-code.selectable', { dir: 'ltr' }, highlightLines(code, lang).flatMap((line, i) => [i ? '\n' : '', ...tokenNodes(line)]));

/** The nodes for one ask, in the order they are read. */
export function askBody(ask, root) {
  if (ask.kind === 'plan') return [h('div.ask-plan.selectable', renderMarkdown(String(ask.text || (ask.input && ask.input.plan) || '')))];
  if (isBeforehand(ask)) return []; // its warnings name every place and who gets it there
  const tool = ask.tool || '';
  const input = revealIn(ask.input && typeof ask.input === 'object' ? ask.input : {});
  const path = input.file_path || input.notebook_path || '';
  if (typeof input.command === 'string' && !/^mcp__/.test(tool)) {
    const rest = Object.fromEntries(Object.entries(input).filter(([k]) => !['command', 'description'].includes(k)));
    return [block(input.command.replace(/^\n+|\s+$/g, ''), 'bash'), fields(rest)];
  }
  if (/^(Script|Repl)$/.test(tool) && input.code) return [block(input.code, input.language || ''), fields(input, ['code', 'description'])];
  if (tool === 'Write' && typeof input.content === 'string') return [place(path, root, ask), listing(input.content, path, 1, ALL)];
  const rows = changesOf({ type: 'tool', name: tool, input, status: 'running', result: '' });
  if (rows && rows.length) return [place(path, root, ask), diffView(null, null, { path, rows, max: ALL, line: 0 }), input.replace_all ? h('p.ask-place', 'Everywhere in the file') : null];
  if (tool === 'WebFetch' && input.url) return [block(input.url, ''), fields(input, ['url'])];
  if (/^(Agent|Task)$/.test(tool) && input.prompt) return [input.description ? h('p.selectable', input.description) : null, textBox(input.prompt, { max: ALL, cls: 'wrap prose' }), fields(input, ['prompt', 'description'])];
  if (tool === 'Read' && path) return [block(relPath(path, root), '')];
  return [fields(input) || h('p.ask-place', 'Nothing more is given to it.')];
}

/** Words of the program with its `code` as code. */
export const withCode = (text) => String(text).split(/`([^`]+)`/).map((part, i) => (i % 2 ? h('code', part) : part));

export const warningsEl = (warnings) => (warnings.length ? h('ul.ask-warnings.selectable', warnings.map((line) => h('li', icon('triangle-alert', 14, 2), h('span', revealHidden(line))))) : null);
