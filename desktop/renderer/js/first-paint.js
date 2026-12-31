// Runs before the first paint, so the window never flashes in the wrong
// theme. js/theme.js takes over from here.
(() => {
  const first = (window.meccha && window.meccha.initial) || {};
  const root = document.documentElement;
  root.dataset.platform = first.platform || '';
  const wanted = (first.prefs && first.prefs.theme) || 'system';
  const dark = wanted === 'dark' || (wanted === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);
  root.dataset.theme = dark ? 'dark' : 'light';
  if (first.prefs && first.prefs.sidebarWidth) root.style.setProperty('--sidebar', `${first.prefs.sidebarWidth}px`);
  if (first.prefs && first.prefs.sidebarCollapsed) root.dataset.sidebar = 'collapsed';
})();
