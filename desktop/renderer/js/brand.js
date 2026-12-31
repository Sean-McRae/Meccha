// The fox: Meccha's mark, drawn as SVG so it is sharp at every size.
// foxMark(size) → an SVG element; foxWorking(size) → the mark that moves
// while Meccha works.
const NS = 'http://www.w3.org/2000/svg';

export function foxMark(size = 20) {
  const svg = document.createElementNS(NS, 'svg');
  svg.setAttribute('viewBox', '0 0 32 32');
  svg.setAttribute('width', size);
  svg.setAttribute('height', size);
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('fox-mark');
  svg.innerHTML = '<path fill="var(--accent)" d="M4 4l8 5h8l8-5-1 13-11 11L5 17z"/>';
  return svg;
}

export const foxWorking = foxMark;
