// Markdown for replies. The text becomes a small tree of plain objects, and
// the page is built from that tree with createElement and text nodes: words
// from a model are never parsed as HTML. No network, no eval.
//
//   renderMarkdown(text)          → an element, finished
//   markdownView()                → { el, update(text, live) } for text that grows
//   parse(text, live), toHtml()   → the tree and a string, for tests and export
//
// A tree node is a string or { t: tag, a: attributes, c: children }. A code
// block is { t: 'code-block', text, lang, open }.
//
// `live` means the end is still being written: half a table, an open fence or
// unclosed bold already look like what they will become, and marks that say
// nothing yet are held back, so nothing on the page flips when the rest comes.
import { h } from '../ui/dom.js';
import { codeBlock } from './highlight.js';

const n = (t, a, c) => ({ t, a, c });

// ── Inline ───────────────────────────────────────────────────────────────

const PUNCT = /[\p{P}\p{S}]/u;
const SPACE = /\s/;
// Bold around Japanese, Chinese or Korean words has no spaces to go by.
const CJK = /[\u1100-\u11ff\u2e80-\u9fff\ua960-\ua97f\uac00-\ud7ff\uf900-\ufaff\uff00-\uffef]/;
const URL_CHARS = /https?:\/\/[^\s<>"'`\u3000-\u303f\uff00-\uff65]+/y;

/** Addresses that may be opened. Everything else stays words. */
export function safeTarget(raw) {
  const url = String(raw || '').trim();
  if (/^https?:\/\/[^\s]+$/i.test(url) || /^mailto:[^\s@]+@[^\s@]+$/i.test(url)) return { link: url };
  let path = url;
  if (/^file:\/\//i.test(url)) {
    path = url.replace(/^file:\/\/(?:localhost)?/i, '');
    if (!path.startsWith('/')) return null; // on another machine
    path = path.replace(/^\/([a-z]:)/i, '$1');
  } else if (/^[a-z][a-z0-9+.-]+:/i.test(url)) return null; // javascript:, data:, vbscript:, ...
  path = path.replace(/[?#].*$/, '').replace(/:\d+(?::\d+)?$/, '');
  try {
    path = decodeURIComponent(path);
  } catch {}
  if (!path || path.startsWith('//') || path.startsWith('\\\\') || /[\u0000-\u001f]/.test(path)) return null;
  return /[\\/.]/.test(path) ? { file: path } : null;
}

function anchor(target, children) {
  const to = safeTarget(target);
  if (!to) return n('span', null, children);
  return to.link ? n('a', { href: '#', 'data-link': to.link, 'data-tip': to.link.slice(0, 240) }, children) : n('a', { href: '#', 'data-file': to.file, 'data-tip': to.file.slice(0, 240) }, children);
}

function trimUrl(url) {
  let out = url.replace(/[.,;:!?*_~]+$/, '');
  while (out.endsWith(')') && (out.match(/\)/g) || []).length > (out.match(/\(/g) || []).length) out = out.slice(0, -1).replace(/[.,;:!?*_~]+$/, '');
  return out;
}

/** The `]` that closes the `[` at `from`, or -1. No label is longer than LABEL. */
const LABEL = 1000;
function closeBracket(s, from) {
  let depth = 0;
  const last = Math.min(s.length, from + LABEL);
  for (let i = from; i < last; i += 1) {
    if (s[i] === '\\') i += 1;
    else if (s[i] === '`') {
      const run = /^`+/.exec(s.slice(i, i + 40))[0];
      const end = s.indexOf(run, i + run.length);
      if (end > 0) i = end + run.length - 1;
    } else if (s[i] === '[') depth += 1;
    else if (s[i] === ']') {
      depth -= 1;
      if (!depth) return i;
    }
  }
  return -1;
}

/** `(target "title")` at `from` → { target, end }, or null. */
function linkTarget(s, from) {
  const m = /^\(\s*(?:<([^<>\n]*)>|((?:[^\s()\\]|\\.|\((?:[^\s()\\]|\\.)*\))*))(?:\s+(?:"[^"]*"|'[^']*'|\([^()]*\)))?\s*\)/.exec(s.slice(from, from + 4000));
  return m ? { target: (m[1] != null ? m[1] : m[2]).replace(/\\([\\()[\]_*])/g, '$1'), end: from + m[0].length } : null;
}

// Marks like ** become elements once both ends are known (CommonMark's rules).
function pair(items, live) {
  const text = (d) => d.d.repeat(d.len);
  const bare = (list) => list.map((x) => (x && x.d ? text(x) : x)).filter((x) => x !== '');
  if (items.reduce((sum, x) => sum + (x.d ? 1 : 0), 0) > 1500) return bare(items);
  let i = 0;
  while (i < items.length) {
    const c = items[i];
    if (!c.d || !c.close) {
      i += 1;
      continue;
    }
    let j = i - 1;
    for (; j >= 0; j -= 1) {
      const o = items[j];
      if (!o.d || o.d !== c.d || !o.open) continue;
      if (c.d === '~' ? o.len === c.len : !((o.close || c.open) && (o.orig + c.orig) % 3 === 0 && (o.orig % 3 || c.orig % 3))) break;
    }
    if (j < 0) {
      if (!c.open) items[i] = text(c);
      i += 1;
      continue;
    }
    const o = items[j];
    const use = c.d === '~' ? c.len : o.len >= 2 && c.len >= 2 ? 2 : 1;
    const node = n(c.d === '~' ? 'del' : use === 2 ? 'strong' : 'em', null, bare(items.slice(j + 1, i)));
    o.len -= use;
    c.len -= use;
    items.splice(j + 1, i - j - 1, node);
    i = j + 2;
    if (!o.len) {
      items.splice(j, 1);
      i -= 1;
    }
    if (!c.len) items.splice(i, 1);
  }
  if (live) {
    for (let j = items.length - 2; j >= 0; j -= 1) {
      const o = items[j];
      if (!o.d || !o.open || o.d === '_' || (o.d === '~' && o.len !== 2)) continue;
      let node = n(o.d === '~' ? 'del' : o.len >= 2 ? 'strong' : 'em', null, bare(items.slice(j + 1)));
      if (o.d === '*' && o.len === 3) node = n('em', null, [node]);
      items.splice(j, items.length - j, node);
    }
  }
  return bare(items);
}

const joined = (nodes) => {
  const out = [];
  for (const node of nodes) {
    if (typeof node === 'string' && typeof out[out.length - 1] === 'string') out[out.length - 1] += node;
    else if (node !== '') out.push(node);
  }
  return out;
};

// What looks like a file in plain words: with a folder before it, or with an
// ending files have. Whether there is one is for file-names.js to find out.
const FILE = /(?<![\p{L}\p{N}_@/\\.:~-])(?:(?:[a-z]:[\\/]|~[\\/]|\.{1,2}[\\/]|\/)?(?:[\p{L}\p{N}_.@+-]{1,120}[\\/]){0,20}[\p{L}\p{N}_.@+-]{1,160}\.(?:md|txt|pdf|docx?|xlsx?|pptx?|csv|tsv|jsonl?|ya?ml|toml|xml|html?|s?css|[mc]?js|tsx?|jsx|py|rs|go|java|c|h|cpp|hpp|cs|rb|php|sh|ps1|bat|sql|log|svg|png|jpe?g|gif|webp|bmp|mp4|mov|webm|mkv|avi|mp3|wav|flac|ogg|m4a|zip|7z|tar|gz|exe|msi|dmg|glb|gltf|obj|stl|blend|ipynb|srt|vtt|tex|epub|rtf|diff|patch|ini|cfg|conf|pcap(?:ng)?)|[a-z]:\\[^\s"'<>|*?,;:]{2,300}[\p{L}\p{N}_\\])(?![\p{L}\p{N}_/\\-]|\.[\p{L}\p{N}])/giu;

const withFiles = (nodes) =>
  nodes.flatMap((node) => {
    if (typeof node !== 'string') return ['strong', 'em', 'del'].includes(node.t) ? [{ ...node, c: withFiles(joined(node.c)) }] : [node];
    const out = [];
    let at = 0;
    for (const m of node.matchAll(FILE)) {
      if (m.index > at) out.push(node.slice(at, m.index));
      out.push({ t: 'file-name', c: [m[0]] });
      at = m.index + m[0].length;
    }
    if (at < node.length) out.push(node.slice(at));
    return out;
  });

/** One run of text with its marks → tree nodes. */
export const inline = (source, live = false) => withFiles(words(source, live));

function words(source, live = false) {
  let s = source;
  if (live) s = s.replace(/(?:[*~`]+|\\|!?\[|!|<[a-z/]{0,4})$/, (m) => (m === '!' ? m : ''));
  const items = [];
  let text = '';
  const flush = () => {
    if (text) items.push(text);
    text = '';
  };
  const add = (node) => {
    flush();
    items.push(node);
  };
  let i = 0;
  while (i < s.length) {
    const ch = s[i];
    if (ch === '\\' && i + 1 < s.length) {
      if (s[i + 1] === '\n') add(n('br'));
      else text += PUNCT.test(s[i + 1]) ? s[i + 1] : `\\${s[i + 1]}`;
      i += 2;
    } else if (ch === '`') {
      let len = 1;
      while (s[i + len] === '`') len += 1;
      let end = i + len;
      let found = -1;
      while (end < s.length) {
        end = s.indexOf('`', end);
        if (end < 0) break;
        let run = 1;
        while (s[end + run] === '`') run += 1;
        if (run === len) {
          found = end;
          break;
        }
        end += run;
      }
      if (found < 0 && !live) {
        text += s.slice(i, i + len);
        i += len;
        continue;
      }
      let code = s.slice(i + len, found < 0 ? s.length : found).replace(/\n/g, ' ');
      if (code.startsWith(' ') && code.endsWith(' ') && code.trim()) code = code.slice(1, -1);
      if (code) add(n('code', null, [code]));
      i = found < 0 ? s.length : found + len;
    } else if (ch === '[' || (ch === '!' && s[i + 1] === '[')) {
      const at = ch === '!' ? i + 1 : i;
      const close = closeBracket(s, at);
      if (close < 0) {
        // Most brackets a reply opens become links: show the words already.
        if (!live) text += s.slice(i, at + 1);
        i = at + 1;
        continue;
      }
      const label = s.slice(at + 1, close);
      const to = s[close + 1] === '(' ? linkTarget(s, close + 1) : null;
      if (to) {
        add(anchor(to.target, words(label || to.target)));
        i = to.end;
      } else if (live && (s[close + 1] === '(' || close === s.length - 1) && label.length > 1) {
        add(n('a', { href: '#' }, words(label)));
        i = s.length;
      } else {
        text += s.slice(i, at + 1);
        i = at + 1;
      }
    } else if (ch === '<') {
      const rest = s.slice(i, i + 2000);
      const auto = /^<((?:https?:\/\/|mailto:)[^\s<>]+)>/i.exec(rest);
      const br = /^<br\s*\/?>/i.exec(rest);
      const tag = /^<(kbd|sub|sup)>([^<]*)<\/\1>/i.exec(rest);
      if (auto) {
        add(anchor(auto[1], [auto[1].replace(/^mailto:/i, '')]));
        i += auto[0].length;
      } else if (br) {
        add(n('br'));
        i += br[0].length;
      } else if (tag) {
        add(n(tag[1].toLowerCase(), null, [tag[2]]));
        i += tag[0].length;
      } else {
        text += ch;
        i += 1;
      }
    } else if (ch === 'h' && (i === 0 || !/[\p{L}\p{N}_]/u.test(s[i - 1])) && (URL_CHARS.lastIndex = i, URL_CHARS.test(s))) {
      const url = trimUrl(s.slice(i, URL_CHARS.lastIndex));
      add(anchor(url, [url]));
      i += url.length;
    } else if (ch === '*' || ch === '_' || ch === '~') {
      let len = 1;
      while (s[i + len] === ch) len += 1;
      const before = i ? s[i - 1] : ' ';
      const after = s[i + len] || ' ';
      const spaceB = SPACE.test(before);
      const spaceA = SPACE.test(after);
      const punctB = PUNCT.test(before);
      const punctA = PUNCT.test(after);
      const left = !spaceA && (!punctA || spaceB || punctB || CJK.test(before));
      const right = !spaceB && (!punctB || spaceA || punctA || CJK.test(after));
      if (ch === '~' && len !== 2) text += s.slice(i, i + len);
      else add({ d: ch, len, orig: len, open: ch === '_' ? left && (!right || punctB) : left, close: ch === '_' ? right && (!left || punctA) : right });
      i += len;
    } else if (ch === '\n') {
      const lineStart = s.lastIndexOf('\n', i - 1) + 1;
      const hard = /  $/.test(text);
      text = text.replace(/ +$/, '');
      // A line break in a reply is meant, unless the line was only full.
      const wrapped = !hard && i - lineStart >= 64 && /^\s*[\p{Ll}(]/u.test(s.slice(i + 1, i + 12));
      if (wrapped) text += ' ';
      else add(n('br'));
      i += 1;
      while (s[i] === ' ') i += 1;
    } else {
      // Everything up to the next mark in one go.
      let end = i + 1;
      while (end < s.length && !/[\\`[!<*_~\nh]/.test(s[end])) end += 1;
      text += s.slice(i, end);
      i = end;
    }
  }
  flush();
  return joined(pair(items, live));
}

/** 'rtl' when the first letter reads that way. A list or a quote needs it said:
    dir="auto" does not look into parts that have a direction of their own. */
const RTL = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/;
function direction(nodes) {
  for (const node of nodes) {
    if (typeof node === 'string') {
      const letter = /\p{L}/u.exec(node);
      if (letter) return RTL.test(letter[0]) ? 'rtl' : 'ltr';
    } else if (node.c && node.t !== 'code') {
      const found = direction(node.c);
      if (found) return found;
    }
  }
  return '';
}
const rtl = (nodes) => (direction(nodes) === 'rtl' ? { dir: 'rtl' } : {});

// ── Blocks ───────────────────────────────────────────────────────────────

const FENCE = /^( {0,3})(`{3,}|~{3,})\s*([^`]*)$/;
const HEADING = /^ {0,3}(#{1,6})(?:\s+(.*?))?(?:\s+#+)?\s*$/;
const RULE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
const QUOTE = /^ {0,3}>/;
const ITEM = /^( *)([-*+•]|\d{1,9}[.)])(?:( +)(.*)|\s*)$/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
// What a last line may be while nobody can tell yet what it will be.
const UNDECIDED = /^\s*(?:[-*+_>#`~•]{1,6}|[-*_]{2,}|\d{1,9}[.)]?|[-*+] \[[ xX]?\]?|\|)\s*$/;

/** Leading tabs as spaces, so that depth can be counted. */
const expand = (line) => (line.includes('\t') ? line.replace(/^[ \t]+/, (w) => [...w].reduce((out, c) => (c === '\t' ? out + ' '.repeat(4 - (out.length % 4)) : `${out} `), '')) : line);
const depthOf = (line) => /^ */.exec(expand(line))[0].length;

function dedent(line, by) {
  const wide = expand(line);
  const have = /^ */.exec(wide)[0].length;
  if (have >= by && line.startsWith(' '.repeat(by))) return line.slice(by); // tabs further in stay tabs
  return wide.slice(Math.min(have, by));
}

export function splitRow(line) {
  const cells = [''];
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  let ticks = false;
  for (let i = 0; i < s.length; i += 1) {
    if (s[i] === '\\' && s[i + 1] === '|') {
      cells[cells.length - 1] += '|';
      i += 1;
    } else if (s[i] === '|' && !ticks) cells.push('');
    else {
      if (s[i] === '`') ticks = !ticks && s.indexOf('`', i + 1) > 0;
      cells[cells.length - 1] += s[i];
    }
  }
  if (cells.length > 1 && !cells[cells.length - 1].trim()) cells.pop();
  return cells.map((c) => c.trim());
}

const startsTable = (lines, i) => lines[i].includes('|') && i + 1 < lines.length && lines[i + 1].includes('-') && /[|:]/.test(lines[i + 1]) && TABLE_RULE.test(lines[i + 1]) && splitRow(lines[i + 1]).length <= splitRow(lines[i]).length + 1;

function startsBlock(lines, i) {
  const line = expand(lines[i]);
  if (FENCE.test(line) || HEADING.test(line) || RULE.test(line) || QUOTE.test(line)) return true;
  const item = ITEM.exec(line);
  if (item && item[4] && (/^\D/.test(item[2]) || parseInt(item[2], 10) === 1)) return true;
  return startsTable(lines, i);
}

function table(lines, i, live) {
  const head = splitRow(lines[i]);
  const rule = i + 1 < lines.length && TABLE_RULE.test(lines[i + 1]) ? splitRow(lines[i + 1]) : [];
  const align = rule.map((c) => (/^:-*:$/.test(c) ? 'center' : /-:$/.test(c) ? 'right' : ''));
  let end = i + 2;
  const rows = [];
  while (end < lines.length && lines[end].trim() && lines[end].includes('|') && !FENCE.test(lines[end])) {
    if (!(live && end === lines.length - 1 && UNDECIDED.test(lines[end]))) rows.push(splitRow(lines[end]));
    end += 1;
  }
  const cell = (tag, text, col, open) => n(tag, { ...(align[col] ? { class: align[col] } : {}), dir: 'auto' }, inline(text || '', open));
  const last = rows.length - 1;
  return {
    node: n('div', { class: 'table-wrap' }, [
      n('table', null, [
        n('thead', null, [n('tr', null, head.map((c, col) => cell('th', c, col, live && !rows.length && col === head.length - 1)))]),
        n('tbody', null, rows.map((row, r) => n('tr', null, head.map((_, col) => cell('td', row[col], col, live && r === last && col === row.length - 1))))),
      ]),
    ]),
    end: Math.min(end, lines.length),
  };
}

function list(lines, start, live, depth) {
  const first = ITEM.exec(expand(lines[start]));
  const base = first[1].length;
  const ordered = /\d/.test(first[2]);
  const items = [];
  let loose = false;
  let i = start;
  while (i < lines.length) {
    if (live && i === lines.length - 1 && UNDECIDED.test(lines[i])) {
      i += 1;
      break;
    }
    const m = ITEM.exec(expand(lines[i]));
    if (!m || m[1].length > base + 1 || /\d/.test(m[2]) !== ordered || RULE.test(lines[i])) break;
    const offset = m[1].length + m[2].length + (m[3] && m[3].length <= 4 ? m[3].length : 1);
    const own = [m[4] == null ? '' : m[4]];
    let by = 0; // how far this item's further lines are set in
    let blank = false;
    let j = i + 1;
    for (; j < lines.length; j += 1) {
      if (!lines[j].trim()) {
        blank = true;
        own.push('');
        continue;
      }
      const depth = depthOf(lines[j]);
      const next = ITEM.exec(expand(lines[j]));
      const inside = next ? depth > base + 1 : depth >= Math.min(offset, base + 2);
      if (inside) {
        if (!by) by = Math.min(offset, depth);
        own.push(dedent(lines[j], by));
      } else if (!next && !blank && !startsBlock(lines, j) && own[own.length - 1].trim()) own.push(lines[j].trim());
      else break;
      blank = false;
    }
    while (own.length > 1 && !own[own.length - 1]) own.pop();
    const following = j < lines.length ? ITEM.exec(expand(lines[j])) : null;
    if (blank && following && following[1].length <= base + 1 && /\d/.test(following[2]) === ordered) loose = true;
    const task = /^\[([ xX])\](?:\s+|$)/.exec(own[0]);
    if (task) own[0] = own[0].slice(task[0].length);
    const children = blocks(own, live && j >= lines.length, depth + 1);
    if (children.some((c, k) => k && c.at && !own[c.at - 1].trim() && c.t !== 'ul' && c.t !== 'ol')) loose = true;
    items.push({ task, children });
    i = j;
  }
  const nodes = items.map(({ task, children }) => {
    const inner = loose ? children : children.flatMap((c) => (c.t === 'p' ? c.c : [c]));
    if (!task) return n('li', { dir: 'auto' }, inner);
    const done = task[1] !== ' ';
    return n('li', { class: done ? 'task done' : 'task', dir: 'auto' }, [n('span', { class: 'task-box', role: 'img', 'aria-label': done ? 'Done' : 'To do' }, []), n('div', { class: 'task-text' }, inner)]);
  });
  const attrs = rtl(nodes);
  if (loose) attrs.class = 'loose';
  if (items.length && items.every((x) => x.task)) attrs.class = `${attrs.class ? 'loose ' : ''}tasks`;
  const from = ordered ? parseInt(first[2], 10) : 1;
  if (ordered && from !== 1) attrs.start = String(from);
  if (ordered) attrs.style = `--digits: ${String(from + items.length - 1).length}`;
  return { node: n(ordered ? 'ol' : 'ul', attrs, nodes), end: i };
}

const ALERTS = { NOTE: 'Note', TIP: 'Tip', IMPORTANT: 'Important', WARNING: 'Warning', CAUTION: 'Caution' };

// Quotes and lists deeper than this are shown as the words they are.
const DEEPEST = 40;

/** Lines → block nodes; `at` on each is its first line. */
function blocks(lines, live = false, depth = 0) {
  if (depth > DEEPEST) return [{ ...n('p', { dir: 'auto' }, [lines.join('\n')]), at: 0 }];
  const out = [];
  const push = (node, at) => {
    node.at = at;
    out.push(node);
  };
  let i = 0;
  while (i < lines.length) {
    const raw = lines[i];
    const at = i;
    if (!raw.trim()) {
      i += 1;
      continue;
    }
    const line = expand(raw);
    const lastLive = live && i === lines.length - 1;
    if (lastLive && UNDECIDED.test(line)) break;
    const fence = FENCE.exec(line);
    if (fence) {
      if (lastLive) break; // the language is still being written
      const close = new RegExp(`^ {0,3}\\${fence[2][0]}{${fence[2].length},}\\s*$`);
      const body = [];
      i += 1;
      while (i < lines.length && !close.test(lines[i])) {
        body.push(fence[1] ? dedent(lines[i], fence[1].length) : lines[i]);
        i += 1;
      }
      const closed = i < lines.length;
      if (!closed && live && /^\s*(`{1,}|~{1,})\s*$/.test(body[body.length - 1] || '')) body.pop();
      i += 1;
      push({ t: 'code-block', lang: (/^[^\s{,:]+/.exec(fence[3]) || [''])[0].slice(0, 24), text: body.join('\n'), open: live && !closed }, at);
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      const level = heading[1].length;
      if (heading[2]) push(n(`h${Math.min(level + 2, 6)}`, { dir: 'auto' }, inline(heading[2], lastLive)), at);
      i += 1;
      continue;
    }
    if (RULE.test(line)) {
      push(n('hr'), at);
      i += 1;
      continue;
    }
    if (QUOTE.test(line)) {
      const own = [];
      while (i < lines.length && lines[i].trim()) {
        if (QUOTE.test(lines[i])) own.push(lines[i].replace(/^ {0,3}> ?/, ''));
        else if (own[own.length - 1].trim() && !startsBlock(lines, i)) own.push(lines[i]);
        else break;
        i += 1;
      }
      const alert = /^\[!([A-Z]+)\]\s*$/.exec(own[0]);
      const label = alert && ALERTS[alert[1]];
      const inner = blocks(label ? own.slice(1) : own, live && i >= lines.length, depth + 1);
      push(n('blockquote', rtl(inner), label ? [n('p', { class: 'alert-label' }, [label]), ...inner] : inner), at);
      continue;
    }
    if (ITEM.test(line) && depthOf(line) < 4) {
      const { node, end } = list(lines, i, live, depth);
      push(node, at);
      i = end;
      continue;
    }
    const early = live && /^\s*\|.*[^|\s]/.test(line) && (lastLive || (i === lines.length - 2 && /^\s*\|?[\s|:-]*$/.test(lines[i + 1])));
    if (startsTable(lines, i) || early) {
      const { node, end } = table(lines, i, live);
      push(node, at);
      i = end;
      continue;
    }
    if (depthOf(line) >= 4) {
      const body = [];
      while (i < lines.length && (depthOf(lines[i]) >= 4 || !lines[i].trim())) {
        body.push(dedent(lines[i], 4));
        i += 1;
      }
      while (body.length && !body[body.length - 1].trim()) body.pop();
      push({ t: 'code-block', lang: '', text: body.join('\n'), open: live && i >= lines.length }, at);
      continue;
    }
    const para = [line.trim()];
    i += 1;
    while (i < lines.length && lines[i].trim() && !startsBlock(lines, i)) {
      if (live && i === lines.length - 1 && UNDECIDED.test(lines[i])) {
        i += 1;
        break;
      }
      para.push(lines[i].replace(/^\s+/, ''));
      i += 1;
    }
    push(n('p', { dir: 'auto' }, inline(para.join('\n').replace(/\s+$/, ''), live && i >= lines.length)), at);
  }
  return out;
}

export const parse = (text, live = false) => blocks(String(text == null ? '' : text).replace(/\r\n?/g, '\n').split('\n'), live);

// ── The tree as a string and as a page ───────────────────────────────────

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');
const VOID = new Set(['br', 'hr']);

export function toHtml(nodes) {
  return nodes
    .map((node) => {
      if (typeof node === 'string') return esc(node);
      if (node.t === 'file-name') return esc(node.c[0]);
      if (node.t === 'code-block') return `<pre${node.lang ? ` data-lang="${esc(node.lang)}"` : ''}><code>${esc(node.text)}</code></pre>`;
      const attrs = Object.entries(node.a || {}).map(([k, v]) => ` ${k}="${esc(v)}"`).join('');
      return VOID.has(node.t) ? `<${node.t}${attrs}>` : `<${node.t}${attrs}>${toHtml(node.c || [])}</${node.t}>`;
    })
    .join('');
}

/** The words without their marks: for screen readers and one-line previews. */
export function plainText(text) {
  const walk = (nodes, gap) => nodes.map((x) => (typeof x === 'string' ? x : x.t === 'code-block' ? x.text : x.t === 'br' ? ' ' : walk(x.c || [], /^(ul|ol|li|table|thead|tbody|tr|div|blockquote)$/.test(x.t) ? ' ' : ''))).join(gap);
  return walk(parse(text), ' ').replace(/\s+/g, ' ').trim();
}

const views = new WeakMap(); // element of a code block → its codeBlock()

function build(node) {
  if (typeof node === 'string') return document.createTextNode(node);
  if (node.t === 'code-block') {
    const view = codeBlock();
    view.update(node);
    views.set(view.el, view);
    return view.el;
  }
  const el = document.createElement(node.t === 'file-name' ? 'span' : node.t);
  if (node.t === 'file-name') el.className = 'maybe-file';
  for (const [k, v] of Object.entries(node.a || {})) el.setAttribute(k, v);
  for (const child of node.c || []) el.appendChild(build(child));
  return el;
}

const sameAttrs = (a, b) => {
  const x = a || {};
  const y = b || {};
  const keys = Object.keys(x);
  return keys.length === Object.keys(y).length && keys.every((k) => x[k] === y[k]);
};

/** Change `el`'s children from what `old` drew to `next`, touching little. The first `from` are as they were. */
function patch(el, old, next, from = 0) {
  for (let i = from; i < next.length; i += 1) {
    const node = next[i];
    const was = old[i];
    if (node === was) continue;
    const dom = el.childNodes[i];
    if (was === undefined) el.appendChild(build(node));
    else if (typeof node === 'string' && typeof was === 'string') {
      if (node.startsWith(was)) dom.appendData(node.slice(was.length));
      else dom.data = node;
    } else if (typeof node === 'string' || typeof was === 'string' || node.t !== was.t) dom.replaceWith(build(node));
    else if (node.t === 'code-block') views.get(dom).update(node);
    else {
      if (!sameAttrs(was.a, node.a)) {
        for (const k of Object.keys(was.a || {})) if (!(node.a && k in node.a)) dom.removeAttribute(k);
        for (const [k, v] of Object.entries(node.a || {})) dom.setAttribute(k, v);
      }
      patch(dom, was.c || [], node.c || []);
    }
  }
  while (el.childNodes.length > next.length) el.lastChild.remove();
}

function onClick(ev) {
  const a = ev.target instanceof Element ? ev.target.closest('a') : null;
  if (!a) return;
  ev.preventDefault();
  if (a.dataset.link) window.meccha.openExternal(a.dataset.link);
  else if (a.dataset.file) a.dispatchEvent(new CustomEvent('open-file', { bubbles: true, detail: { path: a.dataset.file } }));
}

/**
 * Text that grows: update(text, live) reads only the last two blocks again and
 * leaves every finished one, its selection and its colours alone. A click on a
 * link to a file sends 'open-file' ({ path }) up the page.
 */
export function markdownView() {
  const el = h('div.md.selectable', { onclick: onClick });
  let source = '';
  let wasLive = null;
  let tree = [];
  let starts = []; // where each block begins in `source`
  return {
    el,
    update(value, live = false) {
      const given = String(value == null ? '' : value);
      const text = given.includes('\r') ? given.replace(/\r\n?/g, '\n') : given;
      if (text === source && live === wasLive) return;
      // Asked for every piece of a long text, where startsWith takes ten times as long.
      const keep = text.slice(0, source.length) === source ? Math.max(0, tree.length - 2) : 0;
      const from = keep ? starts[keep] : 0;
      const lines = text.slice(from).split('\n');
      const fresh = blocks(lines, live);
      const offsets = [0];
      for (const line of lines) offsets.push(offsets[offsets.length - 1] + line.length + 1);
      const next = [...tree.slice(0, keep), ...fresh];
      starts = [...starts.slice(0, keep), ...fresh.map((b) => from + offsets[b.at])];
      patch(el, tree, next, keep);
      tree = next;
      source = text;
      wasLive = live;
    },
  };
}

/** Markdown text → an element with the reply's formatting. */
export function renderMarkdown(text) {
  const view = markdownView();
  view.update(text);
  return view.el;
}
