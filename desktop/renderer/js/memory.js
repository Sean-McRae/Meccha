// The view "Memory": what Meccha keeps for good, what only this chat knows,
// and the brain of each long piece of work, all in the same picture. It lies
// over the chat, which goes on beneath it.
import { state, currentChat, setPref } from './state.js';
import { on } from './bus.js';
import { action, runAction } from './actions.js';
import { h, clear } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { openDialog } from './ui/dialog.js';
import { menuIsOpen, showMenu } from './ui/menu.js';
import { toast } from './ui/toast.js';
import { say } from './ui/say.js';
import { focusHome } from './ui/focus.js';
import { segmented } from './settings/kit.js';
import { goToId } from './chat-actions.js';
import { page } from './chat/transcript.js';
import { foxMark } from './brand.js';
import { AGES, found, lineOf, modelOf, nameOf } from './memory/model.js';
import { stage } from './memory/stage.js';
import { card } from './memory/card.js';
import { freshOf, freshView } from './memory/fresh.js';
import { list } from './memory/list.js';
import { act as run, brains as readBrains, leave, read, sort } from './memory/talk.js';
import { installClearMemory } from './memory/clear.js';

const LAYOUTS = [{ value: 'brain', label: 'Brain' }, { value: 'space', label: '3D' }, { value: 'flat', label: 'Flat' }, { value: 'sphere', label: 'Sphere' }, { value: 'radial', label: 'Rings' }];
const SCOPES = [{ value: 'long', label: 'Long-term' }, { value: 'chat', label: 'This chat' }, { value: 'brain', label: 'Brains' }];

let view = null;

export const memoryIsOpen = () => !!view;

function build(first) {
  let scope = first.scope || 'long';
  let everyFolder = false;
  let brain = first.brain || null; // which one is looked at
  let known = []; // the brains there are
  let model = null;
  let left = null;
  let shape = (state.prefs.memoryView || {}).shape || 'graph'; // graph | list
  let picking = null; // { node, act } while the other end of a link is chosen
  let turn = 0;
  let gone = false;
  let glance = false; // what is new since yesterday stands in the card's place
  const glances = (on) => { glance = on; cardHost.classList.toggle('glance', on); cardHost.setAttribute('aria-label', on ? 'New since yesterday' : 'The chosen entry'); };
  const filter = { query: '', off: new Set(), reach: '', folder: '', days: 0, doubtful: false };
  const before = document.activeElement;

  // ── The frame ──
  const search = h('input.field', { type: 'search', spellcheck: 'false', placeholder: 'Search', 'aria-label': 'Search the memory', oninput: () => { filter.query = search.value; sift(); if (left && left.size && filter.query.trim() && !the.node) pic.fit(); } });
  const legend = h('div.mem-legend', { role: 'group', 'aria-label': 'Show and hide by kind' });
  const filters = h('div.mem-filters');
  const which = h('div.mem-which');
  const pic = stage({ onpick, label: 'What is remembered, as a picture. The list shows the same.' });
  const table = list({ open: (n) => (picking ? finishPick(n) : choose(n)), many: doMany });
  const notice = h('div.mem-pick.hidden', { role: 'status' });
  const empty = h('div.mem-empty.hidden');
  const grows = h('p.mem-grows.hidden');
  const cardHost = h('aside.mem-card', { 'aria-label': 'The chosen entry', hidden: true });
  const about = h('p.mem-count.tnum', { role: 'status' });
  const wipe = h('button.btn.sm.quiet.mem-clear', { type: 'button', 'aria-haspopup': 'dialog', onclick: () => runAction('memory.clear', onlyNotes() ? { kinds: ['notes'], here: !everyFolder } : undefined) });
  const side = h('div.mem-side', h('div.mem-search', icon('search', 14), search), which, legend, filters, about,
    wipe);
  const tools = h('div.mem-tools',
    h('button.icon-btn', { type: 'button', 'aria-label': 'Nearer', dataset: { tip: 'Nearer', keys: '+' }, onclick: () => pic.zoom(1.35) }, icon('plus')),
    h('button.icon-btn', { type: 'button', 'aria-label': 'Farther', dataset: { tip: 'Farther', keys: '-' }, onclick: () => pic.zoom(1 / 1.35) }, icon('minus')),
    h('button.icon-btn', { type: 'button', 'aria-label': 'Everything in sight', dataset: { tip: 'Everything in sight', keys: '0' }, onclick: () => { choose(null); pic.fit(); } }, icon('maximize-2')));
  const turning = h('button.icon-btn', { type: 'button', 'aria-pressed': 'true', 'aria-label': 'Turn slowly', dataset: { tip: 'Turn slowly' }, onclick: () => { pic.turn(!pic.turning); turning.setAttribute('aria-pressed', String(pic.turning)); } }, icon('rotate-cw'));
  tools.append(turning);
  const layouts = segmented({ label: 'How it stands', options: LAYOUTS, value: 'brain', onchange: (to) => { pic.arrange(to); turning.hidden = to === 'flat' || to === 'radial'; turning.setAttribute('aria-pressed', String(pic.turning)); setPref('memoryView', { shape, layout: to }); } });
  const forms = segmented({ label: 'Picture or list', options: [{ value: 'graph', label: 'Picture' }, { value: 'list', label: 'List' }], value: shape, onchange: (to) => { shape = to; setPref('memoryView', { shape, layout: pic.layout }); reshape(); } });
  const scopes = segmented({ label: 'Which memory', options: SCOPES, value: scope, onchange: (to) => { scope = to; choose(null); reset(); load(); } });
  const add = h('button.btn.sm', { type: 'button', onclick: () => remember() }, icon('plus', 14), 'Add');
  const el = h('section', { id: 'memory-view', role: 'region', 'aria-label': 'Memory' },
    h('header.mem-top.drag', h('h2', 'Memory'), scopes, h('div.mem-gap'), forms, add, h('button.icon-btn', { type: 'button', 'aria-label': 'Close the memory', dataset: { tip: 'Back to the chat', keys: 'escape' }, onclick: () => close() }, icon('x'))),
    h('div.mem-body', side, h('div.mem-main', pic.el, table.el, h('div.mem-bottom', layouts, tools), grows, notice, empty), cardHost));
  const the = card(cardHost, {
    model: () => model, go: (n) => choose(n, true), close: () => { choose(null); (shape === 'graph' ? pic.el : search).focus(); }, chat: openChat,
    act: (name, node) => perform(name, node), change, state: (node, to) => stand(node, to), link: (node) => pick('link', node), join: (node) => pick('join', node), same: (node) => pick('same', node),
    unlink: (item) => unlink(item),
    canUnlink: ({ link }) => !!link && (link.kind === 'linked' || model.scope === 'brain') && !!(model.do || {}).unlink,
  });

  // ── What is shown ──
  function reset() {
    Object.assign(filter, { query: '', off: new Set(), reach: '', folder: '', days: 0, doubtful: false });
    search.value = '';
  }
  async function load({ keep = false, choose: next = null } = {}) {
    turn += 1;
    const mine = turn;
    if (!keep) { model = null; the.hide(); el.classList.add('loading'); }
    if (scope === 'brain') {
      const res = await readBrains();
      if (gone || mine !== turn) return;
      if (res.error) return trouble(res.error);
      known = res.answer.brains || [];
      if (!brain || !known.some((b) => b.id === brain)) brain = res.answer.open || (known[0] || {}).id || null;
      if (!brain) { el.classList.remove('loading'); model = modelOf({ scope: 'brain', nodes: [], links: [] }); return draw(false); }
    }
    const res = await read(scope === 'long' ? (everyFolder ? 'all' : 'folder') : scope, brain);
    if (gone || mine !== turn) return undefined;
    el.classList.remove('loading');
    if (res.error) return trouble(res.error);
    const chosen = next || (the.node && the.node.id);
    const same = keep && !!model;
    model = modelOf(res.answer);
    draw(same);
    const node = chosen && model.byId.get(chosen);
    if (node && !glance) choose(node, !!next);
    else if (the.node) choose(null);
    if (glance) look();
    return undefined;
  }
  function draw(keep) {
    drawSide();
    empty.classList.toggle('hidden', !!model.nodes.length);
    el.classList.toggle('bare', !model.nodes.length);
    if (!model.nodes.length) clear(empty).append(...inviting());
    const own = model.nodes.filter((n) => n.reach).length;
    grows.classList.toggle('hidden', scope !== 'long' || !own || own > 12);
    grows.textContent = 'This grows by itself: with what you ask Meccha to remember, and with what it learns while it works.';
    pic.show(model, { keep });
    const wants = (state.prefs.memoryView || {}).layout;
    if (!keep && wants && wants !== pic.layout && LAYOUTS.some((l) => l.value === wants)) { layouts.set(wants); pic.arrange(wants); }
    turning.hidden = pic.layout === 'flat' || pic.layout === 'radial';
    sift();
    reshape();
  }
  function trouble(text) {
    empty.classList.remove('hidden');
    clear(empty).append(h('p', { role: 'alert' }, text), h('button.btn', { type: 'button', onclick: () => load() }, 'Try again'));
    el.classList.remove('loading');
  }
  function reshape() {
    el.dataset.shape = shape;
    pic.pause(shape !== 'graph' || document.hidden);
    if (shape === 'list' && model) table.show(model, left);
  }
  function sift() {
    if (!model) return;
    left = found(model, filter);
    pic.leave(left);
    if (shape === 'list') table.show(model, left);
    tell();
  }
  function tell() {
    clear(wipe).append(icon('trash-2', 14), onlyNotes() ? 'Clear notes' : 'Clear memory');
    const entries = (nodes) => [...nodes].filter((n) => n.reach).length;
    const all = entries(model.nodes);
    const links = model.links.filter((l) => !l.loose).length;
    about.textContent = left ? `${entries(left)} of ${all}` : `${all} ${all === 1 ? 'entry' : 'entries'}, ${links} ${links === 1 ? 'link' : 'links'}`;
  }

  // ── The side ──
  /** The legend leaves nothing but the notes. */
  const onlyNotes = () => scope === 'long' && !!model && model.groups.some((g) => g.id === 'note') && model.groups.every((g) => (g.id === 'note') !== filter.off.has(g.id));
  const chip = (label, run2, on2) => h('button.chip', { type: 'button', 'aria-haspopup': 'menu', class: on2 ? 'on' : '', onclick: run2 }, h('span', label), icon('chevron-down', 14));
  function drawSide() {
    clear(legend).append(...model.groups.map((g) => {
      const b = h('button.mem-key', { type: 'button', 'aria-pressed': 'true', dataset: { tip: 'Click to hide or show, double-click for only these' }, onclick: () => { if (filter.off.has(g.id)) filter.off.delete(g.id); else filter.off.add(g.id); keys(); sift(); }, ondblclick: () => { const only = model.groups.every((o) => o.id === g.id || filter.off.has(o.id)); filter.off = new Set(only ? [] : model.groups.filter((o) => o.id !== g.id).map((o) => o.id)); keys(); sift(); } },
        h('span.mem-dot', { style: { '--dot': `var(--mem-${g.tone})` }, class: g.id === 'gone' ? 'gone' : '' }), h('span', g.label), h('span.mem-n.tnum', String(g.count)));
      b.dataset.group = g.id;
      return b;
    }));
    keys();
    drawFilters();
    clear(which);
    if (scope === 'long') which.append(segmented({ label: 'How far', options: [{ value: false, label: 'This folder' }, { value: true, label: 'All folders' }], value: everyFolder, onchange: (to) => { everyFolder = to; reset(); load(); } }));
    if (scope === 'brain' && known.length && model.nodes.length > 2) legend.append(h('p.mem-quiet.mem-how', 'Near the goal stands what holds, at the edge what is open. A ring means doubt.'));
    if (scope === 'brain' && known.length) {
      const b = known.find((k) => k.id === brain) || known[0];
      which.append(chip(b.name, (ev) => showMenu(ev.currentTarget, known.map((k) => ({ label: k.name, detail: [`${k.entries} entries`, k.ends ? `${k.ends} open` : '', k.doubtful ? `${k.doubtful} doubtful` : '', k.closed ? 'closed' : k.open ? 'this chat works with it' : ''].filter(Boolean).join(', '), checked: k.id === brain, run: () => { brain = k.id; choose(null); reset(); load(); } })), { width: 300, label: 'Brains' })));
      if (b.goal && b.goal !== b.name) which.append(h('p.mem-quiet.selectable', { dir: 'auto' }, b.goal));
      if (!b.open && model.do && currentChat()) which.append(h('button.btn.sm', { type: 'button', onclick: () => run(lineOf(model, 'open'), { after: again }) }, 'Work with it in this chat'));
      if ((model.do || {}).here) {
        const tip = b.stays ? 'Other folders find what it learned again, without codes and passwords' : 'No other folder finds it or is offered it';
        which.append(h('button.btn.sm', { type: 'button', dataset: { tip }, onclick: () => run(lineOf(model, b.stays ? 'everywhere' : 'here'), { after: again }) }, b.stays ? 'Let other folders find it' : 'Keep it in its folder'));
      }
    }
    add.hidden = scope === 'chat' || (scope === 'brain' && !known.length);
  }
  function keys() {
    for (const b of legend.querySelectorAll('.mem-key')) b.setAttribute('aria-pressed', String(!filter.off.has(b.dataset.group)));
  }
  function drawFilters() {
    clear(filters);
    const age = AGES.find((a) => a.value === filter.days);
    const menu = (items) => (ev) => showMenu(ev.currentTarget, items);
    const set = (fields) => () => { Object.assign(filter, fields); drawFilters(); sift(); };
    if (scope === 'long') {
      const reaches = [['', 'Any reach'], ['everywhere', 'Everywhere'], ['folder', 'One folder']];
      filters.append(chip(reaches.find((r) => r[0] === filter.reach)[1], menu(reaches.map(([value, label]) => ({ label, checked: value === filter.reach, run: set({ reach: value }) }))), !!filter.reach));
      if (everyFolder && (model.folders || []).length > 1) {
        const f = model.folders.find((x) => x.key === filter.folder);
        filters.append(chip(f ? f.name : 'Any folder', (ev) => showMenu(ev.currentTarget, [{ label: 'Any folder', checked: !f, run: set({ folder: '' }) }, ...model.folders.map((x) => ({ label: x.name, detail: x.path, checked: x === f, run: set({ folder: x.key }) }))], { search: 'Find a folder', width: 280 }), !!f));
      }
    }
    filters.append(chip(age.label, menu(AGES.map((a) => ({ label: a.label, checked: a === age, run: set({ days: a.value }) }))), !!filter.days));
    const doubtful = model.nodes.filter((n) => n.doubtful).length;
    if (doubtful) filters.append(h('button.chip', { type: 'button', 'aria-pressed': String(filter.doubtful), class: filter.doubtful ? 'on' : '', onclick: () => set({ doubtful: !filter.doubtful })() }, icon('triangle-alert', 14), h('span', `${doubtful} worth a look`)));
    const fresh = freshOf(model).length;
    if (fresh) filters.append(h('button.chip.mem-new', { type: 'button', dataset: { tip: 'What Meccha kept by itself' }, onclick: look }, icon('history', 14), h('span', `${fresh} new since yesterday`)));
    if (scope === 'long' && !everyFolder && model.nodes.some((n) => n.reach === 'folder' && n.trust === 'person')) filters.append(h('button.chip', { type: 'button', dataset: { tip: 'Meccha looks for what you said about yourself that holds only here. Nothing moves without your yes.' }, onclick: offer }, icon('globe', 14), h('span', 'What is about me?')));
  }

  // ── Choosing ──
  function onpick(node) {
    if (picking) return node ? finishPick(node) : undefined;
    return choose(node);
  }
  /** What came by itself since yesterday, in the place of the card. */
  function look() {
    const opens = !glance;
    if (the.node) choose(null);
    glances(true);
    const folder = (n) => (n.reach === 'everywhere' ? 'everywhere' : ((model.folders || []).find((f) => f.key === n.folder) || {}).name || '');
    freshView(cardHost, freshOf(model), { go: (n) => choose(n, true), change, act: (name, n) => perform(name, n), where: folder, close: () => { choose(null); filters.querySelector('.mem-new')?.focus(); } });
    // The picture steps into the room that is left.
    if (opens) requestAnimationFrame(() => requestAnimationFrame(() => pic.fit()));
  }
  function choose(node, look = false) {
    glances(false);
    pic.choose(node, look);
    table.choose(node);
    if (!node) return the.hide();
    const title = the.show(node);
    if (look || shape === 'list') title.focus({ preventScroll: true });
    say(nameOf(node, 120));
    return undefined;
  }
  function pick(act, node) {
    picking = { act, node };
    notice.classList.remove('hidden');
    clear(notice).append(h('span', `${act === 'link' ? 'Link' : 'Merge'} “${nameOf(node, 40)}” with… Choose the other one.`), h('button.btn.sm.quiet', { type: 'button', onclick: endPick }, 'Cancel'));
    search.focus();
  }
  function endPick() { picking = null; notice.classList.add('hidden'); }
  function finishPick(other) {
    const { act, node } = picking;
    if (other === node || !other.can.includes('link')) return toast(other === node ? 'That is the same one. Choose another.' : 'This one cannot be chosen. Choose an entry.');
    endPick();
    if (act === 'same') return perform('same', node, { to: other.id });
    if (act === 'join') return write({ title: 'Make one of the two', value: `${node.text}\n${other.text}`, confirm: 'Merge', save: (words) => perform('join', node, { to: other.id, words }) });
    if (scope !== 'brain') return perform('link', node, { to: other.id });
    return linkInBrain(node, other);
  }
  function linkInBrain(node, other) {
    const ways = model.ways || ['rests on', 'supports', 'speaks against'];
    const way = h('select.field', { 'aria-label': 'How they hang together' }, ways.map((w) => h('option', { value: w }, w.charAt(0).toUpperCase() + w.slice(1))));
    const why = h('input.field', { type: 'text', placeholder: 'Why (may stay empty)', 'aria-label': 'Why' });
    openDialog({ title: 'How do they hang together?', body: h('div.mem-form', h('p.selectable', { dir: 'auto' }, nameOf(node, 140)), way, h('p.selectable', { dir: 'auto' }, nameOf(other, 140)), why), actions: [{ label: 'Cancel' }, { label: 'Link', kind: 'primary', run: () => { perform('link', node, { to: other.id, words: why.value.trim() ? `${way.value}: ${why.value}` : way.value }); } }] });
    return undefined;
  }

  // ── Doing ──
  const again = (done = {}) => { if (!gone) load({ keep: true, choose: null, done }); };
  async function perform(name, node, rest = {}) {
    const line = lineOf(model, name, { id: node.id, ...rest });
    if (!line) return undefined;
    // In place of what goes, its neighbour in the list keeps the focus.
    if (name === 'forget' && scope !== 'brain' && !glance) choose(null);
    const res = await run(line, { after: again });
    if (!res.ok) again();
    return res;
  }
  async function doMany(name, nodes) {
    const line = lineOf(model, name, { id: nodes.map((n) => n.id).join(' ') });
    if (line) { choose(null); await run(line, { after: again }); }
  }
  const unlink = ({ node: other, link, outward }) => {
    const [from, to] = outward ? [the.node, other] : [other, the.node];
    perform('unlink', from, { to: to.id, words: link.kind });
  };
  function write({ title, value = '', confirm = 'Save', save, extra = null, hint = '' }) {
    const field = h('textarea.field', { rows: 5, dir: 'auto', 'aria-label': title, placeholder: hint });
    field.value = value;
    const done = () => { const words = field.value.trim(); if (!words) { field.focus(); return false; } if (words !== value || confirm === 'Merge') save(words); return true; };
    const dialog = openDialog({ title, body: h('div.mem-form', field, extra), actions: [{ label: 'Cancel' }, { label: confirm, kind: 'primary', run: done }] });
    field.addEventListener('keydown', (ev) => {
      if (ev.key !== 'Enter' || !(ev.ctrlKey || ev.metaKey)) return;
      // Or the same press goes on to the button that gets the focus back.
      ev.preventDefault();
      if (done()) dialog.closeWith();
    });
    field.focus();
    field.setSelectionRange(field.value.length, field.value.length);
  }
  async function change(node) {
    const { whole } = await import('./memory/talk.js');
    const all = node.more ? (await whole(lineOf(model, 'read', { id: node.id }))).answer : null;
    if (!gone) write({ title: 'Change what is remembered', value: (all && all.whole) || node.text, save: (words) => perform('change', node, { words }) });
  }
  const stand = (node, standing) => (standing === 'refuted'
    ? write({ title: 'What refutes it?', hint: 'What rests on it becomes doubtful', confirm: 'Refute', save: (words) => perform('state', node, { words: `refuted: ${words}` }) })
    : perform('state', node, { words: standing }));
  function remember(words = '') {
    if (scope === 'brain') return write({ title: 'Put something into this brain', value: words, confirm: 'Add', hint: 'An idea, a result, a place, something that must hold', save: async (text) => { const res = await perform('add', { id: '' }, { words: text }); if (res.ids[0]) load({ keep: true, choose: res.ids[0] }); } });
    let reach = '';
    const extra = h('div.mem-reach', segmented({ label: 'Where it holds', options: [{ value: '', label: 'Let Meccha decide' }, { value: 'everywhere', label: 'Everywhere' }, { value: 'folder', label: 'This folder' }], value: reach, onchange: (to) => { reach = to; } }), h('p.mem-quiet', 'It is kept at once. What is about you moves to everywhere by itself and says so.'));
    return write({ title: 'Remember something', value: words, confirm: 'Remember', hint: 'Answer in short sentences', extra, save: (text) => perform('add', { id: '' }, { words: `${reach} ${text}` }) });
  }
  async function offer() {
    const chipEl = document.activeElement;
    say('Looking through what you said');
    toast('Looking through what you said');
    const { answer, said, error } = await sort();
    if (gone) return;
    if (!answer) { toast(error || said, { tone: error ? 'error' : '' }); return; }
    const nodes = answer.ids.map((id) => model.byId.get(id)).filter(Boolean);
    const boxes = nodes.map((n) => { const box = h('input', { type: 'checkbox' }); box.checked = true; return h('label.mem-offer', box, h('span', { dir: 'auto' }, nameOf(n, 200))); });
    chipEl?.focus?.();
    openDialog({ title: 'These are about you', body: [h('p', 'They hold only in this folder so far. Should they hold in every folder?'), h('div', boxes)], actions: [{ label: 'Leave them' }, { label: 'Everywhere', kind: 'primary', run: () => { const chosen = nodes.filter((_, i) => boxes[i].firstChild.checked); if (chosen.length) doMany('everywhere', chosen); } }] });
  }
  async function openChat(learned) {
    const ok = await goToId(learned.session);
    if (!ok) return;
    close(false);
    const at = Date.parse(learned.at || '');
    if (!Number.isFinite(at)) return;
    // The last message that was there when it was written down. A long chat is read first.
    for (let i = 0; i < 40 && !(page.chat() === (currentChat() || {}).id && page.views().length); i += 1) await new Promise((r) => { setTimeout(r, 50); });
    const place = [...page.views()].reverse().find((v) => v.msg.at && v.msg.at <= at + 1000);
    if (!place) return;
    page.fill(place);
    page.hold(true);
    place.el.scrollIntoView({ block: 'start' });
    place.el.classList.add('mem-place');
    setTimeout(() => { place.el.classList.remove('mem-place'); page.hold(false); }, 2200);
  }

  // ── Nothing there yet ──
  function inviting() {
    if (scope === 'chat') return [h('p', currentChat() ? 'This chat has nothing of its own to remember yet. What you want kept to while it lasts appears here.' : 'Open a chat first: this is what one chat knows.')];
    if (scope === 'brain') return [h('h3', 'No work has a brain yet'), h('p', 'For long work, such as research, an invention or a game, Meccha keeps a web of ideas, tries and results: what rests on what, and what fell. It begins one by itself for a mission, or when you ask for it.')];
    return [foxMark(44), h('h3', 'Tell Meccha something worth keeping'), h('p', 'What you say here is there in every chat from now on. What Meccha learns while it works joins it, and you can change or forget all of it.'),
      h('div.mem-tries', ['Answer in short sentences', 'I use metric units', 'Run the tests before you say it works'].map((t) => h('button.btn.sm', { type: 'button', onclick: () => remember(t) }, t))),
      h('button.btn.primary', { type: 'button', onclick: () => remember() }, 'Remember something')];
  }

  // ── The life of it ──
  const under = document.getElementById('main');
  const covered = [...under.children];
  const hidden = () => pic.pause(document.hidden || shape !== 'graph');
  const onkey = (ev) => {
    if (ev.key !== 'Escape' || ev.defaultPrevented || ev.isComposing || menuIsOpen() || document.querySelector('dialog[open]')) return;
    ev.preventDefault();
    ev.stopPropagation();
    if (picking) endPick();
    else if (document.activeElement === search && search.value) { search.value = ''; filter.query = ''; sift(); } else if (the.node || glance) { choose(null); (shape === 'graph' ? pic.el : search).focus(); } else close();
  };
  const chatNow = () => (currentChat() || {}).id || null;
  let chat = chatNow();
  let rev = null;
  const off = [
    on('theme', () => pic.recolor()),
    on('chat', () => { if (chatNow() === chat) return; chat = chatNow(); close(false); }),
    on('workspace', () => load()),
    on('finished', ({ chatId }) => chatId === chat && again()),
    on('memory-cleared', () => { if (picking) endPick(); choose(null); brain = null; rev = null; reset(); load(); }),
    on('live', (id) => {
      // The agent put something into the brain on screen: it appears.
      const live = id === chat && (currentChat().live || {}).brain;
      if (scope !== 'brain' || !live || live.id !== brain || live.rev === rev) return;
      const first2 = rev === null;
      rev = live.rev;
      if (!first2 || (model && model.brain && model.brain.rev !== rev)) again();
    }),
  ];
  function close(back = true) {
    if (gone) return;
    gone = true;
    view = null;
    off.forEach((f) => f());
    document.removeEventListener('keydown', onkey, true);
    document.removeEventListener('visibilitychange', hidden);
    for (const c of covered) c.inert = false;
    pic.end();
    el.remove();
    leave();
    if (back) { if (before && before.isConnected && before !== document.body) before.focus({ preventScroll: true }); else focusHome(); }
  }
  for (const c of covered) c.inert = true;
  under.append(el);
  document.addEventListener('keydown', onkey, true);
  document.addEventListener('visibilitychange', hidden);
  search.focus({ preventScroll: true });
  load({ choose: first.id });
  return {
    close, pic, get model() { return model; }, get left() { return left; }, get node() { return the.node; }, choose,
    go(next = {}) { if (next.scope && next.scope !== scope || next.brain && next.brain !== brain) { scope = next.scope || 'brain'; brain = next.brain || brain; scopes.set(scope); reset(); load({ choose: next.id }); } else if (next.id && model) choose(model.byId.get(next.id) || null, true); },
  };
}

/** openMemory({ scope: 'long' | 'chat' | 'brain', brain: id, id: entry }) */
export function openMemory(options = {}) {
  if (view) view.go(options);
  else view = build(options);
  return view;
}

export function installMemory() {
  installClearMemory();
  action({ id: 'memory.open', title: 'Memory', group: 'View', icon: 'brain', keys: 'mod+shift+g', run: (options) => { if (view && !options) view.close(); else openMemory(options || {}); } });
}
