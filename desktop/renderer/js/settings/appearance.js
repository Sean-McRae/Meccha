import { state, setPref } from '../state.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { section, row, segmented, uid } from './kit.js';

const TERMINAL_SIZES = [10, 20];

/** The tokens of one theme, so a small window can show it inside the other. */
function themeTokens(dark) {
  const found = {};
  for (const sheet of document.styleSheets) {
    let rules;
    try {
      rules = sheet.cssRules;
    } catch {
      continue;
    }
    for (const rule of rules) {
      if (rule.selectorText !== ':root' && !(dark && /^:root\[data-theme=["']dark["']\]$/.test(rule.selectorText || ''))) continue;
      for (const name of rule.style) if (name.startsWith('--')) found[name] = rule.style.getPropertyValue(name).trim();
    }
  }
  return Object.fromEntries(['--canvas', '--bg', '--raised', '--line', '--line-strong', '--text', '--text-3', '--accent', '--selected'].map((name) => [name, found[name]]));
}

function miniWindow(dark) {
  const bar = (width, tone = '') => h('i', { class: tone, style: { width: `${width}%` } });
  return h(
    'div.mini',
    { style: themeTokens(dark) },
    h('div.mini-side', bar(70, 'on'), bar(84), bar(62), bar(76)),
    h('div.mini-main', h('div.mini-user', bar(100)), bar(92), bar(80), bar(56), h('div.mini-box', h('b')))
  );
}

export default {
  id: 'appearance',
  title: 'Appearance',
  icon: 'palette',
  entries: [
    { id: 'theme', label: 'Theme', words: 'dark light system mode colour color night' },
    { id: 'textSize', label: 'Text size', words: 'font bigger smaller large zoom' },
    { id: 'terminalFontSize', label: 'Terminal text size', words: 'font bigger smaller' },
    { id: 'terminalScreenReader', label: 'Terminal for screen readers', words: 'accessibility blind narrator nvda voiceover' },
    { id: 'motion', label: 'Motion', words: 'animation reduce movement' },
  ],
  build() {
    const name = uid('theme');
    const theme = (value, label, ...windows) =>
      h(
        'label.theme',
        h('input.sr-only', { type: 'radio', name, value, checked: state.prefs.theme === value, onchange: () => setPref('theme', value) }),
        h('div.theme-picture', { 'aria-hidden': 'true' }, windows),
        h('span.theme-name', label, icon('check', 14))
      );

    const size = h('output.tnum', { 'aria-live': 'polite' });
    const sample = h('div.terminal-sample.selectable', { 'aria-hidden': 'true' }, h('span.prompt', '❯'), ' npm test', h('br'), h('span.dim', 'Tests: 12 passed'));
    const smaller = h('button.icon-btn', { type: 'button', 'data-tip': 'Smaller', onclick: () => step(-1) }, icon('minus'));
    const bigger = h('button.icon-btn', { type: 'button', 'data-tip': 'Larger', onclick: () => step(1) }, icon('plus'));
    const draw = () => {
      const now = state.prefs.terminalFontSize;
      size.textContent = `${now} px`;
      sample.style.fontSize = `${now}px`;
      // The one that reaches its end would take the focus with it.
      if (now <= TERMINAL_SIZES[0] && document.activeElement === smaller) bigger.focus();
      if (now >= TERMINAL_SIZES[1] && document.activeElement === bigger) smaller.focus();
      smaller.disabled = now <= TERMINAL_SIZES[0];
      bigger.disabled = now >= TERMINAL_SIZES[1];
    };
    const step = (by) => {
      setPref('terminalFontSize', Math.min(TERMINAL_SIZES[1], Math.max(TERMINAL_SIZES[0], state.prefs.terminalFontSize + by)));
      draw();
    };
    draw();

    return [
      section('Theme',
        h('div.themes', { role: 'radiogroup', 'aria-label': 'Theme', dataset: { setting: 'theme' } },
          theme('system', 'Same as the system', miniWindow(false), miniWindow(true)),
          theme('light', 'Light', miniWindow(false)),
          theme('dark', 'Dark', miniWindow(true)))
      ),
      section('Text',
        row({ id: 'textSize', label: 'Text size', detail: 'Messages and replies in a chat.', control: segmented({ label: 'Text size', value: state.prefs.textSize, options: [{ value: 'small', label: 'Small' }, { value: 'default', label: 'Default' }, { value: 'large', label: 'Large' }], onchange: (value) => setPref('textSize', value) }) }),
        h('div.text-sample', { 'aria-hidden': 'true' }, h('p', 'Plain dates like ', h('code', '2026-03-01'), ' are now read as local time, so a booking stays on its day.')),
        row({ id: 'terminalFontSize', label: 'Terminal text size', detail: 'Terminals that are open change too.', control: h('div.stepper', { role: 'group', 'aria-label': 'Terminal text size' }, smaller, size, bigger) }),
        sample,
        row({ id: 'terminalScreenReader', label: 'Terminal for screen readers', detail: 'Automatic: on when a screen reader is running.', control: segmented({ label: 'Terminal for screen readers', value: state.prefs.terminalScreenReader || 'auto', options: [{ value: 'auto', label: 'Automatic' }, { value: 'on', label: 'On' }, { value: 'off', label: 'Off' }], onchange: (value) => setPref('terminalScreenReader', value) }) })
      ),
      section('Movement',
        row({ id: 'motion', label: 'Motion', detail: 'Reduced: things appear in place instead of sliding or fading in.', control: segmented({ label: 'Motion', value: state.prefs.motion, options: [{ value: 'system', label: 'System' }, { value: 'reduced', label: 'Reduced' }, { value: 'full', label: 'Full' }], onchange: (value) => setPref('motion', value) }) })
      ),
    ];
  },
};
