'use strict';

// The fox at every size, on every surface, in place and in motion.

const { base } = require('./fixtures.js');

// Fills the window with a page of our own; `make` runs in the page.
const page = (make) => `(async () => {
  const brand = await import('./js/brand.js');
  const { h } = await import('./js/ui/dom.js');
  const root = h('div', { style: { position: 'fixed', inset: '0', zIndex: '1000', background: 'var(--bg)', overflow: 'hidden', font: '500 11px var(--sans)', color: 'var(--text-3)' } });
  document.body.append(root);
  (${make})({ ...brand, h, root });
})()`;

const sheet = ({ foxMark, h, root }) => {
  root.style.display = 'grid';
  root.style.gridTemplateColumns = '1fr 1fr 1fr';
  const sizes = [16, 18, 20, 24, 28, 32, 40, 48, 64, 96];
  for (const surface of ['--bg', '--canvas', '--raised']) {
    const col = h('div', { style: { background: `var(${surface})`, padding: '20px', display: 'grid', gridTemplateColumns: '58px 100px 100px 100px', gap: '12px', alignItems: 'center', alignContent: 'start' } });
    col.append(h('span', surface), h('span', 'mark'), h('span', 'one colour'), h('span', 'accent'));
    for (const s of sizes) {
      const accent = h('span', { style: { color: 'var(--accent)' } }, foxMark(s, { mono: true }));
      const quiet = h('span', { style: { color: 'var(--text-2)' } }, foxMark(s, { mono: true }));
      col.append(h('span.tnum', String(s)), foxMark(s), quiet, accent);
    }
    root.append(col);
  }
};

const context = ({ foxMark, foxWorking, foxHero, h, root }) => {
  const row = (...kids) => h('div', { style: { display: 'flex', alignItems: 'center', gap: '8px', font: '400 13px var(--sans)', color: 'var(--text)' } }, ...kids);
  root.append(
    h('div', { style: { height: '46px', padding: '0 14px', display: 'flex', alignItems: 'center', gap: '9px', background: 'var(--canvas)', borderBottom: '1px solid var(--line)', font: '600 13px var(--sans)', color: 'var(--text)' } }, foxMark(20), 'Meccha', h('span', { style: { color: 'var(--text-3)', fontWeight: '400' } }, 'atlas')),
    h(
      'div',
      { style: { display: 'grid', gridTemplateColumns: '1fr 1fr 1fr', padding: '32px', gap: '32px' } },
      h('div', { style: { display: 'grid', gap: '14px', alignContent: 'start' } }, row(foxMark(16), 'Beside small interface text'), row(foxWorking(16), 'Reading src/dates.ts'), row(foxWorking(20), 'Running the tests, 12 s'), row(foxWorking(28), 'Working'), row(foxMark(16, { mono: true }), 'One colour, as text')),
      ...[() => foxMark(72), () => foxHero(144)].map((art, i) =>
        h('div', { style: { display: 'grid', justifyItems: 'center', gap: '12px', textAlign: 'center' } }, art(), h('div', { style: { font: '600 20px var(--sans)', color: 'var(--text)' } }, i ? 'What are we building?' : 'No chats yet'), h('div', { style: { font: '400 14px var(--sans)', color: 'var(--text-2)' } }, i ? 'Ask, or drop a file here.' : 'Start one, and it stays in this list.'))
      )
    )
  );
};

// One round of the motion, stopped at even steps.
const strip = (kind, size, steps, span) => `({ ${kind}, h, root }) => {
  root.style.cssText += 'display:flex;flex-wrap:wrap;gap:24px;padding:24px;align-content:start';
  for (let i = 0; i < ${steps}; i += 1) {
    const t = (${span} * i) / ${steps};
    const fox = ${kind}(${size});
    root.append(h('div', fox, h('div.tnum', (t / 1000).toFixed(2) + ' s')));
    for (const a of fox.getAnimations({ subtree: true })) { a.pause(); a.currentTime = t; }
  }
}`;

const scene = (name, make, extra = {}) => ({
  name,
  state: base(),
  size: '1320x860',
  ...extra,
  async run({ js, wait, shot }) {
    await js(page(make));
    await wait(150);
    await shot();
  },
});

module.exports = [
  scene('brand-sheet', sheet),
  scene('brand-context', context, { size: '1100x420' }),
  scene('brand-context-calm', context, { size: '1100x420', prefs: { motion: 'reduced' } }),
  scene('brand-working', strip('foxWorking', 96, 32, 5600), { size: '1000x620' }),
  scene('brand-working-small', strip('foxWorking', 20, 32, 5600), { size: '760x240' }),
  scene('brand-hero', strip('foxHero', 280, 3, 7000), { size: '960x360' }),
];
