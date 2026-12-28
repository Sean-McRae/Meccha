// Copy the browser builds of xterm.js and its addons into renderer/vendor so
// the renderer can load them as plain <script> tags (no bundler, no node
// integration in the window).
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const out = path.join(root, 'renderer', 'vendor');
fs.mkdirSync(out, { recursive: true });

const copies = [
  ['@xterm/xterm/lib/xterm.js', 'xterm.js'],
  ['@xterm/xterm/css/xterm.css', 'xterm.css'],
  ['@xterm/addon-fit/lib/addon-fit.js', 'addon-fit.js'],
  ['@xterm/addon-web-links/lib/addon-web-links.js', 'addon-web-links.js'],
];

for (const [from, to] of copies) {
  const src = path.join(root, 'node_modules', from);
  const dest = path.join(out, to);
  if (!fs.existsSync(src)) {
    // Some versions ship the browser build under dist/ or a .mjs name.
    const dir = path.join(root, 'node_modules', path.dirname(path.dirname(from)), path.basename(path.dirname(from)));
    const found = fs.existsSync(dir)
      ? fs.readdirSync(dir).filter((f) => f.endsWith('.js') || f.endsWith('.css'))
      : [];
    throw new Error(`Missing ${from} (have: ${found.join(', ') || 'nothing'}) — run npm install first`);
  }
  fs.copyFileSync(src, dest);
  console.log(`copied ${from} -> renderer/vendor/${to}`);
}
