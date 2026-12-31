// Two stylesheets that give the same class a look of its own change each
// other's page without a word. Each class has one home.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const DIR = path.join(__dirname, '..', 'renderer', 'styles');

test('a class has its look in one stylesheet', () => {
  const homes = new Map();
  for (const file of fs.readdirSync(DIR).filter((f) => f.endsWith('.css'))) {
    const css = fs.readFileSync(path.join(DIR, file), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    for (const [, name] of css.matchAll(/^\.([\w-]+)(?=\s*[,{])/gm)) homes.set(name, (homes.get(name) || new Set()).add(file));
  }
  assert.deepEqual([...homes].filter(([, files]) => files.size > 1).map(([name, files]) => `.${name}: ${[...files].join(', ')}`), []);
});
