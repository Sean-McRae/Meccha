// A command, a script or a message that has no room: its first lines and its
// last, and a button that brings what is between. The end is where something
// bad would hide. Counted are lines as they are drawn: a command of one line
// can fill ten.
import { h } from '../ui/dom.js';

const ALL = 400; // lines drawn at once

/** How many lines of the beginning and of the end are shown, the most first. */
export const SIZES = [Infinity, 10, 6, 3];

/** Where each drawn line of `el` begins, from its top, and where the last ends. */
function edgesOf(el) {
  const host = el.querySelector('.box-body, .diff-body') || el;
  const top = el.getBoundingClientRect().top;
  const style = getComputedStyle(host);
  const line = parseFloat(style.lineHeight) || 20;
  const edges = [];
  const add = (from, height) => {
    const n = Math.max(1, Math.round(height / line));
    for (let i = 0; i < n; i += 1) edges.push(from + (i * height) / n);
    return from + height;
  };
  const rows = [...host.children].filter((c) => getComputedStyle(c).display !== 'inline');
  let end = 0;
  if (rows.length) for (const row of rows) end = add(row.getBoundingClientRect().top - top, row.getBoundingClientRect().height);
  else {
    const at = host.getBoundingClientRect();
    const [above, below] = [parseFloat(style.paddingTop), parseFloat(style.paddingBottom)];
    end = add(at.top - top + above, at.height - above - below);
  }
  return [...edges, end];
}

/** The drawn lines on which `text` stands in `el`, as [first, last], for each time it does. */
function linesWith(el, text, edges) {
  const top = el.getBoundingClientRect().top;
  const nodes = [];
  let all = '';
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  while (walk.nextNode()) {
    if (walk.currentNode.parentElement.closest('[aria-hidden]')) continue;
    nodes.push([all.length, walk.currentNode]);
    all += walk.currentNode.data;
  }
  const place = (at) => {
    const [from, node] = nodes.findLast(([start]) => start <= at);
    return [node, at - from];
  };
  const out = [];
  for (let at = all.indexOf(text); text && at >= 0; at = all.indexOf(text, at + text.length)) {
    const range = document.createRange();
    range.setStart(...place(at));
    const [node, offset] = place(at + text.length - 1);
    range.setEnd(node, offset + 1);
    const { top: from, bottom: to } = range.getBoundingClientRect();
    const lineAt = (y) => Math.max(0, edges.findLastIndex((edge) => edge <= y - top));
    out.push([lineAt(from + 2), Math.min(edges.length - 2, lineAt(to - 2))]);
  }
  return out;
}

const between = (n, note, onopen) => h('button.ask-between', { type: 'button', 'aria-expanded': 'false', onclick: onopen }, h('span', `${n.toLocaleString('en')} ${n === 1 ? 'line' : 'lines'} between`), note ? h('span', note) : null);

/**
 * cuttable({ count, draw, parts, note, onopen }) → an element with trim(size, open).
 * draw(from, to): the element for those of its `count` lines. `parts`: texts
 * the program has named as dangerous; their lines are always shown. `note`:
 * what is said on the button when it is not known where every danger is;
 * `placed`: the parts name them all.
 */
export function cuttable({ count, draw, parts = [], note = '', placed = false, onopen }) {
  const el = h('div.ask-cut');
  const named = parts.length > 0;
  let whole = null;
  const all = () => (whole = whole || draw(0, count));
  // Of a very long one only both ends are drawn, unless something in it was named.
  const long = count > ALL && !named;
  const ends = long ? [draw(0, ALL / 2), draw(count - ALL / 2, count)] : null;
  el.trim = (size, open) => {
    if (long && !open && size === Infinity) return el.replaceChildren(ends[0], between(count - ALL, note, onopen), ends[1]);
    if (size === Infinity || open) return el.replaceChildren(all());
    const [first, last] = long ? ends : [all(), all()];
    el.replaceChildren(...new Set([first, last]));
    const head = edgesOf(first);
    const tail = first === last ? head : edgesOf(last);
    const n = head.length - 1 + (long ? tail.length - 1 + count - ALL : 0);
    if (n <= 2 * size + 1) return undefined;
    const found = parts.map((text) => linesWith(first, text, head));
    const unsure = placed && found.every((lines) => lines.length) ? '' : note;
    const shown = [[0, size - 1], ...found.flat(), [n - size, n - 1]].sort((a, b) => a[0] - b[0]);
    const runs = [];
    for (const [from, to] of shown) {
      const before = runs.at(-1);
      // One line between two that are shown is shown as well.
      if (before && from <= before[1] + 2) before[1] = Math.max(before[1], to);
      else runs.push([from, to]);
    }
    if (runs.length < 2) return undefined;
    const windows = runs.map(([from, to]) => {
      const atEnd = to === n - 1;
      const [source, edges, less] = atEnd && long ? [last, tail, n - (tail.length - 1)] : [first, head, 0];
      const top = from === 0 ? 0 : edges[from - less];
      const bottom = atEnd ? source.getBoundingClientRect().height : edges[to - less + 1];
      const copy = source.cloneNode(true);
      copy.style.marginTop = `${-top}px`;
      // The first holds the whole text for whoever has it read out.
      return h('div.ask-window', { style: { height: `${bottom - top}px` }, 'aria-hidden': from === 0 ? null : 'true' }, copy);
    });
    return el.replaceChildren(...windows.flatMap((w, i) => (i ? [between(runs[i][0] - runs[i - 1][1] - 1, unsure, onopen), w] : [w])));
  };
  return el;
}
