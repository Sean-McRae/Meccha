// What came into the memory without the person's doing since yesterday: kept
// of what they said, noted, or made one of two. In one glance, and each can be
// changed, forgotten or taken apart there.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { shortTime } from '../chat-list.js';
import { isPlace, kindName, mergedFrom, nameOf } from './model.js';

/** From the beginning of yesterday, the newest first: [{ node, at, parts }]. `parts`: what went into it since. */
export function freshOf(model, now = Date.now()) {
  const day = new Date(now);
  const from = new Date(day.getFullYear(), day.getMonth(), day.getDate() - 1).getTime();
  const at = (iso) => Date.parse(iso || '') || 0;
  if (model.scope === 'brain' || model.scope === 'chat') return [];
  return model.nodes.filter((n) => !isPlace(n) && !n.gone && n.can.length).flatMap((node) => {
    const parts = (node.drawn || []).filter((d) => at(d.on) >= from);
    const kept = node.kind !== 'asked' && at(node.created) >= from;
    if (!parts.length && !kept) return [];
    return [{ node, parts, at: Math.max(kept ? at(node.created) : 0, ...parts.map((d) => at(d.on))) }];
  }).sort((a, b) => b.at - a.at);
}

/** freshView(host, items, { go(node), change(node), act(name, node), close(), where(node) }) */
export function freshView(host, items, on) {
  // Drawn anew after each act: the keys go on where they were.
  const buttons = () => [...host.querySelectorAll('button')];
  const held = host.contains(document.activeElement) ? buttons().indexOf(document.activeElement) : -1;
  const act = (label, name, run, about) => h('button.btn.sm', { type: 'button', 'aria-label': `${label}: ${about}`, onclick: run }, icon(name, 14), label);
  const row = ({ node, parts, at }) => {
    const about = nameOf(node, 60);
    const can = (what) => node.can.includes(what);
    return h('li.mem-fresh',
      h('button.mem-link.mem-fresh-text', { type: 'button', dir: 'auto', dataset: { tip: 'Show it' }, onclick: () => on.go(node) }, nameOf(node, 240)),
      h('p.mem-quiet', [parts.length ? mergedFrom(node).replace('m', 'M') : kindName(node.kind), on.where(node), shortTime(at)].filter(Boolean).join(', ')),
      parts.map((d) => h('p.mem-fresh-part.selectable', { dir: 'auto' }, d.how === 'earlier' ? 'You said before: ' : 'Also said: ', d.text)),
      h('div.mem-acts',
        can('change') ? act('Change', 'pencil', () => on.change(node), about) : null,
        parts.length && can('apart') ? act('Take apart', 'undo-2', () => on.act('apart', node), about) : null,
        can('forget') ? act('Forget', 'trash-2', () => on.act('forget', node), about) : null));
  };
  const title = h('h3', { tabindex: '-1' }, 'New since yesterday');
  clear(host).append(
    h('header', title, h('button.icon-btn.sm', { type: 'button', 'aria-label': 'Close', dataset: { tip: 'Close', keys: 'escape' }, onclick: on.close }, icon('x'))),
    h('div.mem-card-body',
      h('p.mem-quiet', items.length ? 'Meccha kept this by itself. What you take away here is not used any more.' : 'Nothing was kept by itself since yesterday.'),
      items.length ? h('ul.mem-fresh-list', items.map(row)) : ''));
  host.hidden = false;
  (held >= 0 ? buttons()[Math.min(held, buttons().length - 1)] : title).focus();
}
