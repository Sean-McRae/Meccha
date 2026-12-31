'use strict';

// Every colour the terminal writes words in can be read on its background.

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const css = fs.readFileSync(path.join(__dirname, '..', 'renderer', 'styles', 'tokens.css'), 'utf8');
const block = (selector) => css.slice(css.indexOf(`${selector} {`)).split('\n}')[0];
const read = (text, name) => (new RegExp(`${name}:\\s*([^;]+);`).exec(text) || [])[1];
const tokens = (dark) => (name) => (dark && read(block(":root[data-theme='dark']"), name)) || read(block(':root'), name);

const NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];
const ANSI = [...NAMES, ...NAMES.map((n) => `bright${n[0].toUpperCase()}${n.slice(1)}`)];

for (const dark of [false, true]) {
  const name = dark ? 'dark' : 'light';
  test(`${name}: words reach 4.5:1 on the terminal's background`, async () => {
    const { terminalTheme, contrast } = await import('../renderer/js/terminal-theme.js');
    const theme = terminalTheme(dark, tokens(dark));
    for (const key of ['foreground', ...ANSI]) {
      if (dark && key === 'black') continue; // a background; xterm lifts words in it, see below
      const ratio = contrast(theme[key], theme.background);
      assert.ok(ratio >= 4.5, `${key} ${theme[key]} is ${ratio.toFixed(2)}:1`);
    }
  });

  test(`${name}: selected and found words stay readable`, async () => {
    const { terminalTheme, findColours, contrast } = await import('../renderer/js/terminal-theme.js');
    const theme = terminalTheme(dark, tokens(dark));
    const found = findColours(dark);
    for (const back of [theme.selectionBackground, theme.selectionInactiveBackground, found.matchBackground, found.activeMatchBackground]) {
      const ratio = contrast(theme.foreground, back);
      assert.ok(ratio >= 4.5, `text on ${back} is ${ratio.toFixed(2)}:1`);
    }
  });

  test(`${name}: every colour of the theme is set`, async () => {
    const { terminalTheme } = await import('../renderer/js/terminal-theme.js');
    for (const [key, value] of Object.entries(terminalTheme(dark, tokens(dark)))) assert.ok(value, key);
  });
}

test('colours a program picks itself are lifted to the same contrast', async () => {
  const { MIN_CONTRAST } = await import('../renderer/js/terminal-theme.js');
  assert.ok(MIN_CONTRAST >= 4.5);
});
