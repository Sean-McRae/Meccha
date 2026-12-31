// The terminal's colours in light and dark. Background, text, cursor and
// links come from tokens.css; the sixteen ANSI colours belong with them and
// are readable as text on --term-bg (scripts/terminal-theme.test.js).

const LIGHT = {
  black: '#1b2020',
  red: '#bb3228',
  green: '#1f7f4c',
  yellow: '#925d05',
  blue: '#1f61a8',
  magenta: '#8b3fa0',
  cyan: '#0c7a6f',
  white: '#5f6766',
  brightBlack: '#6a7271',
  brightRed: '#cc3b30',
  brightGreen: '#1d8450',
  brightYellow: '#9a6208',
  brightBlue: '#2a6fba',
  brightMagenta: '#9a4db0',
  brightCyan: '#0f7f74',
  brightWhite: '#3a4241',
};

// Black is a background here: words written in it are lifted to a readable
// grey by MIN_CONTRAST when they are drawn.
const DARK = {
  black: '#33383a',
  red: '#f0897e',
  green: '#6cc791',
  yellow: '#e3b25c',
  blue: '#8ebdec',
  magenta: '#cfa3e4',
  cyan: '#62cdbd',
  white: '#d5dad9',
  brightBlack: '#8d9594',
  brightRed: '#f7aaa1',
  brightGreen: '#93dbb0',
  brightYellow: '#efcb87',
  brightBlue: '#b0d2f4',
  brightMagenta: '#dfc1ee',
  brightCyan: '#8fdfd2',
  brightWhite: '#ffffff',
};

/** Colours a program chose itself are drawn at least this far from what is behind them. */
export const MIN_CONTRAST = 4.5;

/** `token('--term-bg')` gives the value of a token. */
export function terminalTheme(dark, token) {
  return {
    background: token('--term-bg'),
    foreground: token('--term-text'),
    cursor: token('--accent'),
    cursorAccent: token('--term-bg'),
    selectionBackground: dark ? '#2f5254' : '#c3e2de',
    selectionInactiveBackground: dark ? '#363b3c' : '#e2e5e3',
    scrollbarSliderBackground: token('--line-strong'),
    scrollbarSliderHoverBackground: token('--text-3'),
    scrollbarSliderActiveBackground: token('--text-3'),
    overviewRulerBorder: token('--term-bg'),
    ...(dark ? DARK : LIGHT),
  };
}

/** How found words are marked; the addon wants #rrggbb. */
export const findColours = (dark) => ({
  matchBackground: dark ? '#4a4327' : '#f6e3b4',
  matchOverviewRuler: dark ? '#e3b25c' : '#c78614',
  activeMatchBackground: dark ? '#7d6420' : '#efc258',
  activeMatchColorOverviewRuler: dark ? '#e3b25c' : '#925d05',
});

export function contrast(a, b) {
  const light = (hex) => {
    const [r, g, bl] = [1, 3, 5].map((i) => {
      const v = parseInt(hex.slice(i, i + 2), 16) / 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [x, y] = [light(a), light(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}
