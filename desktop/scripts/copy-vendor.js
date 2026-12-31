// Copy the browser builds the window needs (xterm.js and its addons, the code
// highlighter, the two typefaces) into renderer/vendor. The renderer has no
// bundler and no Node access: it loads these files as they are.
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const modules = path.join(root, 'node_modules');
const out = path.join(root, 'renderer', 'vendor');
fs.mkdirSync(path.join(out, 'fonts'), { recursive: true });

const copies = [
  ['@xterm/xterm/lib/xterm.js', 'xterm.js'],
  ['@xterm/xterm/css/xterm.css', 'xterm.css'],
  ['@xterm/addon-fit/lib/addon-fit.js', 'addon-fit.js'],
  ['@xterm/addon-web-links/lib/addon-web-links.js', 'addon-web-links.js'],
  ['@xterm/addon-search/lib/addon-search.js', 'addon-search.js'],
  ['@xterm/addon-unicode11/lib/addon-unicode11.js', 'addon-unicode11.js'],
  ['@xterm/addon-webgl/lib/addon-webgl.js', 'addon-webgl.js'],
  ['@highlightjs/cdn-assets/highlight.min.js', 'highlight.js'],
];

for (const [from, to] of copies) {
  const src = path.join(modules, from);
  if (!fs.existsSync(src)) throw new Error(`Missing ${from}. Run npm install first.`);
  fs.copyFileSync(src, path.join(out, to));
}

// Typefaces: the package's own @font-face rules, with the files beside them.
let css = '';
for (const pkg of ['@fontsource-variable/geist', '@fontsource-variable/jetbrains-mono']) {
  const dir = path.join(modules, pkg);
  const rules = fs.readFileSync(path.join(dir, 'index.css'), 'utf8');
  css += rules.replace(/url\(\.\/files\/([^)]+)\)/g, (_, name) => {
    fs.copyFileSync(path.join(dir, 'files', name), path.join(out, 'fonts', name));
    return `url(fonts/${name})`;
  });
}
fs.writeFileSync(path.join(out, 'fonts.css'), css);

// Their licences travel with them, in the package too.
const parts = ['@xterm/xterm', '@highlightjs/cdn-assets', '@fontsource-variable/geist', '@fontsource-variable/jetbrains-mono', 'lucide-static'];
const licences = parts.map((pkg) => {
  const { version } = JSON.parse(fs.readFileSync(path.join(modules, pkg, 'package.json'), 'utf8'));
  return `${pkg} ${version}\n${'='.repeat(60)}\n\n${fs.readFileSync(path.join(modules, pkg, 'LICENSE'), 'utf8').trim()}\n`;
});
fs.writeFileSync(path.join(out, 'LICENSES.txt'), licences.join('\n\n'));

console.log(`renderer/vendor: ${copies.length} scripts and styles, ${fs.readdirSync(path.join(out, 'fonts')).length} font files`);
