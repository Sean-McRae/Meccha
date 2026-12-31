// The fox: Meccha's mark, drawn as flat facets on a 32 grid so it is sharp at
// every size. The light comes from the top left, so the right half is the
// left one mirrored in darker shades.
//
//   foxMark(size, { mono })  the head; a plainer drawing up to 24px, mono takes
//                            the colour of the text around it
//   foxWorking(size)         the head while Meccha works: light goes around
//                            its facets, now and then it blinks or flicks an ear
//   foxHero(size)            the whole fox, sitting, for first run and empty screens
//
// scripts/build-brand.js makes the app icon and the installer art from DRAWINGS.

const NS = 'http://www.w3.org/2000/svg';

// The fox keeps its own colours in both themes.
const C = {
  coat: ['#8ff0e2', '#74e2d5', '#5bd0c5', '#46b9b3', '#3a9ea1', '#2f8a90', '#266f78'],
  white: ['#ffffff', '#edf0f4', '#dfe5eb', '#c3ccd8', '#a9b4c2', '#93a0b1'],
  amber: ['#f6bd74', '#f2ae62', '#d98b48', '#b0663a'],
  mask: ['#4a5a70', '#3a475d', '#2a354a'],
  ink: '#141c28',
  glow: ['#c4fff7', '#5fe6d8'],
};

const n = (x) => String(+x.toFixed(2));
const mirror = (axis, points) => points.split(' ').map((p) => p.split(',')).map(([x, y]) => `${n(2 * axis - x)},${y}`).join(' ');
// What lights up in turn while Meccha works; `at` is its place in the round.
const light = (at, points, fill = '#dcfff9') => facet(fill, points, `fox-light at-${at}`);
// The hair of stroke closes the seams between neighbours.
const facet = (fill, points, cls = '') => `<polygon${cls && ` class="${cls}"`} points="${points}" fill="${fill}" stroke="${fill}" stroke-width=".14" stroke-linejoin="round"/>`;
const pair = (axis) => (left, right, points) => facet(left, points) + facet(right, mirror(axis, points));
const both = pair(16);
const g = (cls, ...inner) => `<g class="${cls}">${inner.join('')}</g>`;

const [c0, c1, c2, c3, c4, c5] = C.coat;
const [w0, w1, w2, w3, w4, w5] = C.white;
const [, a1, a2, a3] = C.amber;
const [m0, m1, m2] = C.mask;

const EAR_LIGHT = '4.4,.6 13,9.6 10.6,11.8';
// The rest of the round: brow, brow, cheek, jaw, jaw, cheek.
const BROW = '9,11.4 13,9.4 16,9 13.6,15.4 9.2,13.6';
const CHEEK = '3.4,14.4 9,11.4 9.2,13.6 5.6,16 5.2,18.6 6.4,21.4 1,19.6';
const JAW = '1,19.6 6.4,21.5 12.6,27.4 16,28.4 16,31.2 14,30.6 6.4,25';
const lights = light(1, BROW) + light(2, mirror(16, BROW)) + light(4, mirror(16, CHEEK)) + light(5, mirror(16, JAW), C.glow[1]) + light(6, JAW, C.glow[1]) + light(7, CHEEK);

function ear(right) {
  const f = (left, dark, points) => facet(right ? dark : left, right ? mirror(16, points) : points);
  return g(
    right ? 'fox-ear fox-ear-r' : 'fox-ear fox-ear-l',
    f('#4fc3bb', c5, '4.4,.6 13,9.6 9,15.4 3.4,14.8'),
    f(c0, '#4fc3bb', '4.4,.6 13,9.6 10.6,11.8'),
    f(a1, a2, '5.3,4.6 10,11.2 7.6,14.4 4.6,13.2'),
    f('#cf7c42', a3, '10,11.2 7.6,14.4 7,10.8'),
    right ? light(3, mirror(16, EAR_LIGHT)) : light(0, EAR_LIGHT)
  );
}

const eye = (x) =>
  `<g class="fox-eye"><ellipse cx="${x}" cy="17.95" rx="1.75" ry="1.8" fill="${C.glow[1]}"/><ellipse class="fox-glow" cx="${x}" cy="18" rx="1.15" ry="1.2" fill="${C.glow[0]}"/></g>`;

const face =
  // Jaw, cheeks
  both(w3, w5, '1,19.6 9,20.4 16,28 16,31.2 14,30.6 6.4,25') +
  both(w0, w2, '6,20 14.2,19 14,28.6 12.6,27.4 6.6,22.8') +
  both('#e6ebf0', '#c0c9d5', '3.6,20.6 6.6,21.2 7.4,23.4') +
  // Coat
  both(c2, c4, '3.4,14.4 9,11.4 9.2,13.6 5.6,16 5.2,18.6 6.4,21.4 1,19.6') +
  both(c1, '#45b3b0', '9,11.4 13,9.4 16,9 13.6,15.4 9.2,13.6') +
  both('#4fc3bb', c5, '1,19.6 5.2,18.4 10.2,21.2 6.4,21.6') +
  // Muzzle
  both(w0, w1, '12.4,21 14,19.4 16,23 16,29 12.6,27.4') +
  both('#dde3ea', '#b9c3cf', '12.6,27.4 14.6,27.2 16,28.4 16,31.2 14,30.6') +
  facet(c0, '16,9 13.6,15.4 14.2,20 14.6,24.8 16,25.6') +
  facet(c2, '16,9 18.4,15.4 17.8,20 17.4,24.8 16,25.6') +
  // Mask, nose
  both(m0, m1, '9.2,13.6 13.6,15.4 14.3,19.8 10.2,21.2 5.2,18.6 5.6,16') +
  facet(C.ink, '13.8,24.8 18.2,24.8 17.6,27.2 16,28.5 14.4,27.2') +
  facet(m1, '14.5,25.2 16,25.2 15.6,25.9 14.8,25.9');

const eyes =
  both(C.ink, C.ink, '6.4,16.8 8.6,15.6 11.8,16.2 13.6,19.6 11.6,20.3 8.8,19.8') +
  eye(10.4) +
  eye(21.6) +
  // Eyelids: a sliver when open, over the eye in a blink
  g('fox-lid', both(m0, m1, '6.2,16.9 8.6,15.4 11.9,15.8 13.7,19.4 12,16.6 8.8,16.2')) +
  g('fox-blink', both(m0, m1, '6.2,16.8 8.6,15.4 11.9,15.9 13.8,19.7 11.6,20.5 8.7,20'), both(C.ink, C.ink, '6.3,17 8.8,19.1 11.5,19.7 13.8,19.2 11.6,20.6 8.6,20.1'));

const mark = ear(false) + ear(true) + g('fox-face', face, lights, eyes);

// Up to 24px: fewer, larger planes with their edges near whole pixels.
const smallEar = (right) => {
  const f = (left, dark, points) => facet(right ? dark : left, right ? mirror(16, points) : points);
  return g(right ? 'fox-ear fox-ear-r' : 'fox-ear fox-ear-l', f(c2, c4, '4,0 13,9.6 9,15 3,15'), f(c0, '#4fc3bb', '4,0 13,9.6 10.6,11.6'), f(a1, a2, '5.2,5 9.8,11.4 5,13.4'), right ? light(3, mirror(16, EAR_LIGHT)) : light(0, EAR_LIGHT));
};
const small =
  smallEar(false) +
  smallEar(true) +
  g(
    'fox-face',
    both('#b9c4d1', w5, '1,19.6 9,19 16,28 16,31.6 14,31'),
    both(w0, '#e9edf2', '5,20 14.4,18 16,22 16,30.2 13.4,28.8'),
    both(c2, c4, '3,14.4 9,11 10,21 6,21.8 1,19.6'),
    both(c1, '#45b3b0', '9,11.2 13,9.2 16,9 14,18 9,15'),
    facet(c0, '16,9 13.8,15 14,24 16,25'),
    facet(c2, '16,9 18.2,15 18,24 16,25'),
    lights,
    both('#1f2a3d', '#1f2a3d', '8,14 13.8,15.8 14.2,20.2 10.4,20.8 5.4,18'),
    g('fox-glow', both('#8ffbec', '#8ffbec', '9.8,16.1 11.8,16.1 12.1,18.1 10.1,18.1')),
    facet(C.ink, '13.8,24.4 18.2,24.4 17.8,27.4 16,28.8 14.2,27.4')
  );

// One colour: the whole head, with inner ears, eyes and cheeks cut out.
const cut = (points) => `M${points.replace(/ /g, 'L')}Z`;
const cutBoth = (points) => cut(points) + cut(mirror(16, points));
const mono = `<path fill="currentColor" fill-rule="evenodd" d="${cut('4.2,.6 12.8,9.4 16,8.8 19.2,9.4 27.8,.6 28.8,14.6 31,19.6 25.6,25 18,30.6 16,31.2 14,30.6 6.4,25 1,19.6 3.2,14.6')}${cutBoth('5.9,5.4 10,11 6,13.4')}${cutBoth('6.8,17.2 9.4,15.6 12.6,18.2 9.8,19.2')}${cutBoth('5,21.4 10.4,21.8 13.4,20.2 13.8,26.4 15,28.4 14.2,28.7 7.4,23.8')}"/>`;

// The whole fox, sitting, on a 96 grid. The head is the mark at 1.7 times.
const b48 = pair(48);
const HEAD = 'translate(20.8 1) scale(1.7)';
const tail = g(
  'fox-tail',
  facet(C.coat[6], '33,92 22,94.5 12,91.5 21,82 30,84'),
  facet(c4, '21,82 12,91.5 5,83 3.6,72 12.5,73.5'),
  facet(c5, '30,84 21,82 19.5,72 24,75'),
  facet(c2, '3.6,72 12.5,73.5 21,82 19.5,72 17,63.5 5.4,62.5'),
  facet(c1, '3.6,72 12.5,73.5 11,63 5.4,62.5'),
  facet(w2, '5.4,62.5 11,63 17,63.5 14.6,56 9.6,54'),
  facet('#f4f6f8', '9.6,54 14.6,56 21,43 14,47.5'),
  facet(w3, '14.6,56 17,63.5 19.4,54 21,43')
);
const body =
  // Neck, back
  facet(C.mask[2], '36,44 60,44 59,54 48,60 37,54') +
  b48(c2, c4, '35.4,48 32.4,56 30,70 36,75 48,75 48,58') +
  b48(c1, '#45b3b0', '35.4,48 32.4,56 38,64 43,56') +
  // Chest
  facet(w1, '39.5,54 48,60 48,80 41,72') +
  facet(w2, '56.5,54 48,60 48,80 55,72') +
  facet(w0, '39.5,54 48,60 48,71 40,65') +
  // Haunches and hind feet
  b48(c3, c5, '30.6,68 25.6,74.5 22,83.5 22.8,93.4 38,93.4 39.6,82 37,73') +
  b48(c2, c4, '30.6,68 25.6,74.5 22,83.5 30.5,81.5 37,73') +
  b48(w1, w3, '24,89.6 34,89.6 36.4,94.6 22.4,94.6') +
  b48(w3, w5, '22.9,92.8 35.6,92.8 36.4,94.6 22.4,94.6') +
  // Front legs
  facet(C.coat[6], '45,76 51,76 50,93.4 46,93.4') +
  b48(c1, c3, '36.6,66 41,71.6 47.2,79 46.4,91 39,91 37,78') +
  b48(c2, c4, '36.6,66 37,78 39,91 41.6,91 41,71.6') +
  b48(a1, a2, '38.4,87.4 46.8,87.4 46.8,89.6 38.7,89.6') +
  b48(w0, w2, '38.6,89.4 46.6,89.4 47.4,94.6 36.8,94.6') +
  b48(w3, w5, '37.3,92.8 47.1,92.8 47.4,94.6 36.8,94.6') +
  // Collar
  b48(a1, a2, '35.4,46.6 48,60 48,66 34.4,52') +
  b48('#fbd6a0', a1, '35.4,46.6 48,60 48,61.3 35.1,47.9') +
  facet(C.ink, '48,59 51,62.4 48,67.6 45,62.4') +
  facet(C.glow[1], '48,60.4 49.9,62.6 48,66 46.1,62.6') +
  facet(C.glow[0], '48,60.4 48,66 46.1,62.6');
const hero = tail + g('fox-body', body) + `<g transform="${HEAD}">${g('fox-head', mark)}</g>`;

// Static markup without ids, so any number can be on a page.
export const DRAWINGS = { mark, small, mono, hero };

const VIEW = { hero: '-3 0 96 96' };
const drawn = new Map();

function draw(name, size, cls) {
  if (!drawn.has(name)) {
    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('viewBox', VIEW[name] || '0 0 32 32');
    svg.setAttribute('aria-hidden', 'true');
    svg.setAttribute('focusable', 'false');
    svg.innerHTML = DRAWINGS[name];
    drawn.set(name, svg);
  }
  const svg = drawn.get(name).cloneNode(true);
  svg.setAttribute('width', size);
  svg.setAttribute('height', size);
  svg.setAttribute('class', cls);
  return svg;
}

const forSize = (size) => (size <= 24 ? 'small' : 'mark');

export function foxMark(size = 20, { mono: oneColour = false } = {}) {
  return draw(oneColour ? 'mono' : forSize(size), size, 'fox-mark');
}

export function foxWorking(size = 20) {
  const name = forSize(size);
  return draw(name, size, `fox-mark fox-working fox-${name}`);
}

export function foxHero(size = 120) {
  return draw('hero', size, 'fox-mark fox-hero');
}
