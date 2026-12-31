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

/** A brain from rows: id, words, kind, how it stands, then why or what doubt there is. */
function web({ id, name, goal, rows, links }) {
  const nodes = rows.map(([key, text, kind, state, why, doubt], i) => ({ id: key, text, kind, state: ['gone', ''].includes(state) ? undefined : state, gone: state === 'gone' || undefined, why: why || undefined, doubtful: doubt || undefined, reach: 'brain', trust: 'own', by: i % 5 ? 'main' : 'you', created: new Date(START - (60 - i) * 3600e3).toISOString(), updated: new Date(START - (50 - i) * 3600e3).toISOString(), can: state === 'gone' ? ['restore'] : ['change', 'state', 'forget', 'link'] }));
  const act = Object.fromEntries(Object.entries({ read: 'read {id}', change: 'change {id} {words}', state: 'state {id} {words}', forget: 'strike {id}', restore: 'restore {id}', link: 'link {id} {to} {words}', unlink: 'unlink {id} {to} {words}', add: 'add {words}', rename: 'rename {words}', close: 'close', open: 'open' }).map(([k, v]) => [k, `/memory brain ${id} ${v}`]));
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

module.exports = { graph, brain, places };
