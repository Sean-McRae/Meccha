// One picture large, over the chat: it grows out of its small copy and goes
// back there. Every picture of the chat can be gone through, looked at in its
// real pixels, copied and opened.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import { fullTime, isKnownTime } from '../chat-list.js';
import { cursorMark } from './view.js';
import { partOf, readPicture } from './pictures.js';

const MOST = 16; // times the real pixels
const PAUSE = 230; // a second click in this time is a double click

const calm = () => document.documentElement.dataset.motion === 'reduced';
const clamp = (n, low, high) => Math.min(high, Math.max(low, n));

/** "14:05" today, else the whole date. */
function timeOf(at, now = new Date()) {
  if (!isKnownTime(at)) return '';
  const when = new Date(at);
  return when.toDateString() === now.toDateString() ? when.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }) : fullTime(at);
}

const EDGE = { side: 24, top: 46, under: 8 }; // left free around a whole picture; the window's own buttons are above

/** Where a picture of `width` × `height` stands: whole and in the middle, never larger than it is. */
export function fit(width, height, room, ratio = 1) {
  const scale = Math.max(0.01, Math.min((room.width - 2 * EDGE.side) / width, (room.height - EDGE.top - EDGE.under) / height, 1 / ratio));
  return { scale, x: (room.width - width * scale) / 2, y: EDGE.top + (room.height - EDGE.top - EDGE.under - height * scale) / 2 };
}

/** The same place at another scale, the point under `at` staying where it is, and no edge leaving the room without need. */
export function zoomed(place, scale, at, size, room) {
  const by = scale / place.scale;
  const free = (now, length, space) => (length <= space ? (space - length) / 2 : clamp(now, space - length, 0));
  return {
    scale,
    x: free(at.x - (at.x - place.x) * by, size.width * scale, room.width),
    y: free(at.y - (at.y - place.y) * by, size.height * scale, room.height),
  };
}

let open = null; // the view that is open

/**
 * `pictures()`: all one can go through, asked for anew at each step, as a
 * running reply brings more. `from`: the small copy it grows out of.
 * `follow`: while it stands at the newest, a newer one takes its place.
 */
export function openLarge(picture, { pictures = () => [picture], from = null, follow = false } = {}) {
  if (open) return;
  const img = h('img', { alt: '', draggable: 'false' });
  const mark = cursorMark();
  const sheet = h('div.large-sheet', { hidden: true }, img, mark.el);
  const gone = h('p.large-gone', { hidden: true }, 'This picture is no longer there.');
  const stage = h('div.large-stage', sheet, gone);
  const words = h('p.large-words.selectable', { dir: 'auto', 'aria-live': 'polite' });
  const time = h('span.large-time.tnum');
  const count = h('span.large-count.tnum');
  const button = (name, tip, run, fields = {}) => h('button.icon-btn', { type: 'button', dataset: { tip, tipSide: 'top' }, onclick: run, ...fields }, icon(name));
  const back = button('arrow-left', 'The one before', () => step(-1));
  const on = button('arrow-right', 'The next one', () => step(1));
  const near = button('zoom-in', 'Real pixels', () => toggle());
  const copy = button('copy', 'Copy picture', async () => {
    const res = await window.meccha.copyPicture({ path: now.path }).catch(() => null);
    toast(res && res.ok ? 'Copied' : (res && res.error) || 'The picture could not be copied.', res && res.ok ? {} : { tone: 'error' });
  });
  const file = h('button.btn.sm', { type: 'button', onclick: async () => {
    const res = await window.meccha.openFile({ path: now.file || now.path }).catch(() => null);
    if (!res || !res.ok) toast((res && res.error) || 'The file could not be opened.', { tone: 'error' });
  } }, 'Open file');
  const shut = button('x', 'Close', () => dialog.closeWith(), { autofocus: true });
  const bar = h('div.large-bar', h('div.large-said', time, words), h('div.large-tools', count, back, on, near, copy, file, shut));

  let now = null;
  let asked = 0;
  let address = '';
  let size = null; // the picture's real pixels
  let place = null;
  let whole = true; // it is shown whole, and stays so when the window changes
  let out = from;

  const room = () => ({ width: stage.clientWidth, height: stage.clientHeight });
  const ratio = () => window.devicePixelRatio || 1;
  const put = (next) => {
    place = next;
    sheet.style.width = `${size.width * place.scale}px`;
    sheet.style.height = `${size.height * place.scale}px`;
    sheet.style.transform = `translate(${place.x}px, ${place.y}px)`;
    img.classList.toggle('pixels', place.scale * ratio() >= 3);
    stage.classList.toggle('near', !whole);
    const label = whole ? 'Real pixels' : 'Whole picture';
    near.dataset.tip = label;
    near.setAttribute('aria-label', label);
    near.replaceChildren(icon(whole ? 'zoom-in' : 'zoom-out'));
  };
  const middle = () => ({ x: stage.clientWidth / 2, y: stage.clientHeight / 2 });
  const fitted = () => fit(size.width, size.height, room(), ratio());
  const showWhole = () => {
    whole = true;
    put(fitted());
  };
  const zoomTo = (scale, at = middle()) => {
    if (!size) return;
    const least = fitted().scale;
    const next = clamp(scale, least, MOST / ratio());
    whole = next <= least * 1.001;
    put(whole ? fitted() : zoomed(place, next, at, size, room()));
  };
  /** Real pixels, or the whole picture again. One that fits as it is comes nearer all the same. */
  const toggle = (at) => (whole ? zoomTo(fitted().scale < 0.99 / ratio() ? 1 / ratio() : 3 / ratio(), at) : size && showWhole());

  const at = () => {
    const all = pictures();
    const found = all.findIndex((p) => p.path === now.path && p.blockId === now.blockId);
    return { all, i: found < 0 ? all.findIndex((p) => p.path === now.path) : found };
  };
  function step(by) {
    const { all, i } = at();
    const next = all[clamp(i + by, 0, all.length - 1)];
    if (next && all.indexOf(next) !== i) show(next);
  }
  const said = () => {
    const { all, i } = at();
    count.textContent = all.length > 1 && i >= 0 ? `${i + 1} of ${all.length}` : '';
    back.hidden = on.hidden = all.length < 2;
    // A disabled button would drop the keyboard's place.
    back.setAttribute('aria-disabled', String(i <= 0));
    on.setAttribute('aria-disabled', String(i >= all.length - 1));
    time.textContent = timeOf(now.at);
    time.hidden = !time.textContent;
    words.textContent = now.words;
  };

  async function show(next) {
    const same = now && now.path === next.path;
    now = next;
    said();
    if (same) return void mark.update(now);
    const mine = (asked += 1);
    const blob = await readPicture(now.path);
    const url = blob ? URL.createObjectURL(blob) : '';
    const loaded = new Image();
    loaded.src = url;
    const well = !!url && (await loaded.decode().then(() => true, () => false));
    if (mine !== asked || !open) return void URL.revokeObjectURL(url);
    const first = !address && gone.hidden;
    if (address) URL.revokeObjectURL(address);
    address = url;
    sheet.hidden = !well;
    gone.hidden = well;
    for (const el of [near, copy]) el.hidden = !well;
    file.hidden = !well && now.file === now.path;
    if (!well) return;
    img.src = url;
    img.alt = now.words;
    size = { width: loaded.naturalWidth || now.width || 1, height: loaded.naturalHeight || now.height || 1 };
    showWhole();
    mark.update(now);
    if (first) move(true);
  }

  /** The small copy this picture has in the chat now, if one can see it. */
  function small() {
    const all = [...document.querySelectorAll('.pic')].filter((el) => el.picture && el.picture.path === now.path);
    const el = all.find((e) => e === out) || all[0] || (out && out.isConnected && !out.picture ? out : null);
    if (!el) return null;
    const box = (el.querySelector('.pic-box') || el).getBoundingClientRect();
    if (!box.width || box.bottom <= 0 || box.top >= innerHeight) return null;
    return { box, part: el.picture ? partOf({ ...size, pointer: el.picture.pointer }, box.width / box.height) : { x: 0, y: 0, ...size } };
  }

  /** Between the small copy and the large picture; the small one shows a cut of it. */
  function move(grows) {
    const there = !calm() && size && !sheet.hidden && small();
    if (!there) return null;
    const { box, part } = there;
    const to = stage.getBoundingClientRect();
    const scale = box.width / part.width / place.scale;
    const cut = { left: part.x * place.scale, top: part.y * place.scale, right: (size.width - part.x - part.width) * place.scale, bottom: (size.height - part.y - part.height) * place.scale };
    const x = box.left - to.left - cut.left * scale;
    const y = box.top - to.top - cut.top * scale;
    const frames = [
      { transform: `translate(${x}px, ${y}px) scale(${scale})`, clipPath: `inset(${cut.top}px ${cut.right}px ${cut.bottom}px ${cut.left}px round ${5 / scale}px)` },
      { transform: `translate(${place.x}px, ${place.y}px) scale(1)`, clipPath: 'inset(0px 0px round 0px)' },
    ];
    return sheet.animate(grows ? frames : frames.reverse(), { duration: grows ? 260 : 190, easing: grows ? 'cubic-bezier(0.16, 1, 0.3, 1)' : 'cubic-bezier(0.2, 0, 0, 1)' });
  }

  const dialog = openDialog({
    label: 'Picture',
    className: 'large',
    body: [stage, bar],
    onClose: () => {
      watch.disconnect();
      clearTimeout(clicked);
      open = null;
      if (address) URL.revokeObjectURL(address);
    },
  });

  // It goes back to its place before the dialog is gone.
  let leaving = false;
  const really = dialog.closeWith;
  dialog.closeWith = (value) => {
    if (leaving) return;
    leaving = true;
    const going = move(false);
    if (!going) return void really(value);
    dialog.classList.add('leaving');
    going.onfinish = going.oncancel = () => {
      sheet.hidden = true;
      really(value);
    };
  };
  dialog.addEventListener('cancel', (ev) => {
    ev.preventDefault();
    dialog.closeWith();
  });

  // One click closes, two come nearer, a drag moves what is larger than the room.
  let clicked = 0;
  let drag = null;
  const onStage = (ev) => {
    const box = stage.getBoundingClientRect();
    return { x: ev.clientX - box.left, y: ev.clientY - box.top };
  };
  stage.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    drag = { x: ev.clientX, y: ev.clientY, from: place, moved: false };
    stage.setPointerCapture(ev.pointerId);
  });
  stage.addEventListener('pointermove', (ev) => {
    if (!drag) return;
    const [dx, dy] = [ev.clientX - drag.x, ev.clientY - drag.y];
    if (!drag.moved && Math.hypot(dx, dy) < 4) return;
    drag.moved = true;
    if (!size || whole) return;
    stage.classList.add('held');
    put(zoomed({ ...drag.from, x: drag.from.x + dx, y: drag.from.y + dy }, place.scale, { x: 0, y: 0 }, size, room()));
  });
  const letGo = (ev) => {
    const was = drag;
    drag = null;
    stage.classList.remove('held');
    if (!was || was.moved || ev.type !== 'pointerup') return;
    const point = onStage(ev);
    const inside = size && !sheet.hidden && point.x >= place.x && point.y >= place.y && point.x <= place.x + size.width * place.scale && point.y <= place.y + size.height * place.scale;
    if (!inside) return void dialog.closeWith();
    if (clicked) {
      clearTimeout(clicked);
      clicked = 0;
      toggle(point);
    } else {
      clicked = setTimeout(() => {
        clicked = 0;
        dialog.closeWith();
      }, PAUSE);
    }
  };
  stage.addEventListener('pointerup', letGo);
  stage.addEventListener('pointercancel', letGo);
  stage.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    if (size) zoomTo(place.scale * Math.exp(-clamp(ev.deltaY * (ev.deltaMode ? 30 : 1), -240, 240) / 320), onStage(ev));
  }, { passive: false });
  dialog.addEventListener('keydown', (ev) => {
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    const pan = (dx, dy) => size && !whole && put(zoomed({ ...place, x: place.x + dx, y: place.y + dy }, place.scale, { x: 0, y: 0 }, size, room()));
    const keys = ev.shiftKey
      ? { ArrowLeft: () => pan(80, 0), ArrowRight: () => pan(-80, 0), ArrowUp: () => pan(0, 80), ArrowDown: () => pan(0, -80), '+': () => zoomTo(place.scale * 1.4) }
      : { ArrowLeft: () => step(-1), ArrowRight: () => step(1), Home: () => step(-Infinity), End: () => step(Infinity), '+': () => size && zoomTo(place.scale * 1.4), '=': () => size && zoomTo(place.scale * 1.4), '-': () => size && zoomTo(place.scale / 1.4), 0: () => size && showWhole(), 1: () => size && zoomTo(1 / ratio()) };
    const run = keys[ev.key];
    if (!run) return;
    ev.preventDefault();
    run();
  });
  const watch = new ResizeObserver(() => size && (whole ? showWhole() : zoomTo(place.scale)));
  watch.observe(stage);

  open = {
    /** A newer picture has come. */
    newer() {
      const { all, i } = at();
      if (follow && i >= all.length - 2 && all.length) show(all[all.length - 1]);
      else said();
    },
  };
  show(picture);
}

/** The chat has another picture: a view that follows shows it, any other counts it. */
export const followLarge = () => open && open.newer();
