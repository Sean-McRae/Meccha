'use strict';

// The memory: empty, of five, of three hundred and of five thousand entries,
// as a picture and as a list, one entry chosen, the brain of a long work.

const { base, sessions } = require('./fixtures.js');
const { graph, brain, places, withNew } = require('../memory-graph.js');

const item = (web, open) => ({ ...web.brain, open, closed: false, entries: web.nodes.filter((n) => !n.gone).length, ends: web.nodes.filter((n) => /open|test/.test(n.state)).length, holds: web.nodes.filter((n) => n.state === 'holds').length, doubtful: web.nodes.filter((n) => n.doubtful).length });
const answers = (count) => ({ '/memory graph': { markdown: '', data: count === 8 ? withNew(graph(5)) : graph(count) }, [`/memory brain ${brain().brain.id}`]: { markdown: '', data: brain() }, [`/memory brain ${places().brain.id}`]: { markdown: '', data: places() }, '/memory brain': { markdown: '', data: { kind: 'memory_brains', open: brain().brain.id, brains: [item(brain(), true), item(places(), false)] } } });
// Too much for a scene's own state, which travels on a command line: the page is told.
const scene = (name, count, run, extra = {}) => ({ name, state: base(), sessions, async run(tools) {
  const { js, waitFor, wait } = tools;
  await wait(500);
  await js(`window.mock.commands(${JSON.stringify(answers(count))})`);
  await js(`window.__memory = window.__meccha.openMemory(${JSON.stringify(extra.open || {})}); 0`);
  await waitFor('window.__memory.model && window.__memory.pic.stats.frames > 0');
  await wait(count > 1000 ? 9000 : 2600);
  await run(tools);
} });
const largest = '[...window.__memory.model.nodes].filter((n) => n.reach).sort((a, b) => b.links.length - a.links.length)[0]';
const glance = async ({ shot, js, wait }) => {
  await js(`document.querySelector('.mem-new').click(); 1`);
  await wait(1100);
  await shot();
};

// Clear memory: what the program counts, and what it says when it is done.
const COUNTED = { kind: 'memory_clear', running: 0, left: [], chat: { short: 2 },
  all: { folders: 6, entries: 214, notes: 41, brains: 3, skills: 2, chats: 4, short: 9 }, here: { folders: 1, entries: 60, notes: 12, brains: 1, skills: 0, chats: 2, short: 4 },
  brains: [['odd-sums-1a2b', 'Sums of odd numbers', 17], ['lantern-3c4d', 'Lantern Isle', 21], ['harbour-5e6f', 'How the harbour silts up', 64]].map(([id, name, entries], i) => ({ id, name, entries, here: !i })),
  stays: [{ text: 'Your chats stay, and Meccha can still look things up in them.' }, { text: 'Where short-term memory goes, you can still read the chat, but Meccha begins afresh.', what: 'short' }, { text: 'Your own files, settings and sign-ins stay too.' }] };
const LEFT = [{ what: 'notes', name: 'notes/dates.md', why: 'another program has it open' }, { what: 'skills', name: 'release-notes', why: 'you changed this skill yourself' }];
const cleared = (left) => ({ markdown: '', ms: 1500, data: { kind: 'memory_cleared', what: ['entries', 'notes', 'brains', 'skills', 'short'], here: false, said: '', gone: { entries: 214, notes: 40, brains: 3, skills: 1, chats: 4, short: 9 }, left, running: 0 } });
const clearing = (name, { counted = {}, left = [], run, ...extra }) => ({ name, state: base({ activeChat: { 'C:\\code\\atlas': 'c1' } }), sessions, ...extra, async run(tools) {
  const { js, wait, waitFor } = tools;
  await wait(400);
  await js(`window.mock.commands(${JSON.stringify({ '/memory clear now': cleared(left), '/memory clear': { markdown: '', data: { ...COUNTED, ...counted } } })}); window.__meccha.runAction('memory.clear'); 1`);
  await waitFor(`document.querySelector('.clear-memory .clear-much')?.textContent`);
  await wait(400);
  const click = (el) => js(`${el}.click(); 1`);
  await run({ ...tools, part: (words) => click(`[...document.querySelectorAll('.clear-memory [role=radio]')].find((el) => el.textContent === '${words}')`), tick: (words) => click(`[...document.querySelectorAll('.clear-memory label')].find((el) => el.textContent.startsWith('${words}')).querySelector('input')`), open: () => click(`document.querySelector('[aria-label="Choose single brains"]')`), yes: () => click(`document.querySelector('.clear-memory .danger')`) });
} });
const steps = async ({ shot, part, tick, open, wait }) => {
  await shot('1-all');
  await part('Choose'); await tick('Notes'); await tick('Skills'); await wait(150); await shot('2-two');
  await tick('Notes'); await tick('Skills'); await open(); await tick('Lantern'); await wait(150); await shot('3-brain');
  await part('Short-term'); await wait(150); await shot('4-short');
};

module.exports = [
  clearing('memory-clear', { run: steps }),
  clearing('memory-clear-small', { size: '720x520', counted: { running: 1, left: LEFT }, run: steps }),
  clearing('memory-clear-left', { left: LEFT, async run({ shot, yes, wait }) { await yes(); await wait(400); await shot('1-works'); await wait(1900); await shot('2-left'); } }),
  { name: 'memory-clear-found', state: base(), sessions, async run({ js, wait, type, shot }) {
    for (const word of ['clear', 'purge', 'delete', 'forget', 'wipe', 'reset']) {
      await js(`window.__meccha.runAction('palette.open'); 1`);
      await wait(200);
      await type(word);
      await wait(250);
      if (!await js(`[...document.querySelectorAll('dialog[open] [role=option]')].some((o) => o.textContent.includes('Clear memory'))`)) throw new Error(`"${word}" does not find it`);
      if (word === 'purge') await shot();
      await js(`document.querySelector('dialog[open]').close(); 1`);
      await wait(200);
    }
  } },
  clearing('memory-clear-nothing', { counted: { all: { folders: 0, entries: 0, notes: 0, skills: 0, brains: 0, chats: 0, short: 0 }, brains: [], chat: null }, run: async ({ shot }) => shot() }),
  scene('memory-none', 0, async ({ shot }) => shot()),
  scene('memory-five', 5, async ({ shot }) => shot()),
  scene('memory-new', 8, glance),
  { ...scene('memory-new-small', 8, glance), size: '820x620' },
  scene('memory-some', 300, async ({ shot, js, wait, type, click }) => {
    await shot('1');
    await js(`window.__memory.choose(${largest}, true)`);
    await wait(1200);
    await shot('2-chosen');
    await click('#memory-view .mem-card header button');
    await click('#memory-view .mem-search input');
    await type('importer');
    await wait(700);
    await shot('3-search');
    await js(`(() => { const i = document.querySelector('#memory-view .mem-search input'); i.value = ''; i.dispatchEvent(new Event('input')); [...document.querySelectorAll('.mem-top .segmented button')].find((b) => b.textContent === 'List').click(); })()`);
    await wait(300);
    await shot('4-list');
  }),
  scene('memory-layouts', 300, async ({ shot, js, wait }) => {
    for (const name of ['3D', 'Flat', 'Sphere', 'Rings']) {
      await js(`[...document.querySelectorAll('.mem-bottom .segmented button')].find((b) => b.textContent === '${name}').click()`);
      await wait(2600);
      await shot(name.toLowerCase());
    }
  }),
  scene('memory-many', 5000, async ({ shot, js }) => {
    console.log(JSON.stringify(await js('({ ...window.__memory.pic.stats, with: window.__memory.pic.drawnWith, resting: window.__memory.pic.resting })')));
    await shot();
  }),
  { ...scene('memory-small', 300, async ({ shot }) => shot()), size: '820x620' },
  scene('memory-brain', 5, async ({ shot, js, wait }) => {
    await shot('1');
    await js(`window.__memory.choose(window.__memory.model.byId.get('E9'), true)`);
    await wait(900);
    await shot('2-doubtful');
    await js(`window.__memory.choose(window.__memory.model.byId.get('E7'), true)`);
    await wait(900);
    await shot('3-merged');
    const from = async (id) => { await js(`window.__memory.choose(window.__memory.model.byId.get('${id}'), true)`); await wait(300); return js(`[...document.querySelectorAll('.mem-facts dt')].find((e) => e.textContent === 'From').nextElementSibling.textContent`); };
    for (const [id, words] of [['E7', 'Meccha noted it\nRun: count.py ended with 0'], ['E11', 'You put it there\nNobody has tried it'], ['E12', 'Meccha noted it']]) if ((await from(id)) !== words) throw new Error(`By what ${id} is known should stand under where it is from`);
    await from('E11');
    await shot('4-untried');
  }, { open: { scope: 'brain' } }),
  scene('memory-places', 5, async ({ shot }) => shot(), { open: { scope: 'brain', brain: places().brain.id } }),
];
