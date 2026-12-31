// What is remembered, as the view works with it: the program's answer
// (`memory_graph`, docs/LIVE.md) with its links looked up, what a search and
// the filters leave, and the plain words for all of it. No DOM in here.

/** The families of the legend. `tone` names a colour in memory.css. */
export const FAMILIES = [
  { id: 'you', label: 'You said it', kinds: ['asked', 'told', 'rule'] },
  { id: 'note', label: 'Notes', kinds: ['note', 'learned', 'research', 'to_self', 'summary'] },
  { id: 'fact', label: 'Facts', kinds: ['fact', 'chat_fact'] },
  { id: 'decision', label: 'Decisions', kinds: ['decision'] },
  { id: 'question', label: 'Questions', kinds: ['question', 'conflict'] },
  { id: 'dead', label: 'What did not work', kinds: ['dead_end', 'failed'] },
  { id: 'way', label: 'What worked', kinds: ['method', 'skill'] },
  { id: 'place', label: 'Files, chats and folders', kinds: ['source', 'chat', 'folder'] },
];
/** In a brain the colour says how an entry stands. */
export const STANDINGS = [
  { id: 'holds', label: 'Holds', tone: 'you' },
  { id: 'under test', label: 'Under test', tone: 'note' },
  { id: 'open', label: 'Open', tone: 'decision' },
  { id: 'refuted', label: 'Refuted', tone: 'dead' },
  { id: 'dormant', label: 'Laid aside', tone: 'place' },
  { id: 'none', label: 'Neither true nor false', tone: 'fact' },
  { id: 'gone', label: 'Struck', tone: 'gone' },
  { id: 'place', label: 'Files and pages', tone: 'place' },
];
const KINDS = {
  asked: 'You asked for it', told: 'You said it', rule: 'You want it kept to', note: 'Note', learned: 'Learned from work', research: 'Research', to_self: 'Note to itself', summary: 'Summary of this chat',
  fact: 'Fact', chat_fact: 'Fact', decision: 'Decision', question: 'Open question', conflict: 'Two sources disagree', dead_end: 'Did not work', failed: 'Did not work', method: 'What worked', skill: 'Skill',
  report: 'What a helper came back with', attempt: 'What was tried', sum: 'Several results in one',
  goal: 'What it is for', source: 'File or page', chat: 'Chat', folder: 'Folder',
};
/** What a link says from the entry it starts at, and from the other end. */
const LINKS = {
  derived: ['Follows from', 'Led to'], mentions: ['Names', 'Named by'], source: ['Rests on', 'Used by'], chat: ['Learned in', 'Learned there'], folder: ['Belongs to', 'In this folder'],
  replaces: ['Replaces', 'Replaced by'], contradicts: ['Contradicts', 'Contradicted by'], linked: ['Linked by you', 'Linked by you'], similar: ['Only similar in words', 'Only similar in words'],
  'rests on': ['Rests on', 'Carries'], supports: ['Supports', 'Supported by'], 'speaks against': ['Speaks against', 'Spoken against by'], 'leads to': ['Leads to', 'Reached from'], 'part of': ['Part of', 'Has the parts'],
};
const familyOf = new Map(FAMILIES.flatMap((f) => f.kinds.map((kind) => [kind, f.id])));
const PLACES = new Set(['source', 'chat', 'folder', 'goal']);

/** A file, a chat or a folder that entries hang on: no entry itself (a brain has entries of the kind "source"). */
export const isPlace = (node) => PLACES.has(node.kind) && !node.reach;
export const kindName = (kind) => KINDS[kind] || `${String(kind || 'entry').charAt(0).toUpperCase()}${String(kind || 'entry').slice(1)}`;
export const linkName = (kind, outward) => (LINKS[kind] ? LINKS[kind][outward ? 0 : 1] : outward ? kind.charAt(0).toUpperCase() + kind.slice(1) : `Is what this ${kind}`);
const last = (text) => String(text).split(/[\\/]/).filter(Boolean).pop() || String(text);

/** The short name that stands beside a node. */
export function nameOf(node, most = 34) {
  const text = !isPlace(node) ? String(node.text || node.about || '').replace(/^#+\s*/, '').replace(/[`*_]/g, '').split('\n')[0] : node.kind === 'source' ? last(node.text) : node.kind === 'chat' ? 'A chat' : String(node.text || '');
  return text.length > most ? `${text.slice(0, most).trimEnd()}…` : text;
}

/** How many are one here: `merged from 3`, or nothing. */
export const mergedFrom = (node) => (node.drawn && node.drawn.length ? `merged from ${node.drawn.length + 1}` : '');

/** The groups of the legend for a part, with the group each node belongs to. */
export const groupsOf = (scope) => (scope === 'brain' ? STANDINGS : FAMILIES.map((f) => ({ ...f, tone: f.id })));
export function groupOf(node, scope) {
  if (scope !== 'brain') return familyOf.get(node.kind) || 'note';
  return node.kind === 'goal' && isPlace(node) ? 'goal' : node.gone ? 'gone' : isPlace(node) ? 'place' : node.state || 'none';
}

/** How far from the goal an entry stands: what holds is near, what is open at the edge, what fell beyond it. */
const RINGS = { goal: 0, holds: 126, none: 152, 'under test': 164, open: 200, dormant: 216, refuted: 236, gone: 262 };

/** The same in the shape of a brain: 0 its core, 1 its rind, more is outside. */
const SHARES = { goal: 0, holds: 0.5, none: 0.6, 'under test': 0.7, open: 0.93, dormant: 0.85, refuted: 1.16, gone: 1.27 };

/** What gathers in one place: a kind of entry, or, where all folders are shown, a folder. */
function islands(answer, scope, nodes) {
  if (scope === 'brain') {
    const wide = Math.max(1, (nodes.length / 26) ** 0.5);
    for (const n of nodes) n.island = 0;
    return { islands: [], shares: Float32Array.from(nodes, (n) => (n.group === 'place' ? 0.62 : (SHARES[n.group] ?? 0.55) + (n.doubtful && SHARES[n.group] < 1 ? 0.03 : 0))), rings: Float32Array.from(nodes, (n) => (n.group === 'place' ? -1 : ((RINGS[n.group] || 0) + (n.doubtful && n.group !== 'refuted' ? 34 : 0)) * wide)) };
  }
  const out = [];
  const place = new Map();
  const put = (n, key, label, tone) => {
    if (!place.has(key)) place.set(key, out.push({ label, tone, count: 0 }) - 1);
    out[place.get(key)].count += 1;
    n.island = place.get(key);
  };
  const names = new Map((answer.folders || []).map((f) => [f.key, f.name]));
  if (scope !== 'all') {
    for (const n of nodes) put(n, n.group, FAMILIES.find((f) => f.id === n.group).label, n.group);
    return { islands: out, rings: null };
  }
  for (const n of nodes) if (!isPlace(n)) put(n, n.reach === 'everywhere' ? '' : n.folder, n.reach === 'everywhere' ? 'Everywhere' : names.get(n.folder) || 'A folder', '');
  // A file or a chat stands with what hangs on it.
  for (const n of nodes) if (n.island === undefined) {
    const friend = n.links.map((l) => (l.from === n ? l.to : l.from)).find((o) => o.island !== undefined);
    if (friend) n.island = friend.island;
    else put(n, 'else', '', '');
  }
  return { islands: out, rings: null };
}

/** The answer with everything looked up once. */
export function modelOf(answer) {
  const scope = answer.scope || 'folder';
  const goal = scope === 'brain' && answer.brain ? [{ id: 'goal', kind: 'goal', text: answer.brain.goal || answer.brain.name }] : [];
  // What stands in another entry is told on that one's card.
  const nodes = [...goal, ...(answer.nodes || []).filter((n) => !n.into)].map((node, at) => ({ ...node, kind: scope === 'brain' && node.kind === 'summary' ? 'sum' : node.kind, at, group: groupOf(node, scope), links: [], can: node.can || [] }));
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const links = [];
  for (const link of answer.links || []) {
    const from = byId.get(link.from);
    const to = byId.get(link.to);
    if (!from || !to || from === to) continue;
    const one = { ...link, from, to, loose: link.kind === 'similar' };
    links.push(one);
    from.links.push(one);
    to.links.push(one);
  }
  for (const n of nodes) {
    const firm = n.links.reduce((sum, l) => sum + (l.loose ? 0 : 1), 0);
    n.size = n.group === 'goal' ? 2.7 : isPlace(n) ? 1 + Math.min(1.6, Math.sqrt(firm) * 0.16) : 1 + Math.min(1.9, Math.sqrt(firm) * 0.28 + Math.sqrt(n.used || 0) * 0.13);
    n.tone = n.group === 'goal' ? 'goal' : undefined;
    n.words = `${n.text || ''} ${(n.drawn || []).map((d) => d.text).join(' ')} ${n.about || ''} ${kindName(n.kind)}`.toLowerCase();
  }
  return { ...answer, scope, nodes, links, byId, ...islands(answer, scope, nodes), groups: groupsOf(scope).map((g) => ({ ...g, count: nodes.filter((n) => n.group === g.id).length })).filter((g) => g.count) };
}

const DAY = 86400000;
export const AGES = [{ value: 0, label: 'Any time' }, { value: 1, label: 'Today' }, { value: 7, label: 'Last 7 days' }, { value: 30, label: 'Last 30 days' }, { value: 365, label: 'Last year' }];

/**
 * Which nodes a search and the filters leave: a Set, or null for all of them.
 * filter: { query, groups: Set of those left out, reach, folder, days, doubtful }
 */
export function found(model, { query = '', off = new Set(), reach = '', folder = '', days = 0, doubtful = false } = {}, now = Date.now()) {
  const wanted = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!wanted.length && !off.size && !reach && !folder && !days && !doubtful) return null;
  const since = days ? now - days * DAY : 0;
  const strict = !!(wanted.length || reach || folder || days || doubtful);
  return new Set(model.nodes.filter((n) => {
    if (off.has(n.group)) return false;
    if (!strict) return true;
    if (isPlace(n) && !wanted.length) return false;
    if (reach && n.reach !== reach) return false;
    if (folder && n.folder !== folder) return false;
    if (doubtful && !n.doubtful) return false;
    if (since && !(Date.parse(n.updated || n.created || '') >= since)) return false;
    return wanted.every((w) => n.words.includes(w));
  }));
}

/** What a node hangs together with, by what the links say; guesses stand apart. */
export function connections(node) {
  const groups = new Map();
  const similar = [];
  for (const link of node.links) {
    const outward = link.from === node;
    const other = outward ? link.to : link.from;
    if (link.loose) {
      similar.push({ node: other, why: link.why });
      continue;
    }
    const title = linkName(link.kind, outward);
    if (!groups.has(title)) groups.set(title, []);
    groups.get(title).push({ node: other, why: link.why, link, outward });
  }
  return { groups: [...groups].map(([title, items]) => ({ title, items })).sort((a, b) => a.items.length - b.items.length), similar };
}

/** A link that no longer carries: what it rests on fell or is doubtful. */
export const isBroken = (link) => link.kind === 'rests on' && (link.to.state === 'refuted' || !!link.to.doubtful);

/** The nodes within `steps` links of one, itself included. */
export function near(node, steps = 1, loose = false) {
  const out = new Set([node]);
  let edge = [node];
  for (let i = 0; i < steps; i += 1) {
    const next = [];
    for (const n of edge) for (const l of n.links) {
      const other = l.from === n ? l.to : l.from;
      if ((l.loose && !loose) || out.has(other)) continue;
      out.add(other);
      next.push(other);
    }
    edge = next;
  }
  return out;
}

/** A command of `do` with its blanks filled in. */
export function lineOf(model, act, { id = '', to = '', words = '' } = {}) {
  const template = (model.do || {})[act];
  if (!template) return null;
  const flat = String(words).replace(/\s+/g, ' ').trim();
  // At once: words of the person may themselves hold a {to}.
  return template.replace(/\{(id|to|words)\}/g, (_, key) => ({ id, to, words: flat })[key]).trim();
}
