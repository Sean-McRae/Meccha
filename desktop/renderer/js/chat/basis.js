// What a result rests on, as the program says it (`rests_on`): where a figure
// was read or worked out, what was checked, and what it saw nowhere.
//
//   basisOf(list)               → { rows, counts }: what to show, or null
//   basisEl(basis, find, root)  → the line under a reply that opens to it
import { hostOf } from '../activity.js';
import { icon } from '../ui/icon.js';
import { h } from '../ui/dom.js';
import { stepDetail } from './tools.js';

const text = (v) => (typeof v === 'string' ? v.replace(/\s+/g, ' ').trim() : '');
/** A page by its host, a file by its name. */
const named = (from) => hostOf(from) || from.replace(/[\\/]+$/, '').split(/[\\/]/).pop();
const list = (words) => (words.length > 1 ? `${words.slice(0, -1).join(', ')} and ${words.at(-1)}` : words[0] || '');

const HOW = {
  read: { icon: 'file-text', count: 'read', say: (r) => (r.from ? `Read in ${r.from}` : 'Read') },
  worked_out: { icon: 'table', count: 'worked out', say: (r) => (r.from ? `Worked out from ${r.from}` : 'Worked out') },
  checked: { icon: 'check', count: 'checked', say: (r) => (r.by ? `Checked with ${r.by}` : 'Checked') },
  failed: { icon: 'x', count: 'did not hold', tone: 'bad', say: (r) => `${r.by ? `Checked with ${r.by}` : 'Checked'}, and it did not hold` },
  not_found: { icon: 'circle-help', count: 'not found', tone: 'open', say: () => 'Not found in anything that was read' },
};

/** One this window does not know yet is said as it comes. */
const plainHow = (how) => ({ icon: 'info', count: how, say: (r) => [how[0].toUpperCase() + how.slice(1), r.from && `(${r.from})`].filter(Boolean).join(' ') });

export function basisOf(restsOn) {
  const rows = (Array.isArray(restsOn) ? restsOn : []).flatMap((r) => {
    const what = text(r && r.what);
    const how = text(r && r.how);
    if (!what || !how) return [];
    const kind = how === 'checked' && r.passed === false ? 'failed' : how;
    const known = Object.hasOwn(HOW, kind) ? HOW[kind] : plainHow(how.replace(/_/g, ' '));
    const from = (Array.isArray(r.from) ? r.from : []).map(text).filter(Boolean);
    return [{ what, icon: known.icon, tone: known.tone || '', count: known.count, how: known.say({ from: list([...new Set(from.map(named))]), by: text(r.by) }), from, call: text(r.call) }];
  });
  if (!rows.length) return null;
  // What did not hold, and what nobody saw, is what one has to know first.
  const rank = (r) => ['bad', 'open'].indexOf(r.tone) + 1 || 3;
  rows.sort((a, b) => rank(a) - rank(b));
  const counts = new Map();
  for (const r of rows) counts.set(r.count, { n: ((counts.get(r.count) || {}).n || 0) + 1, tone: r.tone });
  return { rows, counts: [...counts].map(([words, { n, tone }]) => ({ words: `${n} ${words}`, tone })) };
}

function rowEl(row, step, root) {
  const words = [icon(row.icon, 14), h('span.basis-words', h('span', { dir: 'auto' }, row.what), h('span.basis-how', { title: row.from.join('\n') }, row.how))];
  if (!step) return h('li', { class: row.tone }, h('div.basis-row', words));
  const button = h('button.basis-row', { type: 'button', 'aria-expanded': 'false' }, words, h('span.work-step-chevron', icon('chevron-right', 14)));
  let detail = null;
  button.addEventListener('click', () => {
    const open = !detail;
    button.setAttribute('aria-expanded', String(open));
    if (open) button.after((detail = h('div.basis-step', stepDetail(step, root))));
    else {
      detail.remove();
      detail = null;
    }
  });
  return h('li', { class: row.tone }, button);
}

/** `find(id)` gives the step a row comes from, which it then opens. */
export function basisEl({ rows, counts }, find, root) {
  const button = h('button.disclosure', { type: 'button', 'aria-expanded': 'false' },
    h('span', 'What this rests on'), h('span.basis-counts', counts.flatMap(({ words, tone }, i) => [i ? ', ' : ' ', h('span', { class: tone }, words)])), h('span.work-step-chevron', icon('chevron-right', 14)));
  let content = null;
  button.addEventListener('click', () => {
    const open = !content;
    button.setAttribute('aria-expanded', String(open));
    if (open) {
      content = h('div.basis', h('ul.selectable', rows.map((row) => rowEl(row, row.call ? find(row.call) : null, root))), h('p.basis-note', 'Only figures and checks are listed. About the rest of the answer this says nothing.'));
      button.after(content);
    } else {
      content.remove();
      content = null;
    }
  });
  return h('div.disclosed', button);
}
