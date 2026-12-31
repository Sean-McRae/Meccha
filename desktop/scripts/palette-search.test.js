'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/palette-search.js');
const titles = (hits) => hits.map((h) => h.item.title);
const marked = (text, ranges, pieces) => pieces(text, ranges).filter(([, hit]) => hit).map(([part]) => part);

test('the start of a word beats the middle, and a title beats letters in order', async () => {
  const { rank } = await load();
  const items = ['Unsettled bookings', 'Settings', 'Move the session', 'Show every terminal'].map((title) => ({ title }));
  assert.deepEqual(titles(rank('set', items)), ['Settings', 'Unsettled bookings', 'Show every terminal']);
  assert.equal(rank('zebra', items).length, 0);
});

test('every word has to be there, in any order', async () => {
  const { matchTitle, pieces } = await load();
  const title = 'Why is the nightly import so slow?';
  const hit = matchTitle('import night', title);
  assert.deepEqual(marked(title, hit.ranges, pieces), ['night', 'import']);
  assert.equal(matchTitle('import fast', title), null);
});

test('first letters find a title, scattered ones do not', async () => {
  const { matchTitle, pieces } = await load();
  assert.deepEqual(marked('Restart the terminal', matchTitle('rtt', 'Restart the terminal').ranges, pieces), ['R', 't', 't']);
  assert.deepEqual(marked('New chat', matchTitle('nech', 'New chat').ranges, pieces), ['Ne', 'ch']);
  assert.equal(matchTitle('etl', 'Restart the terminal'), null);
});

test('accents do not matter and marks stay in place', async () => {
  const { matchTitle, pieces, fold } = await load();
  const title = 'Überblick für İzmir: café';
  assert.equal(fold(title).length, title.length);
  assert.deepEqual(marked(title, matchTitle('uber cafe', title).ranges, pieces), ['Über', 'café']);
  assert.ok(matchTitle('ÜBER', title));
  assert.ok(matchTitle('東京', '旅行 東京'));
});

test('of two equal hits the newer one is first', async () => {
  const { rank } = await load();
  const now = Date.now();
  assert.deepEqual(
    rank('import', [{ title: 'Import A', at: now - 90 * 864e5 }, { title: 'Import B', at: now }], { now }).map((h) => h.item.title),
    ['Import B', 'Import A']
  );
});

const chat = (id, said, answered, updatedAt = 1) => ({ id, title: id, updatedAt, messages: [{ role: 'user', text: said }, { role: 'assistant', blocks: [{ type: 'thinking', text: 'secret thought' }, { type: 'text', text: answered }, { type: 'tool', name: 'Bash', result: 'raw output' }] }] });

test('finds what was said, not thoughts or tool output', async () => {
  const { createContentIndex, pieces } = await load();
  const chats = [chat('one', 'Where do **refunds** go?', 'They are booked at night.'), chat('two', 'Hello', 'The refunds of March', 5)];
  const index = createContentIndex();
  const hits = index.search('refunds', chats);
  assert.deepEqual(hits.map((h) => h.chat.id), ['two', 'one']);
  assert.equal(hits[1].snippet, 'Where do refunds go?');
  assert.deepEqual(marked(hits[1].snippet, hits[1].ranges, pieces), ['refunds']);
  assert.equal(index.search('secret', chats).length, 0);
  assert.equal(index.search('raw output', chats).length, 0);
  assert.equal(index.search('refunds', chats, { skip: new Set(['two']) }).length, 1);
});

test('a chat that changed is read again', async () => {
  const { createContentIndex } = await load();
  const index = createContentIndex();
  const c = chat('one', 'first', 'x');
  assert.equal(index.search('second', [c]).length, 0);
  c.messages.push({ role: 'user', text: 'second' });
  assert.equal(index.search('second', [c]).length, 1);
});

test('the snippet is one short line around the hit', async () => {
  const { createContentIndex, pieces } = await load();
  const long = `${'word '.repeat(80)}\n\n## The \`needle\` is here\n\n${'more '.repeat(80)}`;
  const [hit] = createContentIndex().search('needle', [chat('one', long, '')]);
  assert.ok(hit.snippet.length < 200);
  assert.ok(hit.snippet.startsWith('…'));
  assert.ok(!/[`#\n]/.test(hit.snippet));
  assert.deepEqual(marked(hit.snippet, hit.ranges, pieces), ['needle']);
});

test('500 long chats are searched without a pause', async () => {
  const { createContentIndex, rank } = await load();
  const paragraph = 'The importer reads each file twice, once to count the rows and once to write them. ';
  const chats = Array.from({ length: 500 }, (_, i) => ({
    id: `c${i}`,
    title: `Chat about the importer ${i}`,
    updatedAt: i,
    messages: Array.from({ length: 12 }, (_, m) => (m % 2 ? { role: 'assistant', blocks: [{ type: 'text', text: paragraph.repeat(40) + (m === 11 && i === 7 ? 'needle' : '') }] } : { role: 'user', text: paragraph })),
  }));
  const index = createContentIndex();
  let turns = 1;
  let longest = 0;
  for (let done = false; !done; turns += 1) {
    const t = performance.now();
    done = index.fill(chats);
    longest = Math.max(longest, performance.now() - t);
  }
  // The best of a few: another program may take the processor for a moment.
  const best = (run) => Math.min(...Array.from({ length: 5 }, () => {
    const t = performance.now();
    run();
    return performance.now() - t;
  }));
  const hits = index.search('needle', chats);
  const spent = best(() => index.search('needle', chats));
  const ranked = best(() => rank('chat imp', chats));
  assert.equal(hits[0].chat.id, 'c7');
  console.log(`# 500 chats, 10 MB: read in ${turns} turns (longest ${longest.toFixed(1)} ms), words ${spent.toFixed(1)} ms, titles ${ranked.toFixed(1)} ms`);
  assert.ok(spent < 100, `took ${spent} ms`);
  assert.ok(ranked < 100, `took ${ranked} ms`);
});
