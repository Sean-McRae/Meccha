import { state, setPref } from '../state.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { section, row, segmented, uid } from './kit.js';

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

    return [
      section('Theme',
        h('div.themes', { role: 'radiogroup', 'aria-label': 'Theme', dataset: { setting: 'theme' } },
          theme('system', 'Same as the system', miniWindow(false), miniWindow(true)),
          theme('light', 'Light', miniWindow(false)),
          theme('dark', 'Dark', miniWindow(true)))
      ),
      section('Text',
        row({ id: 'textSize', label: 'Text size', detail: 'Messages and replies in a chat.', control: segmented({ label: 'Text size', value: state.prefs.textSize, options: [{ value: 'small', label: 'Small' }, { value: 'default', label: 'Default' }, { value: 'large', label: 'Large' }], onchange: (value) => setPref('textSize', value) }) }),
        h('div.text-sample', { 'aria-hidden': 'true' }, h('p', 'Plain dates like ', h('code', '2026-03-01'), ' are now read as local time, so a booking stays on its day.'))
      ),
      section('Movement',
        row({ id: 'motion', label: 'Motion', detail: 'Reduced: things appear in place instead of sliding or fading in.', control: segmented({ label: 'Motion', value: state.prefs.motion, options: [{ value: 'system', label: 'System' }, { value: 'reduced', label: 'Reduced' }, { value: 'full', label: 'Full' }], onchange: (value) => setPref('motion', value) }) })
      ),
    ];
  },
};
