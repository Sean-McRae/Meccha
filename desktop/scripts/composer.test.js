'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// state.js looks at the window when it loads.
globalThis.window = globalThis.window || { addEventListener() {}, meccha: { storeSave: async () => true } };

const words = import('../renderer/js/composer/words.js');
const drafts = import('../renderer/js/composer/drafts.js');
const store = import('../renderer/js/state.js');
const wave = import('../renderer/js/composer/wave.js');

test('"@" is completed at the start of a word only', async () => {
  const { mentionAt } = await words;
  assert.deepEqual(mentionAt('see @src/da', 11), { start: 4, end: 11, query: 'src/da' });
  assert.deepEqual(mentionAt('@', 1), { start: 0, end: 1, query: '' });
  assert.equal(mentionAt('write to me@example', 19), null);
  assert.equal(mentionAt('see @src/dates.ts now', 21), null);
});

test('"@" in the middle of a name replaces all of it', async () => {
  const { mentionAt } = await words;
  assert.deepEqual(mentionAt('see @src/dates.ts now', 9), { start: 4, end: 17, query: 'src/' });
});

test('quoted names may have spaces and swallow nothing when left open', async () => {
  const { mentionAt } = await words;
  assert.deepEqual(mentionAt('see @"my fi', 11), { start: 4, end: 11, query: 'my fi' });
  assert.deepEqual(mentionAt('see @"my file.md" now', 8), { start: 4, end: 17, query: 'my' });
  assert.deepEqual(mentionAt('see @"my and more text', 8), { start: 4, end: 8, query: 'my' });
  assert.equal(mentionAt('see @"my file.md" ', 18), null);
});

test('a chosen file is written the way the CLI reads it', async () => {
  const { mentionText } = await words;
  assert.equal(mentionText('src/a.ts'), '@src/a.ts ');
  assert.equal(mentionText('src/a.ts', { after: ' and' }), '@src/a.ts');
  assert.equal(mentionText('my notes/a.md'), '@"my notes/a.md" ');
  assert.equal(mentionText('src', { folder: true }), '@src/ ');
  assert.equal(mentionText('my notes', { folder: true, into: true }), '@"my notes/');
});

test('"/" is completed as the first word of a message only', async () => {
  const { slashAt } = await words;
  assert.deepEqual(slashAt('/', 1), { start: 0, end: 1, query: '' });
  assert.deepEqual(slashAt('/rel march', 3), { start: 0, end: 4, query: 're' });
  for (const [text, caret] of [['see /rel', 8], ['/rel march', 10], ['/usr/bin', 8], ['/usr/bin', 3], ['', 0]]) assert.equal(slashAt(text, caret), null);
});

test('a skill is asked for in words, everything else is sent as typed', async () => {
  const { skillCall, skillText } = await words;
  const skills = [{ name: 'release-notes' }, { name: 'office:slides' }];
  assert.equal(skillCall('/release-notes for March\nand April', skills), 'Use the release-notes skill: for March\nand April');
  assert.equal(skillCall('/Release-Notes', skills), 'Use the release-notes skill.');
  assert.equal(skillCall('/office:slides', skills), 'Use the office:slides skill.');
  for (const text of ['/release', '/something else', '/usr/bin is full', 'see /release-notes', '/', ' two  lines ']) assert.equal(skillCall(text, skills), text);
  assert.equal(skillText('expert'), 'Use the expert skill: ');
  assert.equal(skillText('expert', { after: ' on dates' }), 'Use the expert skill:');
});

test('skills are found by name first, then by what they do', async () => {
  const { findSkills } = await words;
  const skills = [{ name: 'deploy', description: 'Writes no notes' }, { name: 'release-notes', description: '' }, { name: 'notes', description: '' }];
  const found = (q) => findSkills(skills, q).map((s) => s.name);
  assert.deepEqual(found(''), ['deploy', 'release-notes', 'notes']);
  assert.deepEqual(found('notes'), ['notes', 'release-notes', 'deploy']);
  assert.deepEqual(found('no'), ['notes', 'release-notes']);
  assert.deepEqual(found('xyz'), []);
});

test('files to go with a text come as a list or as { attachments }', async () => {
  const { filesGiven } = await words;
  const list = [{ path: 'C:\\a\\b.png' }];
  const want = [{ path: 'C:\\a\\b.png', name: 'b.png', kind: 'image' }];
  assert.deepEqual(filesGiven(list), want);
  assert.deepEqual(filesGiven({ attachments: list }), want);
  assert.deepEqual(filesGiven({ attachments: [] }), []);
  assert.deepEqual(filesGiven([null, {}]), []);
  for (const none of [null, undefined, {}, 'text']) assert.equal(filesGiven(none), null);
});

test('a file named in a right-to-left line is marked in the box and sent clean', async () => {
  const { isRtl, mentionAt, mentionParts, mentionText, missingMarks, wantsMark, withMarks, withoutMarks } = await words;
  const M = '\u200e';
  assert.equal(isRtl('افتح @src'), true);
  assert.equal(isRtl('Open افتح'), false);
  assert.equal(isRtl('Open\nافتح @a', 9), true);
  assert.equal(isRtl('123 @'), false);
  assert.equal(wantsMark('افتح @', 5), true);
  assert.equal(wantsMark(`افتح ${M}@`, 6), false);
  assert.deepEqual(mentionAt(`افتح ${M}@src`, 10), { start: 6, end: 10, query: 'src' });
  assert.equal(mentionText('src/', { folder: true, rtl: true }), `@src/${M} `);
  assert.equal(mentionText('a.ts', { rtl: true, mark: true }), `${M}@a.ts `);
  for (const text of ['افتح @src/dates.ts ثم @"my file.ts" و @docs/ الآن', 'Open @a.ts now', 'Two\nافتح @a.ts', '']) assert.equal(withoutMarks(withMarks(text)), text);
  assert.equal(withMarks('Open @a.ts now'), 'Open @a.ts now');
  assert.deepEqual(missingMarks('افتح @src/ الآن'), [5, 10]);
  assert.deepEqual(missingMarks(withMarks('افتح @src/ الآن @a.ts')), []);
  assert.deepEqual(missingMarks('افتح @src/'), [5]);
  assert.equal(withoutMarks(`افتح ${M}`), 'افتح ');
  assert.deepEqual(mentionParts('See @a.ts now'), [{ text: 'See ', file: false }, { text: '@a.ts', file: true }, { text: ' now', file: false }]);
  assert.deepEqual(mentionParts('a@b.c'), [{ text: 'a@b.c', file: false }]);
});

test('files are taken once and up to the limit', async () => {
  const { mergeFiles } = await words;
  const file = (n) => ({ path: `/f/${n}`, name: String(n), kind: 'file' });
  const { files, added, left } = mergeFiles([file(1)], [file(1), file(2), file(3), file(4)], 3);
  assert.deepEqual(files.map((f) => f.name), ['1', '2', '3']);
  assert.equal(added.length, 2);
  assert.equal(left, 1);
  // Two pictures that are still being saved have no path and are not the same.
  assert.equal(mergeFiles([], [{ path: '', name: 'a' }, { path: '', name: 'a' }]).files.length, 2);
});

test('only names are greeted', async () => {
  const { firstName, greeting } = await words;
  assert.equal(firstName('robin'), 'Robin');
  assert.equal(firstName('Zoë Example'), 'Zoë');
  for (const account of ['admin', 'dev01', 'r', '', undefined, 'build_agent']) assert.equal(firstName(account), '');
  for (let hour = 0; hour < 24; hour += 1) {
    for (let day = 1; day < 9; day += 1) {
      const line = greeting(new Date(2026, 4, day, hour), 'Robin');
      assert.match(line, /Robin/);
      assert.doesNotMatch(line, /!|undefined/);
      assert.doesNotMatch(greeting(new Date(2026, 4, day, hour)), /,\s*$|undefined/);
    }
  }
});

test('starting points fit the folder', async () => {
  const { startingPoints } = await words;
  const labels = (o) => startingPoints(o).map((p) => p.label);
  const repo = labels({ path: 'C:\\code\\atlas', home: 'C:\\Users\\Robin', git: { repo: true, changed: 2 } });
  assert.ok(repo.includes('Review my changes'));
  assert.ok(!labels({ path: '/code/a', git: { repo: true, changed: 0 } }).includes('Review my changes'));
  assert.deepEqual(labels({ path: 'c:\\users\\robin\\', home: 'C:\\Users\\Robin' }), labels({ path: 'C:\\Users\\Robin\\Documents', home: 'C:\\Users\\Robin' }));
  assert.notDeepEqual(labels({ path: '/data/plans', home: '/home/robin' }), labels({ path: '/home/robin', home: '/home/robin' }));
});

test('times and sizes in words', async () => {
  const { ago, clock, megabytes, timeLeft } = await words;
  const noon = new Date(2026, 4, 12, 12).getTime();
  assert.equal(ago(noon - 20e3, noon), 'just now');
  assert.equal(ago(noon - 5 * 60e3, noon), '5 min');
  assert.equal(ago(noon - 3 * 3600e3, noon), '3 h');
  assert.equal(ago(noon - 13 * 3600e3, noon), 'Yesterday');
  assert.equal(clock(7400), '0:07');
  assert.equal(clock(3723e3), '1:02:03');
  assert.equal(megabytes(482e6), '482 MB');
  assert.equal(megabytes(1.5e9), '1.5 GB');
  assert.equal(timeLeft({ done: 10, total: 100, startDone: 0, ms: 1000 }), '');
  assert.equal(timeLeft({ done: 100e6, total: 400e6, startDone: 0, ms: 60e3 }), 'about 3 min left');
  // What an earlier try had fetched already says nothing about the speed.
  assert.equal(timeLeft({ done: 300e6, total: 400e6, startDone: 299e6, ms: 60e3 }), 'about 2 h left');
});

test('a draft moves to another folder only when nothing is written there', async () => {
  const { homeKey, moveDraft, readDraft, writeDraft } = await drafts;
  const { state } = await store;
  const [a, b, c] = ['/a', '/b', '/c'].map(homeKey);
  writeDraft(a, { text: 'words', files: [{ path: '/x.png', name: 'x.png', kind: 'image' }, { path: '', name: 'not saved yet' }] });
  writeDraft(c, { text: 'mine' });
  assert.equal(moveDraft(a, c), false);
  assert.equal(readDraft(c).text, 'mine');
  assert.equal(moveDraft(a, b), true);
  assert.equal(readDraft(b).text, 'words');
  assert.equal(readDraft(b).files.length, 1);
  assert.deepEqual(readDraft(a), { text: '', files: [] });
  assert.ok(!('/a' in state.homeDrafts), 'an empty draft leaves nothing behind');
  writeDraft('chat:gone', { text: 'x' }); // a chat that was deleted meanwhile
});

test('the voice trail is flat in silence and stands up when words arrive', async () => {
  const { Trail } = await wave;
  const trail = new Trail(50);
  for (let i = 0; i < 20; i += 1) trail.tick();
  assert.ok(trail.bars.every((b) => b === 0));
  trail.heard(8);
  trail.tick();
  assert.ok(trail.bars.at(-1) > 0.3);
  for (let i = 0; i < 100; i += 1) trail.tick();
  assert.equal(trail.bars.length, 50);
  assert.equal(trail.bars.at(-1), 0);
});
