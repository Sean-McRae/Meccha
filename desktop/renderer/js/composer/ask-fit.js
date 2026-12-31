// What a yes would do has to be in sight before the answers, in any window.
// An ask is laid out in the first of these shapes in which it is:
//
//   ''      the dangers, then what will happen; the box for a message below
//   'tight' what will happen first; one danger in full, the rest behind "3 more warnings"
//   'whole' the same with all the height of the chat: the message box steps aside
//   'flow'  one page to scroll, the answers at its end: they come after it anyway
//
// What is too long for a shape is cut there: its beginning and its end, less
// and less of both (ask-cut.js), before the next shape is tried.
import { SIZES } from './ask-cut.js';

export const LINES = 3; // how much of it has to be seen, if there is that much

/** Whether the first lines of `el`, or all of them, are seen inside `root` and the window. */
function seen(el, root, lines = LINES) {
  const at = el.getBoundingClientRect();
  const line = parseFloat(getComputedStyle(el).lineHeight) || 20;
  let top = 0;
  let bottom = window.innerHeight;
  for (let up = el.parentElement; up; up = up === root ? null : up.parentElement) {
    if (up !== root && getComputedStyle(up).overflowY === 'visible') continue;
    const clip = up.getBoundingClientRect();
    top = Math.max(top, clip.top);
    bottom = Math.min(bottom, clip.bottom);
  }
  return at.top >= top - 1 && at.top + Math.min(at.height, lines * line) <= bottom + 1;
}

/**
 * fit({ root, shapes, lay, parts, open, whole }) → the shape it has now.
 * lay(shape) puts the parts in that order; `parts` is what layer() gave, `open`
 * whether what is long was asked for whole; whole() what must be seen to its
 * end; mark() shows what the shape itself adds, like "More below".
 */
export function fit(spec) {
  // It comes in a little smaller: measured is the size it will have.
  const { style } = spec.root;
  style.setProperty('transform', 'none', 'important');
  try {
    return firstThatFits(spec);
  } finally {
    style.removeProperty('transform');
  }
}

function firstThatFits({ root, shapes, lay, parts, open, whole, mark = () => {} }) {
  const sizes = parts.cuts.length && !open ? SIZES : [Infinity];
  for (const shape of shapes) {
    const last = shape === shapes.at(-1);
    // On one page to scroll both ends stand close together.
    for (const size of last ? sizes.slice(-1) : sizes) {
      lay(shape);
      parts.trim(size, open);
      mark();
      if (last) return shape;
      const edge = root.getBoundingClientRect();
      const all = whole().every((el) => {
        const at = el.getBoundingClientRect();
        return at.top >= edge.top - 1 && at.bottom <= Math.min(edge.bottom, window.innerHeight) + 1;
      });
      if (all && parts.first().every((el) => seen(el, root)) && (open || parts.whole().every((el) => seen(el, root, Infinity)))) return shape;
    }
  }
  return '';
}
