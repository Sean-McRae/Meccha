// The line that moves while voice listens: how loud the last seconds were, as
// the program tells it. One that does not tell gets a trail of its words: a
// slice of time stands tall when words arrived in it, low while someone is
// heard and flat in silence, so a glance says whether Meccha is hearing you.

const SLICE = 80; // ms per bar
const STEP = 5; // px per bar
const BAR = 2.5;

/** What happened when: heights 0..1 per slice of time. Pure, tested with node. */
export class Trail {
  constructor(max = 400) {
    this.max = max;
    this.bars = [];
    this.energy = 0;
    this.speaking = false;
    this.levels = null; // told since the last slice; null: none ever
  }

  loud(levels) {
    (this.levels = this.levels || []).push(...levels);
  }

  /** Words grew by this many characters. */
  heard(chars) {
    if (chars > 0) this.energy = Math.min(1, this.energy + 0.35 + chars / 16);
  }

  /** Close one slice of time. */
  tick() {
    if (this.levels) {
      const last = this.bars[this.bars.length - 1] || 0;
      this.add(this.levels.length ? Math.max(...this.levels) : last / 2);
      this.levels = [];
      return;
    }
    const n = (this.count = (this.count || 0) + 1);
    // Neighbours differ a little, always in the same way: speech is not a block.
    const uneven = 0.55 + 0.45 * Math.abs(Math.sin(n * 2.4) * Math.cos(n * 0.7));
    const level = Math.max(this.energy, this.speaking ? 0.3 : 0);
    this.add(level * uneven);
    this.energy *= 0.8;
  }

  add(level) {
    this.bars.push(level < 0.04 ? 0 : Math.min(1, level));
    if (this.bars.length > this.max) this.bars.shift();
  }
}

export function createWave() {
  const canvas = document.createElement('canvas');
  canvas.className = 'wave';
  canvas.setAttribute('aria-hidden', 'true');
  let trail = new Trail();
  let frame = 0;
  let last = 0;
  let rest = 0;
  let running = false;
  let calm = false;
  let ink = { bar: '', dot: '' };

  const look = () => {
    const style = getComputedStyle(canvas);
    ink = { bar: style.color, dot: style.getPropertyValue('--line-strong').trim() || style.color };
    calm = document.documentElement.dataset.motion === 'reduced';
  };

  const draw = () => {
    const width = canvas.clientWidth;
    const height = canvas.clientHeight;
    if (!width) return;
    const ratio = window.devicePixelRatio || 1;
    if (canvas.width !== Math.round(width * ratio)) canvas.width = Math.round(width * ratio);
    if (canvas.height !== Math.round(height * ratio)) canvas.height = Math.round(height * ratio);
    const g = canvas.getContext('2d');
    g.setTransform(ratio, 0, 0, ratio, 0, 0);
    g.clearRect(0, 0, width, height);
    const slide = calm ? 0 : (rest / SLICE) * STEP;
    const { bars } = trail;
    for (let i = 0; i * STEP < width + STEP; i += 1) {
      const level = bars[bars.length - 1 - i] || 0;
      const x = width - BAR - i * STEP - slide + STEP;
      if (x + BAR > width) continue;
      const tall = Math.max(BAR, level * height);
      g.fillStyle = level ? ink.bar : ink.dot;
      g.beginPath();
      g.roundRect(x, (height - tall) / 2, BAR, tall, BAR / 2);
      g.fill();
    }
  };

  const loop = (now) => {
    frame = 0;
    if (!running) return;
    rest += Math.min(400, now - (last || now));
    last = now;
    while (rest >= SLICE) {
      rest -= SLICE;
      trail.tick();
    }
    draw();
    frame = requestAnimationFrame(loop);
  };

  return {
    el: canvas,
    reset() {
      trail = new Trail();
      rest = 0;
      canvas.style.visibility = 'hidden';
      look();
      requestAnimationFrame(draw);
    },
    /** Move on while it listens; stand still while it opens or finishes. */
    run(on) {
      if (on === running) return;
      running = on;
      last = 0;
      look();
      // With reduced motion the trail moves one step when words arrive.
      if (on && !calm && !frame) frame = requestAnimationFrame(loop);
    },
    /** The program tells no loudness: the words stand for it. Else the line shows once a level came (`/voice` can turn it off). */
    fromWords(on) {
      if (on) canvas.style.visibility = '';
    },
    loud(levels) {
      canvas.style.visibility = '';
      trail.loud(levels);
    },
    speaking(on) {
      trail.speaking = on;
    },
    heard(chars) {
      trail.heard(chars);
      if (calm && chars > 0) {
        trail.tick();
        draw();
      }
    },
    repaint() {
      look();
      draw();
    },
  };
}
