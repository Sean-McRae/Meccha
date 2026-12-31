'use strict';

// A stand-in for what `/memory graph` answers: as many entries as asked for,
// always the same ones. For tests and pictures; nobody's real memory.

const DO = Object.fromEntries(Object.entries({ read: 'read {id}', change: 'change {id} {words}', forget: 'forget {id}', everywhere: 'reach {id} everywhere', folder: 'reach {id} folder', link: 'link {id} {to}', unlink: 'unlink {id} {to}', join: 'join {id} {to} {words}', keep: 'keep {id}', add: 'add {words}', undo: 'undo' }).map(([k, v]) => [k, `/memory ${v}`]));
const FEW = [
  ['asked', 'Answer in short sentences, without lists for two points', 'everywhere'],
  ['told', 'Works on a laptop with a small screen', 'everywhere', 'computer.screen'],
  ['asked', 'Run the date tests with a time zone west of Greenwich', 'folder'],
  ['note', 'The importer reads dates as they stand in the file; the API wants them in UTC', 'folder', 'notes/dates.md'],
  ['decision', 'Dates leave the importer in UTC', 'folder', '0004'],
];
const SUBJECTS = ['the importer', 'the booking page', 'the refund rules', 'the nightly job', 'the map', 'the seat plan', 'the payment API', 'the image worker', 'the sign-in', 'the search', 'the harbour list', 'the price table'];
const SAYS = {
  asked: ['Always show {s} in both languages', 'Ask before you change {s}', 'Write the tests of {s} first'],
  told: ['Knows {s} well and wants no introduction', 'Likes the numbers of {s} rounded to one place'],
  note: ['How {s} reads its files, and what it skips', '{s} keeps its state in one file per day', 'What happens when {s} is stopped half way'],
  learned: ['{s} needs the server to run before its tests', 'A failing check of {s} was the clock, not the code'],
  fact: ['{s} answers in 180 ms', '{s} holds 40,000 rows', '{s} runs on the second server'],
  decision: ['{s} stays one program', 'No cache in front of {s}'],
  question: ['Which time zone does {s} use for ships?', 'Who may change {s} at night?'],
  dead_end: ['Caching all of {s}: memory ran out', 'Reading {s} with the system locale'],
  method: ['Make {s} finish before six'],
};
const KINDS = ['note', 'note', 'note', 'fact', 'fact', 'fact', 'asked', 'told', 'learned', 'decision', 'question', 'dead_end', 'method'];
const DAY = 86400000;
const START = Date.parse('2026-12-31T09:00:00Z');
const pick = (list, n) => list[n % list.length];
const dice = (n) => { const x = Math.sin(n * 91.7 + 13.1) * 43758.5; return x - Math.floor(x); };

function graph(count) {
  const at = (days) => new Date(START - days * DAY).toISOString();
  const nodes = [];
  const links = [];
  const of = new Map();
  const can = (kind) => [...(['asked', 'told', 'fact', 'note', 'learned'].includes(kind) ? ['change', 'move'] : []), 'forget', 'link'];
  for (let i = 0; i < count; i += 1) {
    const few = FEW[i];
    const kind = few ? few[0] : pick(KINDS, Math.floor(dice(i) * 997));
    const subject = pick(SUBJECTS, Math.floor(dice(i + 0.5) * SUBJECTS.length));
    const said = few ? few[1] : pick(SAYS[kind], i).replace('{s}', subject) + (i > 200 ? ` (${i})` : '');
    nodes.push({
      id: `n${String(i).padStart(5, '0')}`, kind, text: said.charAt(0).toUpperCase() + said.slice(1), about: few ? few[3] || '' : kind === 'note' ? `notes/${i}.md` : '',
      reach: few ? few[2] : dice(i + 7) < 0.15 ? 'everywhere' : 'folder', folder: 'f1', trust: ['asked', 'told'].includes(kind) ? 'person' : dice(i + 3) < 0.06 ? 'outside' : 'own',
      created: at(3 + dice(i) * 300), updated: at(dice(i + 1) * 120), used: Math.floor(dice(i + 2) ** 4 * 40), doubtful: dice(i + 9) < 0.05 ? 'its source changed since' : undefined, can: can(kind),
      learned: { session: `chat-${Math.floor(dice(i + 4) * Math.max(2, count / 12))}`, at: at(3 + dice(i) * 300) },
    });
    if (few ? i === 4 : i > 5 && dice(i + 11) < 0.72) links.push({ from: nodes[i].id, to: nodes[few ? 3 : (dice(i + 14) < 0.85 && of.get(subject)?.[Math.floor(dice(i + 12) ** 2 * of.get(subject).length)]) || Math.floor(dice(i + 12) * i)].id, kind: pick(['derived', 'mentions', 'mentions', 'linked', 'replaces'], few ? 0 : Math.floor(dice(i + 13) * 5)), why: 'was derived from it' });
    if (!few) of.set(subject, [...(of.get(subject) || []), i]);
    if (!few && dice(i + 21) < 0.3) links.push({ from: nodes[i].id, to: nodes[Math.floor(dice(i + 22) * i)].id, kind: 'similar', why: `only similar in words: ${subject}` });
  }
  const places = Math.floor(count / 25);
  for (let p = 0; p < places; p += 1) {
    const id = `source:${p}`;
    nodes.push({ id, kind: 'source', text: `src/${pick(SUBJECTS, p).replace('the ', '').replace(/ /g, '-')}/${p}.ts`, can: [] });
    for (let k = 0; k < 2 + Math.floor(dice(p + 40) * 12); k += 1) links.push({ from: nodes[Math.floor(dice(p * 31 + k) * count)].id, to: id, kind: 'source', why: 'rests on this file or page' });
  }
  return { kind: 'memory_graph', scope: 'folder', session: 'mock-0001', folder: 'f1', folders: [{ key: 'f1', name: 'atlas', path: 'C:\\code\\atlas', count }], everywhere: 0, nodes, links, waiting: 0, do: DO, ms: 12 };
}

const WAYS = ['rests on', 'supports', 'speaks against', 'replaces', 'leads to', 'part of'];

// By what a thing is known, in the program's own words: the window shows them as they are.
const KNOWN = { E7: 'Run: count.py ended with 0', E11: 'Nobody has tried it' };

/** A brain from rows: id, words, kind, how it stands, then why or what doubt there is. */
function web({ id, name, goal, rows, links, drawn = {} }) {
  const nodes = rows.map(([key, text, kind, state, why, doubt], i) => ({ id: key, text, kind, state: ['gone', ''].includes(state) ? undefined : state, gone: state === 'gone' || undefined, why: why || undefined, doubtful: doubt || undefined, reach: 'brain', trust: 'own', known_by: KNOWN[key], by: i % 5 ? 'main' : 'you', created: new Date(START - (60 - i) * 3600e3).toISOString(), updated: new Date(START - (50 - i) * 3600e3).toISOString(), drawn: drawn[key], can: state === 'gone' ? ['restore'] : ['change', 'state', 'forget', 'link', ...(drawn[key] ? ['apart'] : [])] }));
  const act = Object.fromEntries(Object.entries({ read: 'read {id}', change: 'change {id} {words}', state: 'state {id} {words}', forget: 'strike {id}', restore: 'restore {id}', link: 'link {id} {to} {words}', unlink: 'unlink {id} {to} {words}', same: 'same {id} {to}', apart: 'apart {id}', add: 'add {words}', rename: 'rename {words}', close: 'close', here: 'here', everywhere: 'everywhere', open: 'open' }).map(([k, v]) => [k, `/memory brain ${id} ${v}`]));
  return { kind: 'memory_graph', scope: 'brain', brain: { id, name, goal, open: true, rev: 41 }, nodes, links: links.map(([from, kind, to, why = '']) => ({ from, kind, to, why, by: 'main' })), states: ['open', 'under test', 'holds', 'refuted', 'dormant'], ways: WAYS, do: { ...act, undo: '/memory undo' }, ms: 1 };
}

/** A proof that is looked for: one step fell, and what was built on it is doubtful. */
const brain = () => web({
  id: 'odd-sums-1a2b', name: 'Sums of odd numbers', goal: 'Which numbers are a sum of consecutive odd numbers?',
  rows: [
    ['E1', 'The first n odd numbers add up to n²', 'result', 'holds', 'by induction, step checked twice'],
    ['E2', 'A run of them is a difference of two squares, m² − k²', 'result', 'holds', 'two runs from the start, one taken from the other'],
    ['E3', 'm² − k² = (m − k)(m + k)', 'fact', 'holds'],
    ['E4', 'Both factors are even or both are odd', 'result', 'holds', 'they differ by 2k'],
    ['E5', 'So no number of the form 4j + 2 is one', 'result', 'holds', 'it has exactly one even factor'],
    ['E6', 'Every multiple of 4 is one', 'result', 'holds', '4j = (j + 1)² − (j − 1)²'],
    ['E7', 'Counted by program up to 10,000: only 4j + 2 is missing', 'experiment', 'holds'],
    ['E8', 'Every number has at most one such run', 'idea', 'refuted', '15 = 15 and 15 = 3 + 5 + 7'],
    ['E9', 'So the runs can be numbered by their sum', 'idea', 'open', '', 'rests on E8, refuted'],
    ['E10', 'A table by sum, one row for each', 'idea', 'open', '', 'rests on E9, and that on E8, refuted'],
    ['E11', 'The number of runs is the number of factor pairs of equal parity', 'idea', 'under test'],
    ['E12', 'Compare it with the count for 1 to 500', 'experiment', 'under test'],
    ['E13', 'What if negative odd numbers are allowed?', 'question', 'open'],
    ['E14', 'Does the same hold for cubes?', 'question', 'open'],
    ['E15', 'Look at sums of even numbers first', 'idea', 'dormant', 'easier, but says nothing here'],
    ['E16', '15 has two runs', 'result', 'holds'],
    ['E17', 'Use generating functions', 'idea', 'gone'],
  ],
  drawn: { E7: [{ id: 'E18', text: 'Up to 10,000 the program finds a run for every number but 4j + 2', at: '2026-12-30T10:00:00Z', by: 'count', seen_in: ['count.py ended with 0'] }, { id: 'E21', text: 'Counting to 10,000 leaves out 4j + 2 and nothing else', at: '2026-12-30T12:00:00Z', by: 'check', seen_in: ['a helper’s report'] }] },
  links: [['E2', 'rests on', 'E1'], ['E3', 'supports', 'E2'], ['E4', 'rests on', 'E3'], ['E5', 'rests on', 'E4'], ['E6', 'rests on', 'E2'], ['E7', 'supports', 'E5'], ['E7', 'supports', 'E6'], ['E16', 'speaks against', 'E8'], ['E9', 'rests on', 'E8'], ['E10', 'rests on', 'E9'], ['E11', 'rests on', 'E4'], ['E12', 'leads to', 'E11'], ['E13', 'leads to', 'E14'], ['E1', 'leads to', 'E13'], ['E16', 'supports', 'E11']],
});

/** The world of a game that is built: places, what leads where, what must hold. */
const places = () => web({
  id: 'lantern-3c4d', name: 'Lantern Isle', goal: 'An island one can walk around in twenty minutes and wants to see again at night',
  rows: [
    ['E1', 'The harbour, where one arrives', 'place', 'holds'], ['E2', 'The market street', 'place', 'holds'], ['E3', 'The old lighthouse', 'place', 'holds'], ['E4', 'The cliff path', 'place', 'under test', 'too steep for the camera?'],
    ['E5', 'The drowned chapel', 'place', 'open'], ['E6', 'The keeper, who has the key', 'person', 'holds'], ['E7', 'The smith, who mends the lamp', 'person', 'holds'], ['E8', 'The ferryman', 'person', 'open'],
    ['E9', 'Every place is seen from the one before it', 'rule', 'holds'], ['E10', 'No walk is longer than two minutes', 'rule', 'holds'], ['E11', 'Harbour to lighthouse takes 1:40', 'result', 'holds', 'walked by the program, ten times'],
    ['E12', 'The bridge joins cliff and chapel', 'idea', 'refuted', 'it hides the lighthouse from the market'], ['E13', 'The chapel bell calls one over the bridge', 'idea', 'open', '', 'rests on E12, refuted'], ['E14', 'At night the bell rings by itself', 'idea', 'open', '', 'rests on E13, and that on E12, refuted'],
    ['E15', 'A boat instead of the bridge', 'idea', 'under test'], ['E16', 'At night the lamp shows the way', 'idea', 'holds'], ['E17', 'The lamp costs 4 ms a picture', 'result', 'holds'], ['E18', 'Bake the light of the market', 'idea', 'under test'],
    ['E19', 'What does one do after the lamp burns?', 'question', 'open'], ['E20', 'The forest', 'place', 'dormant', 'a second island, perhaps'], ['E21', 'A map in the hand', 'idea', 'gone'],
  ],
  links: [['E1', 'leads to', 'E2'], ['E2', 'leads to', 'E3'], ['E3', 'leads to', 'E4'], ['E6', 'part of', 'E3'], ['E7', 'part of', 'E2'], ['E8', 'part of', 'E1'], ['E11', 'supports', 'E10'], ['E12', 'leads to', 'E5'], ['E9', 'speaks against', 'E12'], ['E13', 'rests on', 'E12'], ['E14', 'rests on', 'E13'], ['E15', 'leads to', 'E5'], ['E8', 'part of', 'E15'], ['E16', 'rests on', 'E3'], ['E17', 'speaks against', 'E16'], ['E18', 'part of', 'E2'], ['E19', 'rests on', 'E16'], ['E20', 'leads to', 'E4']],
});

/** What came by itself since yesterday: two things that were said, and one that was there twice. */
function withNew(web, now = Date.now()) {
  const ago = (hours) => new Date(now - hours * 3600e3).toISOString();
  const said = (id, text, reach, hours, more = {}) => ({ id, kind: 'told', text, about: more.about, reach, folder: 'f1', trust: 'person', created: ago(hours), updated: ago(hours), used: 0, can: ['change', 'move', 'forget', 'link', ...(more.drawn ? ['apart'] : [])], ...more });
  web.nodes.push(
    said('new-1', 'Anything for my customers has to be in French.', 'everywhere', 2, { about: 'customers.language' }),
    said('new-2', 'Berta is our name for the big pump in the cellar, number P-7731.', 'folder', 3, { about: 'pump.name' }),
    said('new-3', 'I always want metric units', 'everywhere', 900, { about: 'units', drawn: [{ text: 'Use metres and kilograms, please, never feet and pounds', at: ago(400), on: ago(1), how: 'same', seen_in: [] }] }),
  );
  web.do = { ...web.do, apart: '/memory apart {id}' };
  return web;
}

/** A memory that can be worked with: what the program's memory commands do and answer, in short. */
function mind(count) {
  // Eight: the five, and three that came by themselves.
  const long = count === 8 ? withNew(graph(5)) : graph(count);
  const webs = [brain(), places()];
  const chat = { kind: 'memory_graph', scope: 'chat', session: 'mock-0001', nodes: [{ id: 'c1', kind: 'rule', text: 'In this chat, change nothing under src/api', reach: 'chat', trust: 'person', can: ['forget', 'keep'] }, { id: 'c2', kind: 'to_self', text: 'The second test needs the server', reach: 'chat', trust: 'own', can: ['forget', 'keep'] }], links: [], do: DO, ms: 1 };
  let back = null;
  let next = 1;
  const copy = (value) => JSON.parse(JSON.stringify(value));
  const all = () => [long, chat, ...webs];
  const changed = (said, ids = []) => ({ markdown: said, data: { kind: 'memory_changed', said, ids, undo: '/memory undo' } });
  const bad = (said) => ({ markdown: said, ok: false });
  const short = (node) => `“${node.text.slice(0, 60)}”`;
  function act(web, name, ids, words) {
    const found = ids.map((id) => web.nodes.find((n) => n.id === id));
    if (name !== 'add' && (!found.length || found.some((n) => !n))) return bad(`Nothing is remembered under the id ${ids.join(' ')}`);
    const before = copy(all());
    const [node, other] = found;
    let out;
    const cut = (gone) => { web.links = web.links.filter((l) => !gone.has(l.from) && !gone.has(l.to)); };
    if (name === 'add') {
      const id = web.scope === 'brain' ? `E${100 + next}` : `new${next}`;
      next += 1;
      const everywhere = /^everywhere /.test(words);
      const text = words.replace(/^(everywhere|folder) /, '');
      web.nodes.push({ id, kind: web.scope === 'brain' ? 'idea' : 'asked', state: web.scope === 'brain' ? 'open' : undefined, text, reach: web.scope === 'brain' ? 'brain' : everywhere ? 'everywhere' : 'folder', folder: 'f1', trust: 'person', by: 'you', created: new Date().toISOString(), updated: new Date().toISOString(), can: web.scope === 'brain' ? ['change', 'state', 'forget', 'link'] : ['change', 'move', 'forget', 'link'] });
      if (web.brain) web.brain.rev += 1;
      out = changed(`Remembered ${short({ text })}.`, [id]);
    } else if (name === 'read') return { markdown: node.text, data: { kind: 'memory_entry', id: node.id, whole: node.text, before: node.before || [] } };
    else if (name === 'change') {
      node.before = [...(node.before || []), { text: node.text, at: node.updated }];
      node.text = words;
      node.updated = new Date().toISOString();
      out = changed(`Changed. It now says ${short(node)}.`, [node.id]);
    } else if (name === 'reach') {
      for (const n of found) n.reach = words;
      out = changed(found.length > 1 ? `${found.length} hold ${words === 'folder' ? 'in this folder only' : 'everywhere'} now.` : `${short(node)} holds ${words === 'folder' ? 'in this folder only' : 'everywhere'} now.`, ids);
    } else if (name === 'forget') {
      const gone = new Set(ids);
      web.nodes = web.nodes.filter((n) => !gone.has(n.id));
      cut(gone);
      out = changed(found.length > 1 ? `Forgot ${found.length} of them.` : `Forgot ${short(node)}.`);
    } else if (name === 'strike' || name === 'restore') {
      node.gone = name === 'strike' || undefined;
      node.can = node.gone ? ['restore'] : ['change', 'state', 'forget', 'link'];
      if (node.gone) cut(new Set(ids));
      out = changed(node.gone ? `Struck ${short(node)}.` : `${short(node)} is back.`, ids);
    } else if (name === 'state') {
      const [to, why] = words.split(/:\s*/);
      Object.assign(node, { state: to, why });
      for (const l of web.links) if (l.to === node.id && l.kind === 'rests on') web.nodes.find((n) => n.id === l.from).doubtful = to === 'refuted' ? `rests on ${node.id}, refuted` : undefined;
      out = changed(`${short(node)} is ${to} now.`, ids);
    } else if (name === 'link' || name === 'unlink') {
      const [kind, why] = web.scope === 'brain' && words ? words.split(/:\s*/) : ['linked', 'you linked them'];
      web.links = web.links.filter((l) => !(l.kind === kind && [l.from, l.to].sort().join() === [...ids].sort().join()));
      if (name === 'link') web.links.push({ from: node.id, to: other.id, kind, why });
      out = changed(name === 'link' ? `Linked ${short(node)} and ${short(other)}.` : 'The link is gone.', ids);
    } else if (name === 'apart' && web.scope !== 'brain') {
      node.drawn = undefined;
      node.can = node.can.filter((c) => c !== 'apart');
      out = changed('By themselves again.', ids);
    } else if (name === 'same') {
      node.drawn = [...(node.drawn || []), { id: other.id, text: other.text, at: other.created }];
      node.can = [...new Set([...node.can, 'apart'])];
      other.into = node.id;
      out = changed(`One now: ${other.id} stands in ${node.id}.`, [node.id]);
    } else if (name === 'apart') {
      for (const n of web.nodes) if (n.into === node.id) n.into = undefined;
      node.drawn = undefined;
      node.can = node.can.filter((c) => c !== 'apart');
      out = changed(`By themselves again: what stood in ${node.id}.`, ids);
    } else if (name === 'join') {
      node.text = words;
      web.nodes = web.nodes.filter((n) => n !== other);
      cut(new Set([other.id]));
      out = changed(`Made one of the two: ${short(node)}.`, [node.id]);
    } else if (name === 'keep') {
      chat.nodes = chat.nodes.filter((n) => n !== node);
      long.nodes.push({ ...node, id: `kept-${node.id}`, kind: 'asked', reach: 'folder', folder: 'f1', can: ['change', 'move', 'forget', 'link'] });
      out = changed(`Kept for good: ${short(node)}.`, [`kept-${node.id}`]);
    } else return bad(`/memory ${name} is not known here`);
    back = before;
    return out;
  }
  let skills = 2;
  let others = { entries: 7, chats: 3 }; // short-term memory of chats that are not on screen
  const STAYS = [{ text: 'Your chats stay, and Meccha can still look things up in them.' }, { text: 'Where short-term memory goes, you can still read the chat, but Meccha begins afresh.', what: 'short' }, { text: 'Your own files, settings and sign-ins stay too.' }];
  /** What `/memory clear` counts, as in docs/LIVE.md. */
  function there() {
    const of = (nodes, own, rest) => {
      const notes = nodes.filter((n) => n.kind === 'note').length;
      return { folders: own ? 1 : 2, entries: nodes.length - notes, notes, skills: own ? 0 : skills, brains: own ? Math.min(1, webs.length) : webs.length, chats: rest.chats + 1, short: rest.entries + chat.nodes.length };
    };
    const all = long.nodes.filter((n) => n.reach);
    return {
      all: of(all, false, others), here: of(all.filter((n) => n.reach === 'folder'), true, { entries: 0, chats: 0 }), chat: { short: chat.nodes.length },
      brains: webs.map((w, i) => ({ id: w.brain.id, name: w.brain.name, entries: w.nodes.length, here: !i })), left: [], running: 0, stays: STAYS,
    };
  }
  const KINDS = ['entries', 'notes', 'brains', 'skills', 'short'];
  function wipe(words) {
    const here = words.at(-1) === 'here';
    const kinds = new Set();
    const single = new Set();
    for (let i = 0; i < words.length - (here ? 1 : 0); i += 1) {
      if (words[i] === 'all') KINDS.forEach((kind) => kinds.add(kind));
      else if (words[i] === 'long') KINDS.slice(0, 4).forEach((kind) => kinds.add(kind));
      else if (words[i].startsWith('brain:')) single.add(words[i].slice(6));
      else if ([...KINDS, 'chat'].includes(words[i])) kinds.add(words[i]);
      else return bad(`${words[i]} is not a kind of memory`);
    }
    if (!kinds.size && !single.size) return bad('Say what to clear');
    const found = there();
    const was = found[here ? 'here' : 'all'];
    const gone = { entries: 0, notes: 0, brains: 0, skills: 0, chats: 0, short: 0 };
    for (const kind of ['entries', 'notes']) if (kinds.has(kind)) gone[kind] = was[kind];
    long.nodes = long.nodes.filter((n) => n.reach && ((here && n.reach !== 'folder') || !kinds.has(n.kind === 'note' ? 'notes' : 'entries')));
    long.links = long.links.filter((l) => [l.from, l.to].every((id) => long.nodes.some((n) => n.id === id)));
    for (const b of found.brains) if ((!here || b.here) && (kinds.has('brains') || single.has(b.id))) { webs.splice(webs.findIndex((w) => w.brain.id === b.id), 1); gone.brains += 1; }
    if (kinds.has('skills')) { gone.skills = was.skills; if (!here) skills = 0; }
    if (kinds.has('short') || kinds.has('chat')) {
      gone.short = kinds.has('short') ? was.short : chat.nodes.length;
      Object.assign(chat, { nodes: [], links: [] });
      if (kinds.has('short') && !here) others = { entries: 0, chats: 0 };
      gone.chats = kinds.has('short') ? was.chats : 1;
    }
    back = null;
    return { markdown: 'Cleared.', data: { kind: 'memory_cleared', what: [...kinds, ...[...single].map((id) => `brain:${id}`)], here, said: `Cleared: ${['entries', 'notes', 'brains', 'skills'].filter((kind) => gone[kind]).map((kind) => `${gone[kind]} ${kind}`).join(', ') || 'what the chats had noted'}.`, gone, left: [], running: 0 } };
  }
  return function run(line) {
    const [name = '', ...rest] = line.replace(/^\/memory\s*/, '').split(' ').filter(Boolean);
    if (name === 'graph') return { markdown: '', data: copy(rest[0] === 'chat' ? chat : { ...long, scope: rest[0] === 'all' ? 'all' : 'folder' }) };
    if (name === 'clear') return rest[0] === 'now' ? wipe(rest.slice(1)) : { markdown: '', data: { kind: 'memory_clear', ...there() } };
    if (name === 'undo') {
      if (!back) return bad('There is nothing to take back');
      all().forEach((web, i) => Object.assign(web, back[i]));
      back = null;
      return { markdown: 'Taken back.', data: { kind: 'memory_changed', said: 'Taken back.', ids: [] } };
    }
    if (name === 'sort') {
      const ids = long.nodes.filter((n) => n.trust === 'person' && n.reach === 'folder').slice(0, 2).map((n) => n.id);
      return { markdown: `${ids.length} are about you.`, data: ids.length ? { kind: 'memory_sort', ids, actions: [] } : null };
    }
    if (name === 'brain') {
      if (!rest.length) return { markdown: '', data: { kind: 'memory_brains', open: webs.length ? webs[0].brain.id : null, brains: webs.map((w, i) => ({ ...w.brain, open: !i, closed: false, entries: w.nodes.length, ends: 4, holds: 8, doubtful: 2 })) } };
      const web = webs.find((w) => w.brain.id === rest[0]);
      if (!web) return bad(`There is no brain ${rest[0]}`);
      const [, does, ...more] = rest;
      if (!does) return { markdown: '', data: copy(web) };
      const n = does === 'add' ? 0 : /link$|^same$/.test(does) ? 2 : 1;
      return act(web, does, more.slice(0, n), more.slice(n).join(' '));
    }
    const n = { add: 0, forget: rest.length, reach: rest.length - 1, link: 2, unlink: 2, join: 2 }[name] ?? 1;
    const ids = rest.slice(0, n);
    return act(ids[0] && chat.nodes.some((c) => c.id === ids[0]) ? chat : long, name, ids, rest.slice(n).join(' '));
  };
}

module.exports = { graph, brain, places, mind, withNew };
