// The card beside the picture: one entry whole, where it is from, what it
// hangs together with, and everything that can be done to it.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { fullTime, shortTime } from '../chat-list.js';
import { connections, isPlace, kindName, lineOf, mergedFrom, nameOf } from './model.js';
import { whole } from './talk.js';

const MOST = 6; // of one kind of connection before "Show all"
const time = (iso) => Date.parse(iso || '');
const since = (iso) => { const at = time(iso); return Number.isFinite(at) ? shortTime(at) : ''; };
const TRUST = { person: 'Your own words', own: 'Meccha noted it', outside: 'From a page or file, not from you' };
const from = (node) => (!node.trust ? '' : node.by === 'you' ? 'You put it there' : node.unchecked ? `A helper${node.task ? `, at “${node.task}”` : ''}. Nobody has checked it yet` : TRUST[node.trust]);
export const dot = (node) => h('span.mem-dot', { style: { '--dot': `var(--mem-${node.tone || node.group})` }, class: node.gone ? 'gone' : '' });

/**
 * card(host, { model, go(node), act(name, node), link(node), chat(learned), unlink }) →
 * { show(node), hide(), node }
 */
export function card(host, on) {
  let shown = null;
  let turn = 0;

  const fact = (label, value) => (value ? [h('dt', label), h('dd.selectable', value)] : null);
  const button = (label, name, run, extra = {}) => h('button.btn.sm', { type: 'button', onclick: run, ...extra }, icon(name, 14), label);

  function row(item) {
    const { node, why } = item;
    const el = h('div.mem-rel', h('button.mem-rel-go', { type: 'button', onclick: () => on.go(node), dataset: { tip: why || nameOf(node, 200) } }, dot({ ...node, tone: toneOf(node, on.model()) }), h('span', { dir: 'auto' }, nameOf(node, 90))));
    if (on.canUnlink(item)) el.append(h('button.icon-btn.sm', { type: 'button', 'aria-label': `Take the link to ${nameOf(node, 60)} away`, dataset: { tip: 'Take this link away' }, onclick: () => on.unlink(item) }, icon('x', 14)));
    return el;
  }
  function group(title, items, note) {
    const rows = h('div', items.slice(0, MOST).map(row));
    const more = items.length > MOST ? h('button.btn.sm.quiet', { type: 'button', onclick: () => { rows.append(...items.slice(MOST).map(row)); more.remove(); } }, `Show all ${items.length}`) : null;
    return h('section.mem-rels', h('h4', title, h('span.tnum', String(items.length))), note ? h('p.mem-quiet', note) : null, rows, more);
  }

  function actions(node, model) {
    const out = [];
    const can = (what) => node.can.includes(what);
    if (can('change')) out.push(button('Change', 'pencil', () => on.change(node)));
    if (can('state')) out.push(button('How it stands', 'circle-dot', (ev) => showMenu(ev.currentTarget, (model.states || []).map((s) => ({ label: s.charAt(0).toUpperCase() + s.slice(1), checked: s === node.state, run: () => on.state(node, s) })), { label: 'How it stands' }), { 'aria-haspopup': 'menu' }));
    if (can('move')) out.push(node.reach === 'everywhere' ? button('This folder only', 'folder', () => on.act('folder', node)) : button('Everywhere', 'globe', () => on.act('everywhere', node)));
    if (can('keep')) out.push(button('Remember for good', 'pin', () => on.act('keep', node)));
    if (can('link')) out.push(button('Link to…', 'link', () => on.link(node)));
    if (can('link') && can('change') && lineOf(model, 'join', {})) out.push(button('Merge with…', 'git-branch', () => on.join(node)));
    if (can('link') && lineOf(model, 'same', {})) out.push(button('Merge with…', 'git-branch', () => on.same(node)));
    if (can('apart')) out.push(button('Take apart', 'undo-2', () => on.act('apart', node)));
    if (can('restore')) out.push(button('Bring back', 'undo-2', () => on.act('restore', node)));
    if (can('forget')) out.push(button(model.scope === 'brain' ? 'Strike' : 'Forget', 'trash-2', () => on.act('forget', node), { class: 'danger' }));
    return out;
  }

  function show(node) {
    const model = on.model();
    shown = node;
    turn += 1;
    const mine = turn;
    // Drawn anew under the hands: the button that had the focus has it again.
    const held = host.contains(document.activeElement) ? document.activeElement.textContent : null;
    const words = h('div.mem-whole.selectable', { dir: 'auto' }, isPlace(node) ? node.text : (node.text || '').replace(/^#+\s*/, ''));
    const earlier = h('div');
    const drawEarlier = (before) => before && before.length && clear(earlier).append(h('details.mem-before', h('summary', `What it said before (${before.length})`), before.map((b) => h('p.selectable', { dir: 'auto' }, b.text, h('span.mem-quiet', ` until ${since(b.at || b.until) || 'then'}`)))));
    const folder = (model.folders || []).find((f) => f.key === node.folder);
    const seen = (d) => [since(d.at), d.how === 'earlier' ? 'said earlier' : '', ...(d.seen_in || [])].filter(Boolean).join(', ');
    const drawn = mergedFrom(node) ? h('details.mem-before', { open: node.drawn.length < 4 }, h('summary', mergedFrom(node).replace('m', 'M')), node.drawn.map((d) => h('p.selectable', { dir: 'auto' }, d.text, h('span.mem-quiet', ` ${seen(d)}`)))) : '';
    const reach = node.reach === 'everywhere' ? 'In every folder' : node.reach === 'folder' ? `In ${(folder && folder.name) || 'its folder'}` : node.reach === 'chat' ? 'In this chat only' : '';
    const learned = node.learned && node.learned.session ? h('button.mem-link', { type: 'button', onclick: () => on.chat(node.learned) }, `${since(node.learned.at) || 'In a chat'}, open the chat`) : null;
    const { groups, similar } = connections(node);
    const standing = node.state ? node.state : '';
    const title = h('h3', { tabindex: '-1' }, dot({ ...node, tone: toneOf(node, model) }), node.gone ? 'Struck' : [kindName(node.kind), standing].filter(Boolean).join(', '));
    clear(host).append(
      h('header', title, h('button.icon-btn.sm', { type: 'button', 'aria-label': 'Close', dataset: { tip: 'Close', keys: 'escape' }, onclick: () => on.close() }, icon('x'))),
      h('div.mem-card-body',
        words,
        node.why ? h('p.mem-why.selectable', { dir: 'auto' }, node.why) : '',
        node.doubtful ? h('div.notice.warn', icon('triangle-alert', 14), h('span', `Worth a look: ${node.doubtful}`)) : '',
        h('div.mem-acts', actions(node, model)),
        h('dl.mem-facts',
          fact('Holds', reach),
          fact('From', isPlace(node) ? '' : [from(node), node.known_by].filter(Boolean).join('\n')),
          fact('Learned', learned),
          fact('Changed', node.updated ? h('span', { dataset: { tip: fullTime(time(node.updated)) } }, since(node.updated)) : ''),
          fact('Used', node.used ? `${node.used} ${node.used === 1 ? 'time' : 'times'}` : ''),
          fact('Seen in', (node.seen_in || []).join('\n')),
          fact('Filed as', isPlace(node) ? '' : node.about || (model.scope === 'brain' ? node.id : ''))),
        drawn,
        earlier,
        groups.map((g) => group(g.title, g.items)),
        similar.length ? group('Similar', similar, 'These share words. Whether they belong together is for you to say.') : ''));
    drawEarlier(node.before);
    host.hidden = false;
    host.scrollTop = 0;
    if (held !== null) ([...host.querySelectorAll('button')].find((b) => b.textContent === held) || title).focus();
    const line = lineOf(model, 'read', { id: node.id });
    if (line && !isPlace(node) && (node.more || model.scope === 'brain')) whole(line).then(({ answer }) => {
      if (mine !== turn || !answer) return;
      if (answer.whole) words.textContent = answer.whole;
      drawEarlier(answer.before);
    });
    return title;
  }
  return {
    show,
    hide() { shown = null; turn += 1; host.hidden = true; clear(host); },
    get node() { return shown; },
  };
}

const toneOf = (node, model) => node.tone || ((model.groups || []).find((g) => g.id === node.group) || {}).tone || node.group;
export { toneOf, since };
