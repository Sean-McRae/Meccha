// Code with colours: window.hljs (vendored) finds the parts, this file turns
// them into lines of [kind, text] and draws them with textContent, so nothing
// the highlighter returns is ever parsed as markup by the page.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';

const MAX_CHARS = 80000; // longer code stays plain: colours are not worth a pause

const NAMES = {
  bash: 'Bash', sh: 'Shell', shell: 'Shell', zsh: 'Shell', console: 'Console', powershell: 'PowerShell', ps1: 'PowerShell', bat: 'Batch', cmd: 'Batch',
  js: 'JavaScript', javascript: 'JavaScript', mjs: 'JavaScript', cjs: 'JavaScript', jsx: 'JSX', ts: 'TypeScript', typescript: 'TypeScript', mts: 'TypeScript', tsx: 'TSX',
  json: 'JSON', jsonc: 'JSON', json5: 'JSON', jsonl: 'JSON', html: 'HTML', xml: 'XML', svg: 'SVG', vue: 'Vue', svelte: 'Svelte', css: 'CSS', scss: 'SCSS', less: 'Less',
  py: 'Python', python: 'Python', rb: 'Ruby', ruby: 'Ruby', rs: 'Rust', rust: 'Rust', go: 'Go', golang: 'Go', java: 'Java', kt: 'Kotlin', kotlin: 'Kotlin', swift: 'Swift',
  c: 'C', h: 'C', cpp: 'C++', 'c++': 'C++', cc: 'C++', hpp: 'C++', cs: 'C#', csharp: 'C#', objc: 'Objective-C', php: 'PHP', pl: 'Perl', perl: 'Perl', lua: 'Lua', r: 'R',
  sql: 'SQL', graphql: 'GraphQL', gql: 'GraphQL', yaml: 'YAML', yml: 'YAML', toml: 'TOML', ini: 'INI', env: 'Environment', diff: 'Diff', patch: 'Diff',
  md: 'Markdown', markdown: 'Markdown', mdx: 'Markdown', dockerfile: 'Dockerfile', docker: 'Dockerfile', makefile: 'Makefile', make: 'Makefile', wasm: 'WebAssembly', wat: 'WebAssembly',
  txt: 'Text', text: 'Text', plaintext: 'Text', plain: 'Text', output: 'Output', log: 'Log', csv: 'CSV', mermaid: 'Mermaid', latex: 'LaTeX', tex: 'LaTeX', regex: 'Regex', http: 'HTTP',
};
// What the vendored build calls a language it knows under another name.
const SAME_AS = { jsonc: 'json', json5: 'json', jsonl: 'json', mts: 'typescript', vue: 'xml', svelte: 'xml', mdx: 'markdown', env: 'ini', console: 'shell', docker: 'dockerfile', make: 'makefile', wat: 'wasm' };

const KINDS = [
  [/^(keyword|built_in|literal|selector-tag|name|tag|section|meta-keyword|doctag|operator)$/, 'keyword'],
  [/^(string|regexp|quote|link|char|meta-string|template-tag)$/, 'string'],
  [/^(number|symbol|bullet)$/, 'number'],
  [/^(title|function|class)$/, 'title'],
  [/^(comment|meta)$/, 'comment'],
  [/^(attr|attribute|property|variable|template-variable|selector-(class|id|attr|pseudo)|type|params-name)$/, 'attr'],
  [/^addition$/, 'add'],
  [/^deletion$/, 'del'],
];
const kindCache = new Map();
function kindOf(classes) {
  if (!kindCache.has(classes)) {
    const name = classes.split(' ')[0].replace(/^hljs-/, '');
    const hit = KINDS.find(([re]) => re.test(name));
    kindCache.set(classes, hit ? hit[1] : '');
  }
  return kindCache.get(classes);
}

export function languageName(lang) {
  const key = String(lang || '').toLowerCase();
  return NAMES[key] || (key ? String(lang) : 'Code');
}

/** The language of a file, from its name: what `highlightLines` takes. */
export function languageOf(path) {
  const name = String(path || '').split(/[\\/]/).pop().toLowerCase();
  if (/^(dockerfile|makefile)/.test(name)) return name.split('.')[0];
  if (/^\.(env|gitconfig|editorconfig|npmrc)/.test(name)) return 'ini';
  const dot = name.lastIndexOf('.');
  return dot > 0 ? name.slice(dot + 1) : '';
}

const ENTITIES = { '&amp;': '&', '&lt;': '<', '&gt;': '>', '&quot;': '"', '&#x27;': "'", '&#39;': "'" };

/** The highlighter's markup → lines of [kind, text]. */
export function tokenLines(markup) {
  const lines = [[]];
  const open = [];
  for (const [, cls, close, raw] of markup.matchAll(/<span class="([^"]*)">|(<\/span>)|([^<]+)/g)) {
    if (cls != null) open.push(cls === 'hljs-subst' ? '' : kindOf(cls) || open[open.length - 1] || '');
    else if (close) open.pop();
    else {
      const text = raw.replace(/&(?:amp|lt|gt|quot|#x27|#39);/g, (e) => ENTITIES[e]);
      const kind = open[open.length - 1] || '';
      text.split('\n').forEach((part, i) => {
        if (i) lines.push([]);
        if (part) lines[lines.length - 1].push([kind, part]);
      });
    }
  }
  return lines;
}

/** Code → one array of [kind, text] per line. Unknown languages stay plain. */
export function highlightLines(code, lang) {
  const text = String(code);
  const key = String(lang || '').toLowerCase();
  const hljs = globalThis.hljs;
  const name = SAME_AS[key] || key;
  if (hljs && name && text.length <= MAX_CHARS && hljs.getLanguage(name)) {
    try {
      return tokenLines(hljs.highlight(text, { language: name, ignoreIllegals: true }).value);
    } catch {}
  }
  return text.split('\n').map((line) => (line ? [['', line]] : []));
}

/** Tokens as nodes to append to a line. */
export const tokenNodes = (tokens) => tokens.map(([kind, text]) => (kind ? h(`span.tk-${kind}`, text) : document.createTextNode(text)));

/** An icon button that copies and says so for a moment. */
export function copyButton(getText, { tip = 'Copy', cls = '' } = {}) {
  const button = h('button.icon-btn.sm', { type: 'button', class: cls, dataset: { tip } }, icon('copy', 14));
  let timer = null;
  button.addEventListener('click', async (ev) => {
    ev.stopPropagation();
    await window.meccha.clipboardWrite(getText());
    button.replaceChildren(icon('check', 14));
    button.classList.add('copied');
    button.dataset.tip = 'Copied';
    clearTimeout(timer);
    timer = setTimeout(() => {
      button.replaceChildren(icon('copy', 14));
      button.classList.remove('copied');
      button.dataset.tip = tip;
    }, 1400);
  });
  return button;
}

/**
 * A code block that can grow: { el, update({ text, lang, open }) }. While it is
 * open, colours follow a little behind the words, and only lines that changed
 * are drawn again.
 */
export function codeBlock() {
  const label = h('span.code-lang');
  const code = h('code');
  const pre = h('pre', code);
  let state = { text: null, lang: '', open: false };
  let drawn = []; // key of each line on the page
  let coloured = 0; // characters that have their colours
  let nextAt = 0;
  let timer = null;

  const wrap = h('button.icon-btn.sm.code-wrap', { type: 'button', 'aria-pressed': 'false', dataset: { tip: 'Wrap long lines' } }, icon('wrap-text', 14));
  wrap.addEventListener('click', () => {
    const on = el.classList.toggle('wrapped');
    wrap.setAttribute('aria-pressed', String(on));
  });
  const el = h('div.code-block', { dir: 'ltr' }, h('div.code-head', label, h('div.code-tools', wrap, copyButton(() => state.text || '', { tip: 'Copy code' }))), pre);

  const draw = (lines) => {
    lines.forEach((tokens, i) => {
      const last = i === lines.length - 1;
      const key = `${last ? '' : '\n'}${tokens.map((t) => `${t[0]}\u0001${t[1]}`).join('\u0002')}`;
      if (drawn[i] === key) return;
      drawn[i] = key;
      const line = code.children[i] || code.appendChild(document.createElement('span'));
      line.replaceChildren(...tokenNodes(tokens), last ? '' : '\n');
    });
    while (code.children.length > lines.length) code.lastChild.remove();
    drawn.length = lines.length;
  };

  const paint = () => {
    clearTimeout(timer);
    timer = null;
    const { text, lang, open } = state;
    const now = performance.now();
    if (!open || now >= nextAt) {
      // Whole lines only: a half-typed string would colour the rest wrongly.
      const upTo = open ? text.lastIndexOf('\n') + 1 : text.length;
      const lines = highlightLines(text.slice(0, upTo), lang);
      if (open) {
        lines.pop();
        lines.push(...text.slice(upTo).split('\n').map((l) => (l ? [['', l]] : [])));
      }
      coloured = lines.length;
      draw(lines);
      const cost = performance.now() - now;
      nextAt = now + cost + Math.max(90, cost * 8);
    } else {
      // Between two colourings new words only join the end.
      const lines = text.split('\n');
      const from = Math.max(0, coloured - 1);
      for (let i = from; i < lines.length; i += 1) {
        const key = `${i === lines.length - 1 ? '' : '\n'}\u0001${lines[i]}`;
        if (drawn[i] === key) continue;
        drawn[i] = key;
        const line = code.children[i] || code.appendChild(document.createElement('span'));
        line.textContent = lines[i] + (i === lines.length - 1 ? '' : '\n');
      }
      timer = setTimeout(paint, nextAt - now + 5);
    }
  };

  return {
    el,
    update(next) {
      if (next.text === state.text && next.lang === state.lang && !!next.open === state.open) return;
      if (next.lang !== state.lang || state.text === null) label.textContent = languageName(next.lang);
      if (state.text !== null && next.text.slice(0, state.text.length) !== state.text) coloured = 0;
      state = { text: next.text, lang: next.lang, open: !!next.open };
      paint();
    },
  };
}
