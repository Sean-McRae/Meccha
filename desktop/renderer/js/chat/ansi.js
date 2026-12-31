// What a command printed, with its colours, as lines of styled pieces. The
// sixteen named colours come from the terminal's palette as custom properties
// (--ansi-red ...), so they follow the theme by themselves. Colours a program
// mixed itself are worked out for both themes: a dark theme's pale yellow must
// be readable on white too. No page here: scripts/ansi.test.js checks it.
import { contrast, MIN_CONTRAST } from '../terminal-theme.js';

export const ANSI_NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white', 'brightBlack', 'brightRed', 'brightGreen', 'brightYellow', 'brightBlue', 'brightMagenta', 'brightCyan', 'brightWhite'];

// What is behind the text in each theme (--sunken), for the reckoning only.
const BEHIND = { light: '#f3f3f0', dark: '#171919' };

const hex = (rgb) => `#${rgb.map((v) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, '0')).join('')}`;
const parts = (colour) => [1, 3, 5].map((i) => parseInt(colour.slice(i, i + 2), 16));

/** The colour itself where it can be read on `behind`, else the nearest that can. */
export function readable(colour, behind, least = MIN_CONTRAST) {
  if (contrast(colour, behind) >= least) return colour;
  const to = contrast('#000000', behind) > contrast('#ffffff', behind) ? 0 : 255;
  const from = parts(colour);
  for (let step = 1; step <= 20; step += 1) {
    const mixed = hex(from.map((v) => v + ((to - v) * step) / 20));
    if (contrast(mixed, behind) >= least) return mixed;
  }
  return to ? '#ffffff' : '#000000';
}

/** One of the 256: a name for the first sixteen, #rrggbb for the rest. */
export function colour256(n) {
  if (!(n >= 0 && n < 256)) return null;
  if (n < 16) return ANSI_NAMES[n];
  if (n >= 232) return hex([8 + (n - 232) * 10, 8 + (n - 232) * 10, 8 + (n - 232) * 10]);
  const level = (v) => (v ? 55 + v * 40 : 0);
  const at = n - 16;
  return hex([level(Math.floor(at / 36)), level(Math.floor(at / 6) % 6), level(at % 6)]);
}

function applySgr(style, params) {
  const codes = params === '' ? [0] : params.split(/[;:]/).map((p) => (p === '' ? 0 : +p));
  let now = style;
  const set = (more) => (now = { ...now, ...more });
  for (let i = 0; i < codes.length; i += 1) {
    const c = codes[i];
    if (c === 0) now = {};
    else if (c === 1) set({ bold: true });
    else if (c === 2) set({ dim: true });
    else if (c === 3) set({ italic: true });
    else if (c === 4) set({ underline: true });
    else if (c === 7) set({ inverse: true });
    else if (c === 9) set({ strike: true });
    else if (c === 22) set({ bold: false, dim: false });
    else if (c === 23) set({ italic: false });
    else if (c === 24) set({ underline: false });
    else if (c === 27) set({ inverse: false });
    else if (c === 29) set({ strike: false });
    else if (c >= 30 && c <= 37) set({ fg: ANSI_NAMES[c - 30] });
    else if (c >= 90 && c <= 97) set({ fg: ANSI_NAMES[c - 82] });
    else if (c >= 40 && c <= 47) set({ bg: ANSI_NAMES[c - 40] });
    else if (c >= 100 && c <= 107) set({ bg: ANSI_NAMES[c - 92] });
    else if (c === 39) set({ fg: null });
    else if (c === 49) set({ bg: null });
    else if (c === 38 || c === 48) {
      const key = c === 38 ? 'fg' : 'bg';
      if (codes[i + 1] === 5) {
        set({ [key]: colour256(codes[i + 2]) });
        i += 2;
      } else if (codes[i + 1] === 2) {
        set({ [key]: hex([codes[i + 2] || 0, codes[i + 3] || 0, codes[i + 4] || 0]) });
        i += 4;
      } else break;
    }
  }
  return now;
}

const same = (a, b) => a === b || ['fg', 'bg', 'bold', 'dim', 'italic', 'underline', 'strike', 'inverse', 'href'].every((k) => (a[k] || null) === (b[k] || null));

// CSI, OSC (ended by BEL or ESC \), then any other two-letter escape.
const TOKEN = /\x1b\[([0-9;:?<>=!]*)[ -/]*([@-~])|\x1b\]([^\x07\x1b]*)(?:\x07|\x1b\\|$)|\x1b[ -/]*[0-~]?|\r\n|[\n\r\t\b]|[\x00-\x08\x0b-\x1a\x1c-\x1f\x7f\u0080-\u009f]/g;

/**
 * parseAnsi(text) → [[{ text, fg, bg, bold, dim, italic, underline, strike, inverse, href }]]
 * A line redrawn in place (a progress bar) shows what stood there last.
 */
export function parseAnsi(text) {
  const lines = [[]];
  let style = {};
  let href = null;
  let back = false; // a lone carriage return: what comes next writes over the line
  const put = (chars) => {
    if (!chars) return;
    const line = lines[lines.length - 1];
    if (back) line.length = 0;
    back = false;
    const now = href ? { ...style, href } : style;
    const last = line[line.length - 1];
    if (last && same(last, now)) last.text += chars;
    else line.push({ ...now, text: chars });
  };
  const width = () => lines[lines.length - 1].reduce((n, s) => n + s.text.length, 0);
  const source = String(text == null ? '' : text);
  let at = 0;
  for (const hit of source.matchAll(TOKEN)) {
    put(source.slice(at, hit.index));
    at = hit.index + hit[0].length;
    const [all, params, final, osc] = hit;
    if (all === '\n' || all === '\r\n') {
      lines.push([]);
      back = false;
    } else if (all === '\r') back = true;
    else if (all === '\t') put(' '.repeat(8 - (back ? 0 : width() % 8)));
    else if (final === 'm') style = applySgr(style, params);
    else if (final === 'K' && (params === '2' || back)) lines[lines.length - 1].length = 0;
    else if (final === 'C') put(' '.repeat(Math.min(200, +params || 1)));
    else if (osc && osc.startsWith('8;')) {
      const url = osc.slice(osc.indexOf(';', 2) + 1);
      href = /^https?:\/\//i.test(url) ? url : null;
    }
  }
  put(source.slice(at));
  while (lines.length > 1 && !lines[lines.length - 1].some((s) => s.text.trim())) lines.pop();
  while (lines.length > 1 && !lines[0].some((s) => s.text.trim())) lines.shift();
  return lines;
}

export const plainText = (lines) => lines.map((line) => line.map((s) => s.text).join('').trimEnd()).join('\n');

const named = (c) => ANSI_NAMES.includes(c);
const cssVar = (c) => `var(--ansi-${c})`;

/**
 * How a piece is drawn: { classes, vars }. `vars` are custom properties: --l and
 * --d the letters in light and dark, --lb and --db what is behind them.
 */
export function pieceLook(piece) {
  const classes = ['bold', 'dim', 'italic', 'underline', 'strike'].filter((k) => piece[k]).map((k) => `ansi-${k}`);
  const { fg, bg } = piece;
  const vars = {};
  if (piece.inverse) return { classes: [...classes, 'ansi-inverse'], vars };
  if (bg) {
    // A block of colour behind words becomes a tint of it: the words stay the
    // page's own ink, and read the same in both themes.
    vars['--ab'] = named(bg) ? cssVar(bg) : bg;
    classes.push('ansi-bg');
    return { classes, vars };
  }
  if (fg) {
    vars['--l'] = named(fg) ? cssVar(fg) : readable(fg, BEHIND.light);
    vars['--d'] = named(fg) ? cssVar(fg) : readable(fg, BEHIND.dark);
    classes.push('ansi-fg');
  }
  return { classes, vars };
}
