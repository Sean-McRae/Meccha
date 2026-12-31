'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const keys = import('../renderer/js/ui/keys.js');

const press = (IS_MAC, key, code, more = {}) => ({ key, code, ctrlKey: !IS_MAC, metaKey: IS_MAC, shiftKey: false, altKey: false, ...more });

test('a shortcut goes by the letter, wherever the layout puts it', async () => {
  const { matches, IS_MAC } = await keys;
  const hit = (key, code, more) => ['mod+k', 'mod+b', 'mod+n', 'mod+j', 'mod+z', 'mod+f', 'mod+o', 'mod+comma', 'mod+slash'].filter((k) => matches(press(IS_MAC, key, code, more), k));
  assert.deepEqual(hit('k', 'KeyK'), ['mod+k']);
  assert.deepEqual(hit('k', 'KeyN'), ['mod+k'], 'Colemak: K lies on N');
  assert.deepEqual(hit('n', 'KeyJ'), ['mod+n'], 'Colemak: N lies on J');
  assert.deepEqual(hit('e', 'KeyK'), [], 'Colemak: E lies on K');
  assert.deepEqual(hit('b', 'KeyN'), ['mod+b'], 'Dvorak: B lies on N');
  assert.deepEqual(hit('x', 'KeyB'), [], 'Dvorak: X lies on B');
  assert.deepEqual(hit('z', 'Slash'), ['mod+z'], 'Dvorak: Z lies on the slash');
  assert.deepEqual(hit(';', 'KeyZ'), [], 'Dvorak: a sign on Z');
  assert.deepEqual(hit(',', 'KeyW'), ['mod+comma'], 'Dvorak: the comma lies on W');
  assert.deepEqual(hit('K', 'KeyK'), ['mod+k'], 'with Caps Lock');
});

test('alphabets without the letter go by the place of the key', async () => {
  const { matches, IS_MAC } = await keys;
  assert.ok(matches(press(IS_MAC, 'л', 'KeyK'), 'mod+k'));
  assert.ok(matches(press(IS_MAC, 'и', 'KeyB'), 'mod+b'));
  assert.ok(matches(press(IS_MAC, 'б', 'Comma'), 'mod+comma'));
  assert.ok(matches(press(IS_MAC, 'Ь', 'KeyM', { shiftKey: true }), 'mod+shift+m'));
  assert.ok(!matches(press(IS_MAC, 'л', 'KeyK'), 'mod+b'));
});

// ── Contrast of the tokens ───────────────────────────────────────────────

const css = fs.readFileSync(path.join(__dirname, '..', 'renderer', 'styles', 'tokens.css'), 'utf8');
const tokensOf = (selector) => {
  const from = css.indexOf(selector);
  return Object.fromEntries([...css.slice(from, css.indexOf('\n}', from)).matchAll(/--([\w-]+):\s*(#[0-9a-f]{6}|rgba\([^)]*\)|var\(--[\w-]+\));/g)].map((m) => [m[1], m[2]]));
};
const light = tokensOf(':root {');
const themes = { light, dark: { ...light, ...tokensOf(":root[data-theme='dark'] {") } };
const colour = (theme, name) => {
  const value = theme[name];
  if (value.startsWith('var')) return colour(theme, value.slice(6, -1));
  return value[0] === '#' ? [1, 3, 5].map((i) => parseInt(value.slice(i, i + 2), 16)).concat(1) : value.match(/[\d.]+/g).map(Number);
};
const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat(1);
const light255 = (c) => [0.2126, 0.7152, 0.0722].reduce((sum, share, i) => sum + share * (c[i] / 255 <= 0.04045 ? c[i] / 255 / 12.92 : ((c[i] / 255 + 0.055) / 1.055) ** 2.4), 0);
/** Contrast of a token on layers, back to front. */
const contrast = (theme, name, ...layers) => {
  const ground = layers.map((l) => colour(theme, l)).reduce((under, top) => over(top, under));
  const [a, b] = [light255(over(colour(theme, name), ground)), light255(ground)].sort((x, y) => y - x);
  return (a + 0.05) / (b + 0.05);
};

test('focus rings, control edges and words can be seen on every surface', () => {
  for (const [name, theme] of Object.entries(themes)) {
    const least = (ratio, token, ...layers) => {
      const got = contrast(theme, token, ...layers);
      assert.ok(got >= ratio, `${name}: ${token} on ${layers.join(' + ')} is ${got.toFixed(2)}, not ${ratio}`);
    };
    for (const surface of ['canvas', 'bg', 'raised', 'sunken', 'overlay']) {
      least(3, 'focus', surface, 'selected');
      least(3, 'line-control', surface);
      least(4.5, 'text-3', surface);
      least(4.5, 'text-2', surface, 'selected');
    }
    least(4.5, 'code-comment', 'sunken');
    for (const kind of ['add', 'del']) {
      least(4.5, 'code-comment', 'sunken', `diff-${kind}`, `diff-${kind}-word`);
      least(4.5, kind === 'add' ? 'ok' : 'danger', 'sunken', `diff-${kind}`);
    }
  }
});
