// What changed between two texts, by line and by word, and how it is drawn.
//
//   diffLines(oldText, newText)           → rows { type: same|add|del, old, new, text }
//   parseUnified(text)                    → the same rows from a unified diff, or null
//   countChanges(rows)                    → { added, removed }
//   diffView(oldText, newText, { path })  → an element
//   diffView(null, null, { path, rows })  → the same from rows
import { h } from '../ui/dom.js';
import { highlightLines, languageOf, tokenNodes } from './highlight.js';

const MAX_STEPS = 1200; // beyond this many differences a line diff says little

/** Myers' shortest edit script: pairs [aIndex, bIndex], -1 on the side that has no part. */
function script(a, b) {
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA -= 1;
    endB -= 1;
  }
  const lenA = endA - start;
  const lenB = endB - start;
  const middle = [];
  if (!lenA || !lenB) {
    for (let i = start; i < endA; i += 1) middle.push([i, -1]);
    for (let i = start; i < endB; i += 1) middle.push([-1, i]);
  } else {
    const max = Math.min(lenA + lenB, MAX_STEPS);
    const trace = [];
    const v = new Map([[1, 0]]);
    let found = -1;
    for (let d = 0; d <= max && found < 0; d += 1) {
      const step = new Map();
      for (let k = -d; k <= d; k += 2) {
        const down = k === -d || (k !== d && (v.get(k - 1) ?? -1) < (v.get(k + 1) ?? -1));
        let x = down ? v.get(k + 1) ?? 0 : (v.get(k - 1) ?? 0) + 1;
        let y = x - k;
        while (x < lenA && y < lenB && a[start + x] === b[start + y]) {
          x += 1;
          y += 1;
        }
        v.set(k, x);
        step.set(k, x);
        if (x >= lenA && y >= lenB) {
          found = d;
          break;
        }
      }
      trace.push(step);
    }
    if (found < 0) {
      for (let i = start; i < endA; i += 1) middle.push([i, -1]);
      for (let i = start; i < endB; i += 1) middle.push([-1, i]);
    } else {
      let x = lenA;
      let y = lenB;
      const back = [];
      for (let d = found; d > 0; d -= 1) {
        const before = trace[d - 1];
        const k = x - y;
        const at = (key) => (before.has(key) ? before.get(key) : -1);
        const down = k === -d || (k !== d && at(k - 1) < at(k + 1));
        const fromK = down ? k + 1 : k - 1;
        const fromX = at(fromK);
        const fromY = fromX - fromK;
        const midX = down ? fromX : fromX + 1;
        while (x > midX) {
          x -= 1;
          y -= 1;
          back.push([start + x, start + y]);
        }
        back.push(down ? [-1, start + fromY] : [start + fromX, -1]);
        x = fromX;
        y = fromY;
      }
      while (x > 0 && y > 0) {
        x -= 1;
        y -= 1;
        back.push([start + x, start + y]);
      }
      middle.push(...back.reverse());
    }
  }
  const out = [];
  for (let i = 0; i < start; i += 1) out.push([i, i]);
  out.push(...middle);
  for (let i = 0; i < a.length - endA; i += 1) out.push([endA + i, endB + i]);
  return out;
}

const linesOf = (text) => {
  const lines = String(text == null ? '' : text).replace(/\r\n?/g, '\n').split('\n');
  if (lines[lines.length - 1] === '') lines.pop();
  return lines;
};

export function diffLines(oldText, newText) {
  const a = linesOf(oldText);
  const b = linesOf(newText);
  const rows = script(a, b).map(([i, j]) => (i < 0 ? { type: 'add', old: null, new: j + 1, text: b[j] } : j < 0 ? { type: 'del', old: i + 1, new: null, text: a[i] } : { type: 'same', old: i + 1, new: j + 1, text: a[i] }));
  // Within one change, what went comes before what came.
  const out = [];
  let added = [];
  for (const row of rows) {
    if (row.type === 'add') added.push(row);
    else if (row.type === 'del') out.push(row);
    else {
      out.push(...added, row);
      added = [];
    }
  }
  return out.concat(added);
}

/** Rows of a unified diff; `{ type: 'gap' }` between its parts. Null when it is not one or was cut. */
export function parseUnified(text) {
  const lines = String(text || '').split('\n');
  let i = lines.findIndex((l) => /^@@ -\d+/.test(l));
  if (i < 0 || /\n\[\.\.\. \d+ chars total;/.test(text)) return null;
  const rows = [];
  let a = 0;
  let b = 0;
  for (; i < lines.length; i += 1) {
    const line = lines[i].replace(/\r$/, '');
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    if (hunk) {
      a = +hunk[1];
      b = +hunk[2];
      if (rows.length) rows.push({ type: 'gap' });
    } else if (line[0] === '+') rows.push({ type: 'add', old: null, new: b++, text: line.slice(1) });
    else if (line[0] === '-') rows.push({ type: 'del', old: a++, new: null, text: line.slice(1) });
    else if (line[0] === ' ') rows.push({ type: 'same', old: a++, new: b++, text: line.slice(1) });
    else if (line[0] !== '\\') break;
  }
  return rows.length ? rows : null;
}

export function countChanges(rows) {
  let added = 0;
  let removed = 0;
  for (const row of rows) {
    if (row.type === 'add') added += 1;
    else if (row.type === 'del') removed += 1;
  }
  return { added, removed };
}

const words = (text) => text.match(/[\p{L}\p{N}_]+|\s+|[^\p{L}\p{N}_\s]/gu) || [];

/** Which characters of two lines differ: [[from, to]...] for each, or null when little is shared. */
export function diffWords(oldLine, newLine) {
  if (oldLine.length > 1500 || newLine.length > 1500) return null;
  const a = words(oldLine);
  const b = words(newLine);
  const steps = script(a, b);
  let shared = 0;
  for (const [i, j] of steps) if (i >= 0 && j >= 0 && a[i].trim()) shared += a[i].length;
  if (shared * 2.4 < Math.max(oldLine.trim().length, newLine.trim().length)) return null;
  const ranges = (parts, side) => {
    const out = [];
    let at = 0;
    for (const pair of steps) {
      const index = pair[side];
      if (index < 0) continue;
      const length = parts[index].length;
      if (pair[1 - side] < 0) {
        const last = out[out.length - 1];
        if (last && last[1] === at) last[1] += length;
        else out.push([at, at + length]);
      }
      at += length;
    }
    return out;
  };
  return { old: ranges(a, 0), new: ranges(b, 1) };
}

/** Put <mark> around character ranges of a line of tokens. */
function markedNodes(tokens, ranges) {
  if (!ranges || !ranges.length) return tokenNodes(tokens);
  const out = [];
  let at = 0;
  for (const [kind, text] of tokens) {
    let i = 0;
    while (i < text.length) {
      const range = ranges.find(([, to]) => to > at + i);
      const inside = !!range && range[0] <= at + i;
      const end = Math.min(text.length, range ? (inside ? range[1] : range[0]) - at : text.length);
      const nodes = tokenNodes([[kind, text.slice(i, end)]]);
      out.push(inside ? h('mark', nodes) : nodes[0]);
      i = end;
    }
    at += text.length;
  }
  return out;
}

/** A "Show all" button goes, and what it brought takes the keyboard from it. */
export function giveWay(button, to, label = '') {
  const had = document.activeElement === button;
  button.remove();
  if (label) {
    // It scrolls by itself from here on, so the keyboard must get to it.
    to.tabIndex = 0;
    to.setAttribute('role', 'group');
    to.setAttribute('aria-label', label);
  } else if (!to.hasAttribute('tabindex')) to.tabIndex = -1;
  if (had) to.focus({ preventScroll: true });
}

const KEEP = 3; // unchanged lines shown around a change

/**
 * The drawing. options: path (its ending picks the colours), rows (instead of
 * the two texts), max (lines shown before "Show all"), line (the number of the
 * first line in the file; 0 when it is not known, and no numbers show).
 */
export function diffView(oldText, newText, { path = '', rows = null, max = 24, line = 1 } = {}) {
  const all = rows || diffLines(oldText, newText);
  if (!rows && line > 1) {
    for (const row of all) {
      if (row.old) row.old += line - 1;
      if (row.new) row.new += line - 1;
    }
  }
  const lang = languageOf(path);
  const side = (drop) => {
    const own = all.filter((r) => r.type !== drop && r.type !== 'gap');
    const tokens = highlightLines(own.map((r) => r.text).join('\n'), lang);
    return new Map(own.map((r, i) => [r, tokens[i] || []]));
  };
  const before = side('add');
  const after = side('del');
  const marks = new Map();
  for (let i = 0; i < all.length; ) {
    if (all[i].type !== 'del') {
      i += 1;
      continue;
    }
    let j = i;
    while (j < all.length && all[j].type === 'del') j += 1;
    let k = j;
    while (k < all.length && all[k].type === 'add') k += 1;
    for (let p = 0; p < Math.min(j - i, k - j); p += 1) {
      const diff = diffWords(all[i + p].text, all[j + p].text);
      if (!diff) continue;
      marks.set(all[i + p], diff.old);
      marks.set(all[j + p], diff.new);
    }
    i = k;
  }

  const digits = String(all.reduce((m, r) => Math.max(m, r.new || 0, r.old || 0), 1)).length;
  const rowEl = (row) =>
    h(
      `div.diff-row.${row.type}`,
      h('span.diff-no', { 'aria-hidden': 'true' }, String(row.type === 'del' ? row.old : row.new)),
      h('span.diff-sign', { 'aria-label': row.type === 'add' ? 'added' : row.type === 'del' ? 'removed' : null }, row.type === 'add' ? '+' : row.type === 'del' ? '−' : ' '),
      h('span.diff-text', markedNodes((row.type === 'del' ? before : after).get(row) || [], marks.get(row)), '\n')
    );
  const foldEl = (hidden) => {
    const button = h('button.diff-fold', { type: 'button' }, `${hidden.length} unchanged lines`);
    button.addEventListener('click', () => {
      const rows = hidden.map(rowEl);
      button.after(...rows);
      giveWay(button, rows[0]);
    });
    return button;
  };

  // Long unchanged stretches fold away.
  const parts = [];
  for (let i = 0; i < all.length; ) {
    let j = i;
    while (j < all.length && all[j].type === 'same') j += 1;
    if (j > i) {
      const head = i === 0 ? 0 : KEEP;
      const tail = j === all.length ? 0 : KEEP;
      if (j - i > head + tail + 2) parts.push(...all.slice(i, i + head), all.slice(i + head, j - tail), ...all.slice(j - tail, j));
      else parts.push(...all.slice(i, j));
      i = j;
    } else {
      parts.push(all[i]);
      i += 1;
    }
  }
  const draw = (part) => (Array.isArray(part) ? foldEl(part) : part.type === 'gap' ? h('div.diff-gap', { 'aria-hidden': 'true' }) : rowEl(part));
  const body = h('div.diff-body');
  const scroll = h('div.diff-scroll', body);
  const el = h('div.diff.selectable', { dir: 'ltr', class: line ? '' : 'no-numbers', style: { '--digits': String(digits) } }, scroll);
  if (parts.length > max + 4) {
    body.append(...parts.slice(0, max).map(draw));
    const more = h('button.unfold', { type: 'button' }, `Show all ${all.filter((r) => r.type !== 'gap').length.toLocaleString()} lines`);
    more.addEventListener('click', () => {
      body.append(...parts.slice(max).map(draw));
      giveWay(more, scroll, 'All lines of the change');
    });
    el.append(more);
  } else body.append(...parts.map(draw));
  return el;
}
