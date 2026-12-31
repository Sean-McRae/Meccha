const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/chat/ansi.js');

test('text without colours comes through as it is, line by line', async () => {
  const { parseAnsi, plainText } = await load();
  assert.deepEqual(parseAnsi('one\ntwo\r\nthree'), [[{ text: 'one' }], [{ text: 'two' }], [{ text: 'three' }]]);
  assert.equal(plainText(parseAnsi('\n\n  a\n\nb\n\n')), '  a\n\nb');
  assert.equal(plainText(parseAnsi(null)), '');
});

test('colours and weights start and end where they should', async () => {
  const { parseAnsi } = await load();
  const [line] = parseAnsi('\x1b[1;31mfailed\x1b[0m 3 \x1b[38;5;245mtests\x1b[39m \x1b[38;2;10;20;30mhere\x1b[m');
  assert.deepEqual(line.map((s) => [s.text, s.fg || null, !!s.bold]), [
    ['failed', 'red', true],
    [' 3 ', null, false],
    ['tests', '#8a8a8a', false],
    [' ', null, false],
    ['here', '#0a141e', false],
  ]);
  assert.equal(parseAnsi('\x1b[94mx')[0][0].fg, 'brightBlue');
});

test('a line drawn again in place shows its last state only', async () => {
  const { parseAnsi, plainText } = await load();
  assert.equal(plainText(parseAnsi('10%\r50%\r100%\ndone')), '100%\ndone');
  assert.equal(plainText(parseAnsi('working\x1b[2K\rfinished')), 'finished');
  assert.equal(plainText(parseAnsi('kept\r\nnext')), 'kept\nnext');
  assert.equal(plainText(parseAnsi('kept\r')), 'kept');
});

test('nothing of an escape sequence reaches the page', async () => {
  const { parseAnsi, plainText } = await load();
  assert.equal(plainText(parseAnsi('\x1b[?25la\x1b[?25h\x1b]0;title\x07b\x1b(Bc\x07d\x1b')), 'abcd');
  assert.ok(!plainText(parseAnsi('a\x1b[31')).includes('\x1b'));
  const [[link]] = parseAnsi('\x1b]8;;https://example.org/a\x1b\\page\x1b]8;;\x1b\\');
  assert.deepEqual(link, { text: 'page', href: 'https://example.org/a' });
  assert.equal(parseAnsi('\x1b]8;;file:///c:/x\x07page\x1b]8;;\x07')[0][0].href, undefined);
});

test('mixed colours can be read in both themes', async () => {
  const { pieceLook, readable } = await load();
  const { contrast } = await import('../renderer/js/terminal-theme.js');
  for (const fg of ['#ffff88', '#101030', '#777777', '#e07a5f', '#62cdbd']) {
    const { vars } = pieceLook({ fg });
    assert.ok(contrast(vars['--l'], '#f3f3f0') >= 4.5, `${fg} in light`);
    assert.ok(contrast(vars['--d'], '#171919') >= 4.5, `${fg} in dark`);
  }
  assert.equal(readable('#000000', '#ffffff'), '#000000');
  assert.deepEqual(pieceLook({ fg: 'red', bold: true }), { classes: ['ansi-bold', 'ansi-fg'], vars: { '--l': 'var(--ansi-red)', '--d': 'var(--ansi-red)' } });
});
