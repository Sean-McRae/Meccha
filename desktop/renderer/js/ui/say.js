// What a screen reader hears without the focus moving. A region is only heard
// when it was there before its words, and only inside the dialog on top: the
// page has one from the start and every dialog brings its own.
import { h } from './dom.js';

/** Where things above the page belong now: the dialog on top, or the page. */
export const topLayer = () => [...document.querySelectorAll('dialog[open]')].pop() || document.body;

export const liveRegion = () => h('div.sr-only.live', { 'aria-live': 'polite' });

export function say(text) {
  const layer = topLayer();
  let region = [...layer.children].find((el) => el.classList.contains('live'));
  if (!region) layer.append((region = liveRegion()));
  const line = h('div', text);
  region.append(line);
  setTimeout(() => line.remove(), 8000);
}

if (typeof document !== 'undefined' && document.body) document.body.append(liveRegion());
