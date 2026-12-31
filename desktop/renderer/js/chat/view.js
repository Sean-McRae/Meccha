// The window or page Meccha works in: its picture, with Meccha's own cursor. Small in a row, large in a dialog that follows the work.
import { h } from '../ui/dom.js';
import { openDialog } from '../ui/dialog.js';
import { icon } from '../ui/icon.js';
import { foxMark } from '../brand.js';
import { toast } from '../ui/toast.js';

const SOURCES = { computer: 'Your computer', browser: 'The browser' };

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
  const mark = h('span.view-mark', { hidden: true }, pointer(), h('span.view-fox', foxMark(16)));
  const el = h('div.view-picture', img, mark);
  let asked = 0;
  let clicked = null;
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
      const at = url && markAt(view);
      mark.hidden = !at;
      if (at) Object.assign(mark.style, at);
      // The fox stays beside the cursor, on the side with room.
      mark.classList.toggle('left', !!at && parseFloat(at.left) > 88);
      if (at && view.click && view !== clicked) mark.append(h('span.view-click', { onanimationend: (ev) => ev.target.remove() }));
      clicked = view;
    },
  };
}

export const viewWords = (view) => {
  const where = view.app || SOURCES[view.source] || 'The screen';
  return view.what ? `${where}: ${view.what}` : where;
};

/** Only this brings the window to the front, never Meccha by itself. null when it cannot be done. */
export function showWindowButton(view, chatId) {
  if (!view.window || !chatId || !window.meccha.liveShowWindow) return null;
  return h('button.btn.sm', { type: 'button', onclick: async () => {
    const res = await window.meccha.liveShowWindow({ chat: chatId, window: view.window }).catch(() => null);
    if (!res || !res.ok) toast((res && res.error) || 'This window is no longer there.', { tone: 'error' });
  } }, 'Show window');
}

let large = null; // the open dialog, told of new pictures

/** The picture large. `follow`: newer ones take its place while it is open. */
export function openView(view, { follow = false, views = null } = {}) {
  if (large) return;
  const picture = viewPicture({ size: 1920 });
  const words = h('p.view-words.selectable', { dir: 'auto', 'aria-live': 'polite' });
  let at = views ? views.indexOf(view) : -1;
  const show = (next) => {
    words.textContent = viewWords(next);
    picture.update(next);
  };
  const step = (by) => {
    if (!views || !views[at + by]) return;
    at += by;
    show(views[at]);
    arrows();
  };
  const many = !!views && views.length > 1;
  const arrow = (name, tip, by) => h('button.icon-btn', { type: 'button', dataset: { tip, tipSide: 'top' }, onclick: () => step(by) }, icon(name));
  const back = arrow('arrow-left', 'The one before', -1);
  const on = arrow('arrow-right', 'The next one', 1);
  const arrows = () => {
    back.disabled = at <= 0;
    on.disabled = !many || at >= views.length - 1;
  };
  arrows();
  const dialog = openDialog({
    label: 'What Meccha sees',
    className: 'view-large',
    body: [picture.el, h('div.view-foot', words, h('span.grow'), many ? [back, on] : null, h('button.btn', { type: 'button', autofocus: true, onclick: () => dialog.closeWith() }, 'Close'))],
    onClose: () => (large = null),
  });
  large = { follow, show };
  if (many) dialog.addEventListener('keydown', (ev) => ({ ArrowLeft: () => step(-1), ArrowRight: () => step(1) })[ev.key]?.());
  show(view);
}

/** A newer picture has come. */
export const followView = (view) => large && large.follow && large.show(view);

/** The small one, a button that opens the large. */
export function viewEl(view, { views = null, follow = false, size = 640 } = {}) {
  const picture = viewPicture({ size });
  let now = view;
  const el = h('button.view-small', { type: 'button', onclick: () => openView(now, { views, follow }) }, picture.el);
  el.update = (next) => {
    now = next;
    el.setAttribute('aria-label', `${viewWords(next)}. Show it large`);
    picture.update(next);
  };
  el.update(view);
  return el;
}
