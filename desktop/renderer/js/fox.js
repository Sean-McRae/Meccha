// The fox alive: what it does (brand.js has how it looks).
//
//   workingFox(size)  the head and tail beside what Meccha does. does('think' |
//                     'use' | 'listen' | 'wait' | 'done'): each moves in its own
//                     way, told apart by the outline, and one goes over into the
//                     next from wherever it is.
//   sittingFox()      the whole fox on New chat: breathes, looks at the mouse,
//                     and at the message box while somebody writes.
//   talkingFox(size)  the whole fox in a talk. does('listen' | 'hear' | 'think' |
//                     'work' | 'speak' | 'muted'), and loud(0..1) as often as it
//                     is known: of the person's voice, or of its own.
//
// Only transform and opacity move. Out of sight, in a window that is hidden and
// with reduced motion nothing runs at all.
import { foxDrawing } from './brand.js';
import { on } from './bus.js';

const LEAD = 260; // ms from one movement into the next
const EASE = 'cubic-bezier(0.45, 0, 0.55, 1)';
const PARTS = ['head', 'ear-l', 'ear-r', 'blink', 'eyes', 'tail', 'body'];

/** [ms, [when, transform], ...]: a round that ends as it begins. `when` in percent. */
const round = (ms, ...steps) => ({ ms, frames: steps.map(([at, transform]) => ({ offset: at / 100, transform, easing: EASE })) });
const once = (ms, ...steps) => ({ ...round(ms, ...steps), once: true });
const blinks = (ms, at) => round(ms, [0, 'scaleY(0)'], [at, 'scaleY(0)'], [at + 160 / ms * 50, 'scaleY(1)'], [at + 160 / ms * 100, 'scaleY(0)'], [100, 'scaleY(0)']);
const shuts = (ms, at) => round(ms, [0, 'none'], [at, 'none'], [at + 160 / ms * 50, 'scaleY(0.08)'], [at + 160 / ms * 100, 'none'], [100, 'none']);

// Lengths are units of the drawing: 32 are the head's whole width.
const WORK = {
  // It wonders: the head leans to one side, then to the other; the upper ear stands, the lower one folds.
  think: {
    head: round(3000, [0, 'rotate(-13deg)'], [36, 'rotate(-13deg)'], [50, 'rotate(13deg)'], [86, 'rotate(13deg)'], [100, 'rotate(-13deg)']),
    'ear-l': round(3000, [0, 'rotate(-20deg) scaleY(0.84)'], [36, 'rotate(-20deg) scaleY(0.84)'], [50, 'scaleY(1.12)'], [86, 'scaleY(1.12)'], [100, 'rotate(-20deg) scaleY(0.84)']),
    'ear-r': round(3000, [0, 'scaleY(1.12)'], [36, 'scaleY(1.12)'], [50, 'rotate(20deg) scaleY(0.84)'], [86, 'rotate(20deg) scaleY(0.84)'], [100, 'scaleY(1.12)']),
    eyes: round(3000, [0, 'translate(-1.2px, -0.9px)'], [36, 'translate(-1.2px, -0.9px)'], [50, 'translate(1.2px, -0.9px)'], [86, 'translate(1.2px, -0.9px)'], [100, 'translate(-1.2px, -0.9px)']),
    tail: round(1500, [0, 'rotate(-8deg)'], [50, 'rotate(14deg)'], [100, 'rotate(-8deg)']),
  },
  // It trots: up and down with flying ears.
  use: {
    head: round(840, [0, 'translateY(1.6px) rotate(-4deg)'], [25, 'translateY(-3.4px)'], [50, 'translateY(1.6px) rotate(4deg)'], [75, 'translateY(-3.4px)'], [100, 'translateY(1.6px) rotate(-4deg)']),
    'ear-l': round(420, [0, 'scaleY(1.06)'], [50, 'rotate(-22deg) scaleY(0.86)'], [100, 'scaleY(1.06)']),
    'ear-r': round(420, [0, 'scaleY(1.06)'], [50, 'rotate(22deg) scaleY(0.86)'], [100, 'scaleY(1.06)']),
    tail: round(840, [0, 'rotate(-14deg)'], [50, 'rotate(20deg)'], [100, 'rotate(-14deg)']),
  },
  // All ears: the head is held to one side, the ears are large and turn to the sound.
  listen: {
    head: round(3600, [0, 'rotate(9deg)'], [50, 'rotate(6deg) translateY(-0.8px)'], [100, 'rotate(9deg)']),
    'ear-l': round(1800, [0, 'scale(1.16, 1.24)'], [30, 'rotate(-17deg) scale(1.16, 1.24)'], [62, 'rotate(-17deg) scale(1.16, 1.24)'], [80, 'rotate(5deg) scale(1.16, 1.24)'], [100, 'scale(1.16, 1.24)']),
    'ear-r': round(1800, [0, 'rotate(17deg) scale(1.16, 1.24)'], [22, 'rotate(17deg) scale(1.16, 1.24)'], [44, 'scale(1.16, 1.24)'], [82, 'rotate(-5deg) scale(1.16, 1.24)'], [100, 'rotate(17deg) scale(1.16, 1.24)']),
    eyes: shuts(3600, 70),
    tail: round(3600, [0, 'rotate(0deg)'], [50, 'rotate(9deg)'], [100, 'rotate(0deg)']),
  },
  // It sits and looks at the person: still, a blink, and now and then a lift of the head and a wag: well?
  wait: {
    head: round(4000, [0, 'none'], [55, 'none'], [63, 'translateY(-2.6px) rotate(-10deg)'], [82, 'translateY(-2.6px) rotate(-10deg)'], [91, 'none'], [100, 'none']),
    'ear-l': round(4000, [0, 'none'], [55, 'none'], [63, 'rotate(5deg) scaleY(1.16)'], [82, 'rotate(5deg) scaleY(1.16)'], [91, 'none'], [100, 'none']),
    'ear-r': round(4000, [0, 'none'], [20, 'none'], [23, 'rotate(20deg)'], [26, 'rotate(-5deg)'], [29, 'none'], [63, 'scaleY(1.16)'], [82, 'scaleY(1.16)'], [91, 'none'], [100, 'none']),
    eyes: shuts(4000, 40),
    tail: round(4000, [0, 'none'], [57, 'none'], [63, 'rotate(18deg)'], [69, 'rotate(-10deg)'], [75, 'rotate(18deg)'], [82, 'rotate(-6deg)'], [91, 'none'], [100, 'none']),
  },
  // One small nod, then still.
  done: {
    head: once(620, [0, 'none'], [38, 'translateY(4px) scaleY(0.94)'], [74, 'translateY(-1px)'], [100, 'none']),
    'ear-l': once(620, [0, 'none'], [38, 'rotate(-16deg)'], [74, 'rotate(4deg)'], [100, 'none']),
    'ear-r': once(620, [0, 'none'], [38, 'rotate(16deg)'], [74, 'rotate(-4deg)'], [100, 'none']),
    eyes: once(620, [0, 'none'], [30, 'scaleY(0.08)'], [52, 'scaleY(0.08)'], [78, 'none'], [100, 'none']),
  },
};

const SITTING = {
  idle: {
    body: round(4200, [0, 'none'], [50, 'scaleY(1.022)'], [100, 'none']),
    head: round(8400, [0, 'none'], [12, 'translateY(-0.9px) rotate(-6deg)'], [34, 'translateY(-0.2px) rotate(-6deg)'], [50, 'none'], [64, 'translateY(-0.9px) rotate(5deg)'], [84, 'translateY(-0.2px) rotate(5deg)'], [100, 'none']),
    tail: round(3600, [0, 'rotate(-5deg)'], [50, 'rotate(15deg)'], [100, 'rotate(-5deg)']),
    'ear-l': round(7400, [0, 'none'], [52, 'none'], [54, 'rotate(-20deg)'], [56, 'rotate(6deg)'], [58, 'rotate(-12deg)'], [60, 'none'], [100, 'none']),
    'ear-r': round(9700, [0, 'none'], [26, 'none'], [27.6, 'rotate(20deg)'], [29.2, 'rotate(-6deg)'], [31, 'none'], [100, 'none']),
    blink: blinks(4700, 44),
  },
  // Somebody comes near with the mouse.
  glad: {
    body: round(560, [0, 'none'], [50, 'scaleY(1.03)'], [100, 'none']),
    head: round(1680, [0, 'none'], [18, 'rotate(-11deg) translateY(-1px)'], [48, 'rotate(-11deg) translateY(-1px)'], [66, 'rotate(9deg) translateY(-1px)'], [84, 'rotate(9deg) translateY(-1px)'], [100, 'none']),
    tail: round(560, [0, 'rotate(-6deg)'], [50, 'rotate(17deg)'], [100, 'rotate(-6deg)']),
    'ear-l': round(1680, [0, 'none'], [18, 'scaleY(1.12)'], [84, 'scaleY(1.12)'], [100, 'none']),
    'ear-r': round(1680, [0, 'none'], [18, 'scaleY(1.12)'], [84, 'scaleY(1.12)'], [100, 'none']),
    blink: blinks(1680, 50),
  },
  listen: {
    body: round(4200, [0, 'none'], [50, 'scaleY(1.022)'], [100, 'none']),
    head: WORK.listen.head,
    tail: round(5200, [0, 'none'], [50, 'rotate(7deg)'], [100, 'none']),
    'ear-l': WORK.listen['ear-l'],
    'ear-r': WORK.listen['ear-r'],
    blink: blinks(4700, 44),
  },
};
const GLAD = 1680;

const FOLDED = 'rotate(-24deg) scaleY(0.8)';
const TALK = {
  listen: SITTING.listen,
  // Somebody speaks: it holds still for them, ears up. How loud it is moves the head.
  hear: {
    body: SITTING.idle.body,
    head: round(4200, [0, 'rotate(7deg)'], [50, 'rotate(5deg)'], [100, 'rotate(7deg)']),
    'ear-l': round(2400, [0, 'scale(1.16, 1.28)'], [50, 'rotate(-6deg) scale(1.16, 1.28)'], [100, 'scale(1.16, 1.28)']),
    'ear-r': round(2400, [0, 'scale(1.16, 1.28)'], [50, 'rotate(6deg) scale(1.16, 1.28)'], [100, 'scale(1.16, 1.28)']),
    blink: blinks(4700, 44),
  },
  think: { body: SITTING.idle.body, head: WORK.think.head, tail: round(3000, [0, 'rotate(-5deg)'], [50, 'rotate(12deg)'], [100, 'rotate(-5deg)']), 'ear-l': WORK.think['ear-l'], 'ear-r': WORK.think['ear-r'], blink: blinks(3000, 43) },
  work: {
    body: round(840, [0, 'none'], [50, 'scaleY(1.025)'], [100, 'none']),
    head: round(1680, [0, 'rotate(-4deg)'], [25, 'translateY(-1.6px)'], [50, 'rotate(4deg)'], [75, 'translateY(-1.6px)'], [100, 'rotate(-4deg)']),
    tail: round(840, [0, 'rotate(-6deg)'], [50, 'rotate(16deg)'], [100, 'rotate(-6deg)']),
    'ear-l': round(840, [0, 'none'], [50, 'rotate(-12deg)'], [100, 'none']),
    'ear-r': round(840, [0, 'none'], [50, 'rotate(12deg)'], [100, 'none']),
    blink: blinks(4700, 44),
  },
  speak: {
    body: SITTING.idle.body,
    head: round(5200, [0, 'rotate(-4deg)'], [50, 'rotate(4deg)'], [100, 'rotate(-4deg)']),
    tail: round(2600, [0, 'rotate(-5deg)'], [50, 'rotate(13deg)'], [100, 'rotate(-5deg)']),
    blink: blinks(4100, 60),
  },
  // Its ears are down: it hears nothing.
  muted: {
    body: SITTING.idle.body,
    'ear-l': round(4200, [0, FOLDED], [100, FOLDED]),
    'ear-r': round(4200, [0, 'rotate(24deg) scaleY(0.8)'], [100, 'rotate(24deg) scaleY(0.8)']),
    blink: blinks(5200, 44),
  },
};
const isCalm = () => document.documentElement.dataset.motion === 'reduced'; // theme.js sets it

// ── Awake or not ─────────────────────────────────────────────────────────

const foxes = new Map(); // svg → its fox, those on the page only
let away = false;

const sight = typeof IntersectionObserver === 'function'
  ? new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) {
        const fox = foxes.get(target);
        if (!fox) continue;
        fox.seen = isIntersecting;
        fox.rest();
        // Taken from the page: forgotten, until does() is called again.
        if (!target.isConnected) forget(fox);
      }
    })
  : null;

function forget(fox) {
  foxes.delete(fox.el);
  sight.unobserve(fox.el);
  fox.ends();
}

// One that was out of sight already is not told of when it is taken away.
let looking = 0;
function lookAround() {
  looking ||= setTimeout(() => {
    looking = 0;
    for (const fox of foxes.values()) if (!fox.el.isConnected) forget(fox);
  }, 2000);
}

/** The window is hidden or minimised: no fox moves for nobody. */
export function foxesAway(gone) {
  if (away === gone) return;
  away = gone;
  for (const fox of foxes.values()) fox.rest();
}

on('motion', () => foxes.forEach((fox) => fox.move()));

// ── A fox ────────────────────────────────────────────────────────────────

function living(el, moves) {
  const parts = PARTS.map((name) => [name, el.querySelector(`.fox-${name}`)]).filter(([, part]) => part);
  let doing = '';
  let running = [];
  let still = false;

  const fox = {
    el,
    seen: true,
    /** Runs what it does, from where every part is now. */
    move() {
      const from = running.length && el.isConnected ? parts.map(([, part]) => getComputedStyle(part).transform) : [];
      for (const a of running) a.cancel();
      running = [];
      if (isCalm()) return;
      parts.forEach(([name, part], i) => {
        const next = moves[doing][name];
        const [here, first] = [from[i] || 'none', next ? next.frames[0].transform : 'none'];
        const lead = here !== 'none' || first !== 'none' ? LEAD : 0;
        if (lead && here !== first) running.push(part.animate([{ transform: here === 'none' && first.startsWith('scaleY(0)') ? first : here }, { transform: first }], { duration: LEAD, easing: 'ease-out' }));
        if (next) running.push(part.animate(next.frames, { duration: next.ms, delay: lead, iterations: next.once ? 1 : Infinity }));
      });
      if (still) for (const a of running) a.pause();
    },
    /** A movement without an end, also one that is paused, holds the whole reply it stood in. */
    ends() {
      for (const a of running) a.cancel();
      running = [];
      doing = '';
    },
    rest() {
      const next = away || !fox.seen;
      if (next === still) return;
      still = next;
      for (const a of running) if (a.playState !== 'finished') still ? a.pause() : a.play();
    },
    does(what) {
      if (sight && !foxes.has(el)) {
        foxes.set(el, fox);
        fox.seen = true;
        sight.observe(el);
        lookAround();
      }
      if (doing === what) return;
      doing = what;
      el.dataset.does = what;
      fox.move();
    },
  };
  return fox;
}

export function workingFox(size = 22) {
  const fox = living(foxDrawing('busy', size, 'fox-busy'), WORK);
  let place = null;
  return {
    el: fox.el,
    does: fox.does,
    /** Call before and after the page changed: it runs to its new place instead of being there. */
    leaves() {
      place = fox.el.isConnected && !isCalm() ? fox.el.getBoundingClientRect() : null;
    },
    arrives() {
      const from = place;
      place = null;
      if (!from || !fox.el.isConnected) return;
      const to = fox.el.getBoundingClientRect();
      const [x, y] = [from.x - to.x, from.y - to.y];
      if ((x || y) && Math.hypot(x, y) < 400) fox.el.animate([{ transform: `translate(${x}px, ${y}px)` }, { transform: 'none' }], { duration: 300, easing: 'cubic-bezier(0.2, 0.7, 0.2, 1)' });
    },
  };
}

// ── The whole fox ────────────────────────────────────────────────────────

const near = (v) => Math.max(-1, Math.min(1, v));

/** { el, comes(), listens(on), reads() }: reads() while somebody writes under it. */
export function sittingFox() {
  const fox = living(foxDrawing('hero', 96, 'fox-hero'), SITTING);
  const { el } = fox;
  const head = el.querySelector('.fox-look');
  const eyes = [...el.querySelectorAll('.fox-eye')];
  let base = 'idle';
  let timer = null;
  let reading = null;
  let frame = 0;
  let mouse = null;

  const look = (x, y, down = 0) => {
    head.style.transform = `translate(${(x * 1.8).toFixed(2)}px, ${(y * 1.4 + down * 3).toFixed(2)}px) rotate(${(x * 5).toFixed(2)}deg)`;
    for (const eye of eyes) eye.style.transform = `translate(${(x * 1.25).toFixed(2)}px, ${(y * 0.7 + down * 0.5).toFixed(2)}px)`;
  };
  const follow = () => {
    frame = 0;
    if (!mouse || reading || away || isCalm() || !el.isConnected) return;
    const box = el.getBoundingClientRect();
    if (!box.width) return;
    look(near((mouse.x - box.x - box.width / 2) / 420), near((mouse.y - box.y - box.height * 0.35) / 320));
  };
  window.addEventListener('pointermove', (ev) => {
    mouse = { x: ev.clientX, y: ev.clientY };
    frame ||= requestAnimationFrame(follow);
  }, { passive: true });
  el.addEventListener('pointerenter', () => {
    clearTimeout(timer);
    fox.does('glad');
    timer = setTimeout(() => fox.does(base), GLAD);
  });
  on('motion', () => isCalm() && look(0, 0));

  return {
    el,
    /** The one entrance: it comes up, and its ears after it. */
    comes() {
      fox.does(base);
      if (isCalm()) return;
      el.animate([{ opacity: 0, transform: 'translateY(14px) scale(0.92)' }, { opacity: 1, offset: 0.4 }, { opacity: 1, transform: 'none' }], { duration: 520, easing: 'cubic-bezier(0.2, 0.9, 0.3, 1.15)' });
    },
    listens(now) {
      base = now ? 'listen' : 'idle';
      clearTimeout(timer);
      fox.does(base);
    },
    reads() {
      if (isCalm()) return;
      if (!reading) look(0, 0.6, 1);
      clearTimeout(reading);
      reading = setTimeout(() => {
        reading = null;
        if (mouse) follow();
        else look(0, 0);
      }, 1400);
    },
  };
}

/** { el, does(what), loud(level), leaves() }. Whoever puts `el` somewhere takes it away with leaves(). */
export function talkingFox(size = 200) {
  const fox = living(foxDrawing('hero', size, 'fox-hero fox-talks'), TALK);
  const { el } = fox;
  const head = el.querySelector('.fox-look');
  const glow = [...el.querySelectorAll('.fox-glow')];
  let doing = '';
  const loud = (level) => {
    const l = away || !Number.isFinite(level) || !['hear', 'speak'].includes(doing) ? 0 : Math.max(0, Math.min(1, level));
    // Calm: the light in its eyes alone says how loud it is.
    head.style.transform = isCalm() || !l ? '' : doing === 'speak' ? `translateY(${(l * 3.4).toFixed(2)}px) scaleY(${(1 - l * 0.045).toFixed(3)})` : `translateY(${(l * -3).toFixed(2)}px) scale(${(1 + l * 0.05).toFixed(3)})`;
    for (const one of glow) one.style.opacity = ['hear', 'speak'].includes(doing) ? (0.35 + l * 0.65).toFixed(2) : '';
  };
  return {
    el,
    does(what) {
      doing = what;
      fox.does(what);
      loud(0);
    },
    loud,
    leaves() {
      el.remove();
      if (sight) forget(fox);
    },
  };
}
