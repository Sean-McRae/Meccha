// The pictures a chat's steps brought: which there are, a small copy beside a
// closed row, and the way to the large view.
//
//   picturesOf(block, root)   → the pictures of one step, the newest last
//   chatPictures(chat)        → those of the whole chat, in its order
//   thumb({ pictures })       → { el, update(pictures) }, a button for a row
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openLarge } from './large.js';
import { describeStep } from './tools.js';
import { markAt, viewWords } from './view.js';
import { webPicture } from './web.js';

const IMAGE = /\.(png|jpe?g|gif|webp|bmp|avif)$/i;
const WHOLE = /^([a-z]:)?[\\/]/i;

export const isPicture = (path) => IMAGE.test(String(path || ''));

/** The file a step read, as a whole path. */
const fileOf = (step, root) => (!isPicture(step.path) ? '' : WHOLE.test(step.path) || !root ? step.path : `${root.replace(/[\\/]+$/, '')}/${step.path}`);

/**
 * { path, file, source, width, height, pointer, click, at, words }: `path` is
 * the picture as Meccha saw it, `file` what "Open file" opens.
 */
export function picturesOf(block, root = '') {
  if (!block || block.type !== 'tool') return [];
  const out = [];
  const views = (block.views || []).filter((v) => v.path);
  let step = null;
  const said = () => {
    step = step || describeStep(block, root);
    return `${step.done} ${step.target}`.trim();
  };
  for (const view of views) {
    const own = view.source === 'step' && !view.helper;
    const picture = { ...view, file: view.path, words: own ? said() : viewWords(view), blockId: block.id };
    if (own) picture.file = fileOf(step, root) || view.path;
    if (view.helper) picture.words = `${view.helper}: ${picture.words}`;
    // An act on the picture that is there already is no new picture.
    if (out.length && out[out.length - 1].path === view.path) out[out.length - 1] = picture;
    else out.push(picture);
  }
  // A search in Meccha's own browser, as it looked there.
  for (const it of block.web || []) if (it.picture) out.push(webPicture(it, block.id));
  if (!out.length && block.name === 'Read' && block.status === 'ok') {
    said();
    const file = fileOf(step, root);
    const [, width, height] = /, (\d+)x(\d+) pixels/.exec(block.result || '') || [];
    if (file) out.push({ path: file, file, source: 'step', width: Number(width) || 0, height: Number(height) || 0, pointer: null, click: false, at: block.endedAt || 0, words: said(), blockId: block.id });
  }
  return out;
}

export const chatPictures = (chat) => ((chat && chat.messages) || []).flatMap((msg) => (msg.blocks || []).flatMap((b) => picturesOf(b, chat.workspace || '').map((p) => (p.at ? p : { ...p, at: msg.endedAt || msg.startedAt || 0 }))));

// ── Small copies ─────────────────────────────────────────────────────────
// Read, made small and packed by the browser's own threads, a few at a time,
// and only for rows in sight. What stays in memory is the small copy.

const AT_ONCE = 3;
const KEPT = 600;
const small = new Map(); // key → blob: address, the least used first
const making = new Map(); // key → promise
const waiting = [];
let busy = 0;

export async function readPicture(path) {
  const res = await window.meccha.picture({ path }).catch(() => null);
  return res && res.ok ? new Blob([res.bytes], { type: res.type }) : null;
}

/**
 * The part of a picture a small copy of this shape shows: where Meccha acted
 * in it, near enough to know it again, else as much as there is room for.
 */
export function partOf({ width, height, pointer }, shape) {
  const most = Math.min(width, height * shape);
  const acted = !!markAt({ pointer, width, height });
  const w = acted ? Math.min(most, Math.max(width * 0.36, 360)) : most;
  const h2 = w / shape;
  const at = acted ? { x: pointer[0], y: pointer[1] } : { x: width / 2, y: h2 / 2 + (height - h2) * 0.25 };
  const place = (middle, length, all) => Math.min(all - length, Math.max(0, middle - length / 2));
  return { x: place(at.x, w, width), y: place(at.y, h2, height), width: w, height: h2 };
}

async function makeSmall(picture, w, h2) {
  const blob = await readPicture(picture.path);
  if (!blob) return '';
  if (blob.type === 'image/svg+xml') return URL.createObjectURL(blob);
  let { width, height } = picture;
  if (!(width > 0 && height > 0)) {
    const whole = await createImageBitmap(blob);
    ({ width, height } = whole);
    whole.close();
  }
  const part = partOf({ width, height, pointer: picture.pointer }, w / h2);
  const bitmap = await createImageBitmap(blob, Math.round(part.x), Math.round(part.y), Math.max(1, Math.round(part.width)), Math.max(1, Math.round(part.height)), { resizeWidth: w, resizeHeight: h2, resizeQuality: 'high' });
  const canvas = new OffscreenCanvas(w, h2);
  canvas.getContext('bitmaprenderer').transferFromImageBitmap(bitmap);
  return URL.createObjectURL(await canvas.convertToBlob());
}

function next() {
  // The row that came into sight last is the one that is looked at.
  while (busy < AT_ONCE && waiting.length) {
    const run = waiting.pop();
    busy += 1;
    run().finally(() => {
      busy -= 1;
      next();
    });
  }
}

/** The address of the small copy, '' when the picture is gone. */
function smallCopy(picture, width, height) {
  const key = `${width}x${height} ${(picture.pointer || []).join()} ${picture.path}`;
  const have = small.get(key);
  if (have !== undefined) {
    small.delete(key);
    small.set(key, have);
    return Promise.resolve(have);
  }
  if (!making.has(key)) {
    making.set(key, new Promise((resolve) => {
      waiting.push(async () => {
        const url = await makeSmall(picture, width, height).catch(() => '');
        making.delete(key);
        if (url) small.set(key, url);
        if (small.size > KEPT) {
          const [oldest, address] = small.entries().next().value;
          small.delete(oldest);
          URL.revokeObjectURL(address);
        }
        resolve(url);
      });
      next();
    }));
  }
  return making.get(key);
}

const seen = new WeakMap(); // element → what to do once it is in sight
let watcher = null;
function onceInSight(el, run) {
  watcher = watcher || new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      watcher.unobserve(entry.target);
      const then = seen.get(entry.target);
      seen.delete(entry.target);
      if (then) then();
    }
  }, { scrollMargin: '400px' });
  seen.set(el, run);
  watcher.unobserve(el);
  watcher.observe(el);
}

const keyOf = ({ path, pointer }) => `${path} ${pointer || ''}`;

/**
 * The newest picture of a row, small and beside it, "+3" when there are more.
 * Its room is there from the start, and a newer one takes its place without a
 * blink. `all()`: the pictures one can go through in the large view.
 */
export function thumb({ all = null, large = false } = {}) {
  const img = h('img', { alt: '', draggable: 'false', hidden: true });
  const box = h('span.pic-box', icon('image', 14), img);
  const more = h('span.pic-more.tnum', { 'aria-hidden': 'true' });
  const el = h('button.pic', { type: 'button', class: large ? 'line' : '' }, box, more);
  let list = [];
  let key = '';
  const [width, height] = large ? [60, 36] : [44, 26];
  const draw = async (picture) => {
    const ratio = Math.min(3, window.devicePixelRatio || 1);
    const url = await smallCopy(picture, Math.round(width * ratio), Math.round(height * ratio));
    if (keyOf(picture) !== key) return;
    if (url) {
      img.src = url;
      await img.decode().catch(() => {});
      if (keyOf(picture) !== key) return;
      img.hidden = false;
    } else {
      img.hidden = true;
      box.firstChild.replaceWith(icon('image-off', 14));
    }
  };
  el.addEventListener('click', () => {
    const now = list[list.length - 1];
    if (now) openLarge(now, { pictures: all || (() => list), from: el });
  });
  return {
    el,
    update(pictures) {
      list = pictures;
      el.hidden = !list.length;
      if (!list.length) return;
      const now = list[list.length - 1];
      more.textContent = list.length > 1 ? `+${list.length - 1}` : '';
      const label = `${now.words}. Show the picture large${list.length > 1 ? `, ${list.length} pictures here` : ''}`;
      if (el.getAttribute('aria-label') !== label) el.setAttribute('aria-label', label);
      if (keyOf(now) === key) return;
      key = keyOf(now);
      el.picture = now;
      onceInSight(el, () => draw(now));
    },
  };
}
