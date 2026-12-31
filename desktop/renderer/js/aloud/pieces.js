// What stands on the page, as blocks to read aloud, and back: which part of
// the page a sentence is. The program says how each block is spoken
// (crates/voice/src/aloud), so both have to count the same letters.

const HEADINGS = /^H[1-6]$/;
const APART = /^(?:P|DIV|UL|OL|LI|BLOCKQUOTE|TABLE|THEAD|TBODY|TR|PRE|SECTION|ARTICLE|HR|H[1-6])$/;
const SKIPPED = /^(?:BUTTON|SVG|TIME|STYLE|SCRIPT|INPUT|SELECT|TEXTAREA)$/;

const has = (el, name) => (typeof el.className === 'string' ? el.className.split(/\s+/) : []).includes(name);
const elements = (el) => [...el.childNodes].filter((n) => n.nodeType === 1);
const inside = (el, tag) => elements(el).flatMap((n) => (n.tagName === tag ? [n] : inside(n, tag)));
const named = (el, name) => elements(el).map((n) => (has(n, name) ? n : named(n, name))).find(Boolean) || null;
const words = (node) => (node.nodeType === 3 ? node.data : [...node.childNodes].map(words).join(''));

/**
 * The blocks under `roots`, and for each of them its places: which letters of
 * which text node. With `range` only what lies in it.
 */
export function pieces(roots, range = null) {
  const blocks = [];
  const places = [];
  let block = null;
  let length = 0;

  const start = (kind, more = {}) => {
    block = { kind, runs: [], ...more };
    places.push([]);
    blocks.push(block);
    length = 0;
  };
  const add = (node, how) => {
    let from = 0;
    let to = node.data.length;
    if (range) {
      if (!range.intersectsNode(node)) return;
      if (node === range.startContainer) from = range.startOffset;
      if (node === range.endContainer) to = range.endOffset;
    }
    const text = node.data.slice(from, to);
    if (!text) return;
    if (!block) start(how.kind);
    places[places.length - 1].push({ node, from, at: length, end: length + text.length });
    block.runs.push({ text, code: !!how.code, cell: how.cell || 0 });
    length += text.length;
  };
  const walk = (node, how) => {
    if (node.nodeType === 3) {
      add(node, how);
      return;
    }
    if (node.nodeType !== 1) return;
    const tag = node.tagName.toUpperCase();
    if (SKIPPED.test(tag) || has(node, 'code-head') || has(node, 'sr-only')) return;
    if (tag === 'BR') {
      // Nothing of the page stands for it, but the sentence ends here.
      if (block) {
        block.runs.push({ text: '\n', code: false, cell: how.cell || 0 });
        length += 1;
      }
      return;
    }
    if (tag === 'TABLE') {
      table(node, how);
      return;
    }
    let next = how;
    const apart = APART.test(tag);
    if (apart) {
      block = null;
      if (HEADINGS.test(tag)) next = { kind: 'heading' };
      else if (tag === 'LI') next = { kind: 'item' };
      else if (tag === 'PRE') start('code', { code: how.lang || '' });
      if (has(node, 'code-block')) next = { ...how, lang: words(named(node, 'code-lang') || { childNodes: [] }).trim() };
    } else if (tag === 'CODE' && !(block && block.kind === 'code')) next = { ...how, code: true };
    for (const child of node.childNodes) walk(child, next);
    if (apart) block = null;
  };
  const table = (node, how) => {
    const heads = inside(node, 'TH');
    const rows = inside(node, 'TR').filter((row) => inside(row, 'TD').length);
    // Of the marked part of a table only that part counts.
    const seen = rows.filter((row) => !range || range.intersectsNode(row));
    seen.forEach((row, at) => {
      start('row', { row: { heads: heads.map((h) => words(h).trim()), at, of: seen.length } });
      inside(row, 'TD').forEach((cell, n) => {
        for (const child of cell.childNodes) walk(child, { ...how, cell: n });
      });
    });
    if (!seen.length) for (const head of heads) walk(head, how);
    block = null;
  };

  for (const root of roots) {
    block = null;
    walk(root, { kind: 'text' });
  }
  const kept = blocks.map((b, i) => [b, places[i]]).filter(([b]) => b.runs.some((r) => r.text.trim()));
  return { blocks: kept.map(([b]) => b), places: kept.map(([, p]) => p) };
}

/** Where a sentence begins and ends: { start: [node, offset], end: [node, offset] }, or null. */
export function placeOf(places, { block, from, to }) {
  const own = places[block] || [];
  const first = own.find((p) => p.end > from);
  const last = own.findLast((p) => p.at < to);
  if (!first || !last) return null;
  return { start: [first.node, first.from + Math.max(0, from - first.at)], end: [last.node, last.from + Math.min(to, last.end) - last.at] };
}
