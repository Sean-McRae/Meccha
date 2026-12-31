// What a yes would do has to be in sight before the answers, in any window.
// An ask is laid out in the first of these shapes in which it is:
//
//   ''      the dangers, then what will happen; the box for a message below
//   'tight' what will happen first; one danger in full, the rest behind "3 more"
//   'whole' the same with all the height of the chat: the message box steps aside
//   'flow'  one page to scroll, the answers at its end: they come after it anyway
export const LINES = 3; // how much of it has to be seen, if there is that much

/** Whether the first lines of `el` are seen inside `root` and the window. */
function begins(el, root) {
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
  return at.top >= top - 1 && at.top + Math.min(at.height, LINES * line) <= bottom + 1;
}

/**
 * fit({ root, shapes, lay, first, whole }) → the shape it has now.
 * lay(shape) puts the parts in that order; first() the elements whose first
 * lines must be seen, whole() those that must be seen to their end.
 */
export function fit({ root, shapes, lay, first, whole }) {
  for (const shape of shapes) {
    lay(shape);
    if (shape === shapes.at(-1)) return shape;
    const edge = root.getBoundingClientRect();
    const all = whole().every((el) => {
      const at = el.getBoundingClientRect();
      return at.top >= edge.top - 1 && at.bottom <= Math.min(edge.bottom, window.innerHeight) + 1;
    });
    if (all && first().every((el) => begins(el, root))) return shape;
  }
  return '';
}
