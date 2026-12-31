// Puts the appearance preferences on <html>, where the tokens read them.
import { state } from './state.js';
import { on, emit } from './bus.js';

const systemDark = matchMedia('(prefers-color-scheme: dark)');
const systemCalm = matchMedia('(prefers-reduced-motion: reduce)');

export const isDark = () => document.documentElement.dataset.theme === 'dark';

/** Nothing moves for whoever wants it so, here or in the settings of the system. */
export const isCalm = () => document.documentElement.dataset.motion === 'reduced';

export function applyAppearance() {
  const root = document.documentElement;
  const { theme, textSize, motion } = state.prefs;
  const dark = theme === 'dark' || (theme === 'system' && systemDark.matches);
  const changed = isDark() !== dark;
  const calm = isCalm();
  root.dataset.theme = dark ? 'dark' : 'light';
  root.dataset.textSize = textSize;
  root.dataset.motion = motion === 'reduced' || (motion === 'system' && systemCalm.matches) ? 'reduced' : 'full';
  // The window buttons and the colour behind the page follow.
  window.meccha.windowTheme({ theme, dark }).catch(() => {});
  if (changed) emit('theme', dark);
  if (calm !== isCalm()) emit('motion', isCalm());
}

export function installTheme() {
  applyAppearance();
  systemDark.addEventListener('change', applyAppearance);
  systemCalm.addEventListener('change', applyAppearance);
  on('prefs', ({ key }) => ['theme', 'textSize', 'motion'].includes(key) && applyAppearance());
}
