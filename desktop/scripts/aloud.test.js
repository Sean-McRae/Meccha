'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

let m;
let find;
let voices;
let markdown;
test.before(async () => {
  globalThis.window = { addEventListener() {} };
  globalThis.document = { querySelector: () => null, createElement: () => ({}) };
  globalThis.Element = class {};
  m = await import('../renderer/js/aloud.js');
  find = await import('../renderer/js/aloud/pieces.js');
  voices = await import('../renderer/js/aloud/voices.js');
  markdown = await import('../renderer/js/chat/markdown.js');
});

/** The page markdown.js would build, without a browser: its tree with the few names a page has. */
function page(source) {
  const make = (node) => {
    if (typeof node === 'string') return { nodeType: 3, data: node };
    if (node.t === 'code-block') {
      const line = (text) => el('SPAN', '', [{ nodeType: 3, data: text }]);
      return el('DIV', 'code-block', [el('DIV', 'code-head', [el('SPAN', 'code-lang', [{ nodeType: 3, data: node.lang }]), el('BUTTON', '', [{ nodeType: 3, data: 'Copy' }])]), el('PRE', '', [el('CODE', '', node.text.split(/(?<=\n)/).map(line))])]);
    }
    return el(node.t.toUpperCase(), (node.a && node.a.class) || '', (node.c || []).map(make));
  };
  const el = (tagName, className, childNodes) => ({ nodeType: 1, tagName, className, childNodes });
  return el('DIV', 'md', markdown.parse(source).map(make));
}
const text = (block) => block.runs.map((r) => r.text).join('');

test('a reply becomes blocks: paragraphs, items, code and rows', () => {
  const { blocks } = find.pieces([page('# Done\n\nSee `src/app.rs` and **this**.\n\n- one\n  - two\n- three\n\n```rs\nfn a() {}\nfn b() {}\n```\n\n| Name | Time |\n|---|---|\n| Lamp | `5` ms |\n| Sun | 8 |')]);
  assert.deepEqual(blocks.map((b) => [b.kind, text(b)]), [
    ['heading', 'Done'],
    ['text', 'See src/app.rs and this.'],
    ['item', 'one'],
    ['item', 'two'],
    ['item', 'three'],
    ['code', 'fn a() {}\nfn b() {}'],
    ['row', 'Lamp5 ms'],
    ['row', 'Sun8'],
  ]);
  assert.deepEqual(blocks[1].runs.map((r) => r.code), [false, true, false, false, false]);
  assert.equal(blocks[5].code, 'rs');
  assert.deepEqual(blocks[6].row, { heads: ['Name', 'Time'], at: 0, of: 2 });
  assert.deepEqual(blocks[6].runs.map((r) => r.cell), [0, 1, 1]);
});

test('a sentence finds its way back to the page', () => {
  const { blocks, places } = find.pieces([page('Grün 🦊. See `src/app.rs` first.\nThen rest.')]);
  const whole = text(blocks[0]);
  for (const said of ['Grün 🦊.', 'See src/app.rs first.', 'Then rest.']) {
    const from = whole.indexOf(said);
    const place = find.placeOf(places, { block: 0, from, to: from + said.length });
    assert.equal(place.start[0].data[place.start[1]], said[0]);
    assert.equal(place.end[0].data[place.end[1] - 1], said.at(-1));
  }
  assert.equal(find.placeOf(places, { block: 3, from: 0, to: 1 }), null);
});

test('of marked text only the marked part is read', () => {
  const root = page('First words here.\n\nSecond words here.');
  const [first, second] = root.childNodes.map((p) => p.childNodes[0]);
  const range = { startContainer: first, startOffset: 6, endContainer: second, endOffset: 6, intersectsNode: () => true };
  const { blocks, places } = find.pieces([root], range);
  assert.deepEqual(blocks.map(text), ['words here.', 'Second']);
  assert.deepEqual(find.placeOf(places, { block: 0, from: 0, to: 5 }), { start: [first, 6], end: [first, 11] });
});

test('the voice for a language: the chosen one, else the best guess, never another language', () => {
  const all = [
    { voiceURI: 'a', name: 'Anna', lang: 'de-DE', default: true },
    { voiceURI: 'k', name: 'Katja Natural', lang: 'de_DE' },
    { voiceURI: 'j', name: 'Jonas', lang: 'de-AT' },
    { voiceURI: 'z', name: 'Zira', lang: 'en-US' },
  ];
  assert.equal(voices.voiceFor('de', all, {}, 'de-DE').voiceURI, 'k');
  assert.equal(voices.voiceFor('de', all, { de: 'j' }, 'de-DE').voiceURI, 'j');
  assert.equal(voices.voiceFor('de', all.slice(0, 1).concat(all[2]), {}, 'de-AT').voiceURI, 'j');
  assert.equal(voices.voiceFor('pl', all), null);
});

test('space and Esc stop the reading, not the typing', () => {
  const key = (name, target = null, more = {}) => m.stopsReading({ key: name, target, ...more });
  const box = (value) => Object.assign(new Element(), { value, closest: () => ({ value, matches: (s) => s === 'textarea' }) });
  const button = Object.assign(new Element(), { closest: () => ({ matches: () => false }) });
  assert.equal(key('Escape'), false);
  m.aloud.on = true;
  assert.equal(key('Escape'), true);
  assert.equal(key(' '), true);
  assert.equal(key(' ', box('')), true);
  assert.equal(key(' ', box('some words')), false);
  assert.equal(key(' ', button), false);
  assert.equal(key(' ', null, { ctrlKey: true }), false);
  m.aloud.on = false;
});
