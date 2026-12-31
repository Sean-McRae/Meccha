// icon('folder') → an SVG element. The list of icons is in
// scripts/build-icons.js; add a name there and run `npm run icons`.
import { ICONS } from './icon-data.js';

export function icon(name, size = 16, stroke = 1.75) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', size);
  svg.setAttribute('height', size);
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', stroke);
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  if (!ICONS[name]) console.warn(`No icon named ${name}`);
  svg.innerHTML = ICONS[name] || ''; // our own generated markup, never outside text
  return svg;
}
