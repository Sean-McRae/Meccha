'use strict';

// The fox at every size, on every surface, in place and in motion.

const { base } = require('./fixtures.js');

// Fills the window with a page of our own; `make` runs in the page.
const page = (make) => `(async () => {
  const brand = { ...(await import('./js/brand.js')), ...(await import('./js/fox.js')) };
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

const context = ({ foxMark, workingFox, sittingFox, h, root }) => {
  const at = (does, size) => {
    const fox = workingFox(size);
    fox.does(does);
    return fox.el;
  };
  const whole = () => {
    const fox = sittingFox();
    fox.comes();
    return fox.el;
  };
  const row = (...kids) => h('div', { style: { display: 'flex', alignItems: 'center', gap: '8px', font: '400 13px var(--sans)', color: 'var(--text)' } }, ...kids);
  root.append(
    h('div', { style: { height: '46px', padding: '0 14px', display: 'flex', alignItems: 'center', gap: '9px', background: 'var(--canvas)', borderBottom: '1px solid var(--line)', font: '600 13px var(--sans)', color: 'var(--text)' } }, foxMark(20), 'Meccha', h('span', { style: { color: 'var(--text-3)', fontWeight: '400' } }, 'atlas')),
    h(
      'div',
      { style: { display: 'grid', gridTemplateColumns: '1fr 1fr 1fr', padding: '32px', gap: '32px' } },
      h('div', { style: { display: 'grid', gap: '14px', alignContent: 'start' } }, row(foxMark(16), 'Beside small interface text'), row(at('use'), 'Reading src/dates.ts'), row(at('think'), 'Thinking'), row(at('wait'), 'Waiting for you'), row(foxMark(16, { mono: true }), 'One colour, as text')),
      ...[() => foxMark(72), whole].map((art, i) =>
        h('div', { style: { display: 'grid', justifyItems: 'center', gap: '12px', textAlign: 'center' } }, art(), h('div', { style: { font: '600 20px var(--sans)', color: 'var(--text)' } }, i ? 'What are we building?' : 'No chats yet'), h('div', { style: { font: '400 14px var(--sans)', color: 'var(--text-2)' } }, i ? 'Ask, or drop a file here.' : 'Start one, and it stays in this list.'))
      )
    )
  );
};

// Every state of the small fox, one round each, stopped at even steps.
const STATES = [['think', 3000], ['use', 840], ['listen', 3600], ['wait', 4000], ['done', 620]];
const states = (size) => `({ workingFox, h, root }) => {
  root.style.cssText += 'display:grid;gap:${size > 40 ? 26 : 12}px;padding:24px;align-content:start';
  for (const [name, ms] of ${JSON.stringify(STATES)}) {
    const row = h('div', { style: { display: 'flex', gap: '${size > 40 ? 22 : 16}px', alignItems: 'center' } }, h('span', { style: { width: '52px' } }, name));
    root.append(row);
    for (let i = 0; i < 12; i += 1) {
      const fox = workingFox(${size});
      row.append(fox.el);
      fox.does(name);
      for (const a of fox.el.getAnimations({ subtree: true })) { a.pause(); a.currentTime = (name === 'done' ? 0 : 260) + (ms * i) / 12; }
    }
  }
}`;

const sits = `({ sittingFox, h, root }) => {
  root.style.cssText += 'display:grid;gap:18px;padding:20px;align-content:start';
  const strip = (name, ms, set) => {
    const row = h('div', { style: { display: 'flex', gap: '14px', alignItems: 'center' } }, h('span', { style: { width: '40px' } }, name));
    root.append(row);
    for (let i = 0; i < 7; i += 1) {
      const fox = sittingFox();
      fox.el.style.cssText = 'width:140px;height:140px';
      row.append(fox.el);
      set(fox, i);
      for (const a of fox.el.getAnimations({ subtree: true })) if (!(a instanceof CSSTransition)) { a.pause(); a.currentTime = 260 + (ms * i) / 7; }
    }
  };
  strip('idle', 5200, (f) => { f.comes(); f.el.getAnimations().forEach((a) => a.cancel()); });
  strip('hover', 1680, (f) => f.el.dispatchEvent(new PointerEvent('pointerenter')));
  strip('listen', 3600, (f) => f.listens(true));
  strip('writes', 5200, (f) => { f.listens(false); f.reads(); });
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
  scene('brand-states', states(64), { size: '1130x520' }),
  scene('brand-states-small', states(22), { size: '560x230' }),
  scene('brand-sits', sits, { size: '1180x660' }),
];
