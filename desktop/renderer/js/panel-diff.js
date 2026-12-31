// A plain diff for the activity panel until js/chat/diff.js is there: then
// change the import in panel.js, and delete this file and "Plain diff" in
// panel.css.
import { h } from './ui/dom.js';
import { lineOps } from './activity.js';

const AROUND = 3; // unchanged lines kept beside a change
const MOST = 300; // lines drawn before "Show all"

/** Old and new text as one list of lines. `line`: the number of the first one in the file. */
export function diffView(oldText, newText, { line = 0 } = {}) {
  let now = line;
  const rows = lineOps(oldText, newText).map((op) => {
    const row = { ...op, no: line && op.kind !== 'del' ? now : 0 };
    if (op.kind !== 'del') now += 1;
    return row;
  });
  const near = rows.map(() => false);
  rows.forEach((r, i) => {
    if (r.kind !== 'same') near.fill(true, Math.max(0, i - AROUND), i + AROUND + 1);
  });
  const el = h('div.plain-diff.selectable');
  const digits = String(line ? now : '').length;
  el.style.setProperty('--digits', `${digits}ch`);
  const draw = (most) => {
    const out = [];
    let drawn = 0;
    for (let i = 0; i < rows.length; i += 1) {
      if (drawn >= most) {
        out.push(h('button.plain-diff-more', { type: 'button', onclick: () => draw(Infinity) }, `Show all ${rows.length.toLocaleString('en')} lines`));
        break;
      }
      if (!near[i]) {
        let end = i;
        while (end < rows.length && !near[end]) end += 1;
        if (end - i > 1) {
          out.push(h('div.plain-diff-gap', `${(end - i).toLocaleString('en')} unchanged lines`));
          i = end - 1;
          continue;
        }
      }
      const r = rows[i];
      out.push(h('div.plain-diff-line', { class: r.kind }, line ? h('span.no', { 'aria-hidden': 'true' }, r.no || '') : null, h('span.sign', r.kind === 'add' ? '+' : r.kind === 'del' ? '−' : ''), h('span.code', r.text || ' ')));
      drawn += 1;
    }
    el.replaceChildren(...out);
  };
  draw(MOST);
  return el;
}
