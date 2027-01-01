// The window or page Meccha works in: its picture, with Meccha's own cursor.
import { h } from '../ui/dom.js';
import { foxMark } from '../brand.js';
import { toast } from '../ui/toast.js';

/** Meccha's cursor: a pointer whose tip is where it acts. */
function pointer() {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 20 24');
  svg.setAttribute('class', 'view-pointer');
  svg.setAttribute('aria-hidden', 'true');
  const shape = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  shape.setAttribute('d', 'M1.5 1.5v17l4.6-4 3 6.9 3.3-1.5-3-6.7h6.1z');
  svg.append(shape);
  return svg;
}

/** Where the mark stands, in percent of the picture; null when nowhere in it. */
export function markAt({ pointer, width, height }) {
  if (!Array.isArray(pointer) || !(width > 0) || !(height > 0)) return null;
  const [x, y] = pointer.map(Number);
  if (!(x >= 0 && y >= 0 && x <= width && y <= height)) return null;
  return { left: `${((x / width) * 100).toFixed(2)}%`, top: `${((y / height) * 100).toFixed(2)}%` };
}

/** { el, update(view) }: Meccha's cursor over a picture, hidden where it acts nowhere in it. */
export function cursorMark() {
  const el = h('span.view-mark', { hidden: true }, pointer(), h('span.view-fox', foxMark(16)));
  let clicked = null;
  return {
    el,
    update(view) {
      const at = view && markAt(view);
      el.hidden = !at;
      if (at) Object.assign(el.style, at);
      // The fox stays beside the cursor, on the side with room.
      el.classList.toggle('left', !!at && parseFloat(at.left) > 88);
      if (at && view.click && view !== clicked) el.append(h('span.view-click', { onanimationend: (ev) => ev.target.remove() }));
      clicked = view;
    },
  };
}

const pictures = new Map(); // path and size → data URL, the last few
async function load(path, size) {
  const key = `${size}:${path}`;
  if (pictures.has(key)) return pictures.get(key);
  const res = await window.meccha.thumbnail({ path, size }).catch(() => null);
  if (!res || !res.ok) return '';
  pictures.set(key, res.dataUrl);
  if (pictures.size > 12) pictures.delete(pictures.keys().next().value);
  return res.dataUrl;
}

/** { el, update(view) }: a picture that changes without a flash of nothing between. */
export function viewPicture({ size = 640 } = {}) {
  const img = h('img', { alt: '' });
  const mark = cursorMark();
  const el = h('div.view-picture', img, mark.el);
  let asked = 0;
  return {
    el,
    async update(view) {
      const mine = (asked += 1);
      // An act without a new picture: the one there stays, only the mark moves.
      const url = view.path ? await load(view.path, size) : img.src;
      if (url && url !== img.src) {
        // Shown once it can be drawn at once: nothing blinks between two pictures.
        const next = new Image();
        next.src = url;
        await next.decode().catch(() => {});
      }
      if (mine !== asked) return;
      el.classList.toggle('gone', !url);
      if (url) img.src = url;
      if (view.width > 0 && view.height > 0) el.style.aspectRatio = `${view.width} / ${view.height}`;
      mark.update(url ? view : null);
    },
  };
}

// The program says an act as what to do ("Click “Save”"); here it is done.
const DONE = {
  click: 'clicked', 'double-click': 'double-clicked', 'right-click': 'right-clicked', type: 'typed', open: 'opened', search: 'searched', go: 'went', point: 'pointed',
  fill: 'filled', choose: 'chose', press: 'pressed', hold: 'held', drag: 'dragged', scroll: 'scrolled', find: 'found', look: 'looked', read: 'read', take: 'took',
  wait: 'waited', run: 'ran', upload: 'uploaded', download: 'downloaded', release: 'released', swipe: 'swiped', move: 'moved', select: 'selected', set: 'set',
  switch: 'switched', close: 'closed', play: 'played', bring: 'brought', start: 'started', copy: 'copied', paste: 'pasted', focus: 'went to',
};
const PLACES = { computer: 'on your computer', browser: 'in the browser' };
const SEEN = { computer: 'Your screen', browser: 'A page in the browser' };
// It works on a screen of its own, which nobody else sees.
const OWN = 'on its own screen';

/** What was done and where, as somebody would tell it: "Clicked Save in the browser". */
export function viewWords(view) {
  const what = String(view.what || '').replace(/["“”]/g, '').replace(/ ?\[\d+\](?=,|$)/g, '').trim();
  const own = view.screen === 'own';
  const place = [view.app ? `in ${view.app}` : own ? '' : PLACES[view.source], own && OWN].filter(Boolean).join(' ');
  if (!what) return own ? [view.app, view.app ? OWN : 'Its own screen'].filter(Boolean).join(' ') : view.app || SEEN[view.source] || 'A picture';
  let known = true;
  const said = what.replace(/(^|, )([a-z-]+)/gi, (all, before, verb) => {
    const done = DONE[verb.toLowerCase()];
    if (!before) known = !!done;
    return done ? before + done : all;
  });
  const told = known ? said : `${what}${place ? ',' : ''}`;
  // "Looked at the page" says already where.
  return `${told.charAt(0).toUpperCase()}${told.slice(1)}${place && !(view.source === 'browser' && !view.app && /\bpage\b/.test(told)) ? ` ${place}` : ''}`;
}

/** Only this brings the window to the front, never Meccha by itself. null when it cannot be done. */
export function showWindowButton(view, chatId) {
  if (!view.window || !chatId || !window.meccha.liveShowWindow) return null;
  return h('button.btn.sm', { type: 'button', onclick: async () => {
    const res = await window.meccha.liveShowWindow({ chat: chatId, window: view.window }).catch(() => null);
    if (!res || !res.ok) toast((res && res.error) || 'This window is no longer there.', { tone: 'error' });
  } }, 'Show window');
}

/** The picture of a view in its own shape, as a button. What a click does is for the place it stands in to say. */
export function viewEl(view, { onclick, label = 'Show it large', size = 640 } = {}) {
  const picture = viewPicture({ size });
  const el = h('button.view-small', { type: 'button', onclick: () => onclick(el, view) }, picture.el);
  el.update = (next) => {
    view = next;
    el.setAttribute('aria-label', `${viewWords(next)}. ${label}`);
    picture.update(next);
  };
  el.update(view);
  return el;
}
