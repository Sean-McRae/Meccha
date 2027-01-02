// Meccha's logo: three pairs of bars around a point. It stands for the product:
// the app icon, the installer, the sidebar, About. The fox (brand.js) is who one
// talks to: new chats, work, voice.
//
//   logoMark(size)   in the colours of the theme; a plainer drawing up to 24px
//
// scripts/build-brand.js makes the app icon and the installer art from LOGO.

const NS = 'http://www.w3.org/2000/svg';

// On a 100 grid. Bars are filled and have a round stroke of 5 in the same colour.
export const LOGO = {
  full: {
    bars: 'M8 45.5L14 50.5V77.5L8 71.5ZM92 45.5L86 50.5V77.5L92 71.5ZM23 12.5L29 20.5V88.5L23 83.5ZM77 12.5L71 20.5V88.5L77 83.5ZM38.5 38.5L44.5 44.5V63.5L38.5 68.5ZM61.5 38.5L55.5 44.5V63.5L61.5 68.5Z',
    dot: [50, 82, 6.6],
  },
  small: {
    bars: 'M11 10.5L23 20.5V85.5L11 79.5ZM89 10.5L77 20.5V85.5L89 79.5ZM33.5 38.5L45.5 46.5V59.5L33.5 63.5ZM66.5 38.5L54.5 46.5V59.5L66.5 63.5Z',
    dot: [50, 81, 9],
  },
};

/** Its markup in two colours, without ids. */
export function logoShapes({ bars, dot: [x, y, r] }, colour, point) {
  return `<path d="${bars}" fill="${colour}" stroke="${colour}" stroke-width="5" stroke-linejoin="round"/><circle cx="${x}" cy="${y}" r="${r}" fill="${point}"/>`;
}

export function logoMark(size = 20) {
  const svg = document.createElementNS(NS, 'svg');
  for (const [name, value] of Object.entries({ viewBox: '0 0 100 100', width: size, height: size, class: 'logo-mark', 'aria-hidden': 'true', focusable: 'false' })) svg.setAttribute(name, value);
  svg.innerHTML = logoShapes(size <= 24 ? LOGO.small : LOGO.full, 'var(--logo)', 'var(--logo-point)');
  return svg;
}
