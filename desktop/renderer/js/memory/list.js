// The same memory as a plain list: for the keyboard, for a screen reader, and
// for doing one thing to many entries.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { isPlace, kindName, mergedFrom, nameOf } from './model.js';
import { dot, since, toneOf } from './card.js';

const PART = 200; // rows at a time

/** list({ open(node), many(act, nodes) }) → { el, show(model, nodes), choose(node) } */
export function list({ open, many }) {
  const picked = new Set();
  const rows = h('div.mem-rows', { role: 'list', 'aria-label': 'What is remembered' });
  const more = h('button.btn.sm.quiet', { type: 'button', onclick: () => { limit += PART; draw(); } });
  const count = h('span.tnum', { role: 'status' });
  const bar = h('div.mem-many.hidden', { role: 'group', 'aria-label': 'For all chosen ones' }, count);
  const el = h('div.mem-list', bar, rows, more);
  let model = null;
  let nodes = [];
  let limit = PART;
  let chosen = null;

  const can = (what) => [...picked].filter((n) => n.can.includes(what));
  const act = (name, label, glyph, what, cls = '') => h('button.btn.sm', { type: 'button', class: cls, onclick: () => many(name, can(what)) }, icon(glyph, 14), label);
  function drawBar() {
    bar.classList.toggle('hidden', !picked.size);
    count.textContent = `${picked.size} chosen`;
    bar.replaceChildren(count);
    if (can('move').length) bar.append(act('everywhere', 'Everywhere', 'globe', 'move'), act('folder', 'This folder only', 'folder', 'move'));
    if (can('forget').length && model.scope !== 'brain') bar.append(act('forget', 'Forget', 'trash-2', 'forget', 'danger'));
    bar.append(h('button.btn.sm.quiet', { type: 'button', onclick: () => { picked.clear(); draw(); } }, 'Choose none'));
  }
  const holds = (n) => (n.state ? n.state.charAt(0).toUpperCase() + n.state.slice(1) : { everywhere: 'Everywhere', chat: 'This chat' }[n.reach] || ((model.folders || []).find((f) => f.key === n.folder) || {}).name || '');
  function row(n) {
    const name = nameOf(n, 200);
    const check = h('input', { type: 'checkbox', 'aria-label': `Choose: ${nameOf(n, 60)}`, onchange: () => { if (check.checked) picked.add(n); else picked.delete(n); drawBar(); } });
    check.checked = picked.has(n);
    return h('div.mem-row', { role: 'listitem', class: `${n === chosen ? 'chosen' : ''} ${n.gone ? 'gone' : ''}`, dataset: { id: n.id } },
      model.scope === 'folder' || model.scope === 'all' ? check : null,
      h('button.mem-row-go', { type: 'button', 'aria-current': n === chosen ? 'true' : null, onclick: () => open(n) },
        dot({ ...n, tone: toneOf(n, model) }), h('span.mem-row-text', { dir: 'auto' }, name),
        n.doubtful ? h('span.mem-row-warn', { dataset: { tip: n.doubtful } }, icon('triangle-alert', 14), h('span.sr-only', `Worth a look: ${n.doubtful}`)) : null,
        h('span.mem-row-kind', [kindName(n.kind), mergedFrom(n)].filter(Boolean).join(', ')), h('span.mem-row-reach', holds(n)), h('span.mem-row-when.tnum', since(n.updated || n.created))));
  }
  function draw() {
    const at = document.activeElement && rows.contains(document.activeElement) ? document.activeElement.closest('.mem-row')?.dataset.id : null;
    clear(rows).append(...nodes.slice(0, limit).map(row));
    if (!nodes.length) rows.append(h('p.empty-note', 'Nothing fits. Take a filter away or search for other words.'));
    more.classList.toggle('hidden', nodes.length <= limit);
    more.textContent = `Show ${Math.min(PART, nodes.length - limit)} more of ${nodes.length}`;
    drawBar();
    if (at) [...rows.children].find((r) => r.dataset.id === at)?.querySelector('.mem-row-go').focus();
  }
  rows.addEventListener('keydown', (ev) => {
    const by = { ArrowDown: 1, ArrowUp: -1 }[ev.key];
    const here = ev.target.closest('.mem-row');
    if (!here || (!by && ev.key !== 'Home' && ev.key !== 'End')) return;
    const all = [...rows.querySelectorAll('.mem-row-go')];
    const i = all.indexOf(here.querySelector('.mem-row-go'));
    const next = by ? all[i + by] : ev.key === 'Home' ? all[0] : all[all.length - 1];
    if (!next) return;
    ev.preventDefault();
    next.focus();
  });
  return {
    el,
    show(next, left) {
      const ids = new Set([...picked].map((n) => n.id));
      picked.clear();
      if (model !== next) limit = PART;
      model = next;
      for (const n of model.nodes) if (ids.has(n.id)) picked.add(n);
      const time = (n) => n.updated || n.created || '';
      nodes = model.nodes.filter((n) => !isPlace(n) && (!left || left.has(n))).sort((a, b) => (time(a) < time(b) ? 1 : time(a) > time(b) ? -1 : a.at - b.at));
      draw();
    },
    choose(node) { chosen = node; for (const r of rows.children) { const on = !!node && r.dataset.id === node.id; r.classList.toggle('chosen', on); r.querySelector('.mem-row-go')?.toggleAttribute('aria-current', on); } },
    get picked() { return [...picked]; },
  };
}
