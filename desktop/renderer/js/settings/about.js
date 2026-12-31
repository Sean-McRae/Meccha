import { state, appInfo } from '../state.js';
import { update, advanceUpdate, checkForUpdates } from '../updates.js';
import { foxMark } from '../brand.js';
import { readProvider } from '../provider-form.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { say } from '../ui/say.js';
import { section, row, flash, details } from './kit.js';
import { diagnostics } from './diagnostics.js';

export const RELEASES = 'https://github.com/Sean-McRae/Meccha/releases';

const when = (at) => {
  const minutes = Math.round((Date.now() - at) / 60e3);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${minutes} min ago`;
  return `at ${new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
};

/** What the update line says and which button goes with it. */
export function updateView(u, version) {
  switch (u.status) {
    case 'checking':
      return { icon: 'loader-circle', spin: true, title: 'Looking for a new version' };
    case 'available':
      return { icon: 'download', title: `Version ${u.latest} is out.`, text: `You have ${version}. You can keep working while it downloads.`, action: 'Download', primary: true };
    case 'downloading':
      return { icon: 'download', title: `Downloading version ${u.latest}`, percent: u.percent || 0 };
    case 'ready':
      return { icon: 'circle-check', tone: 'ok', title: `Version ${u.latest} is ready.`, text: 'Meccha closes, installs it and opens again. Replies that are still being written stop.', action: 'Restart to update', primary: true };
    case 'installing':
      return { icon: 'loader-circle', spin: true, title: 'Installing', text: 'Meccha opens again by itself.' };
    case 'error':
      if (/no build/.test(u.message)) return { icon: 'info', title: `${u.latest ? `Version ${u.latest}` : 'A new version'} is out, but not for this system yet.`, text: 'Installers can follow a little later. Look again tomorrow.', action: 'Check again' };
      if (!u.latest) return { icon: 'circle-alert', tone: 'bad', title: 'Looking for a new version did not work.', text: 'Check that this computer is online, then try again.', error: u.message, action: 'Try again' };
      return { icon: 'circle-alert', tone: 'bad', title: 'The update did not go through.', text: 'Try again, or get the installer from the release page.', error: u.message, action: 'Try again' };
    case 'current':
      return { icon: 'circle-check', tone: 'ok', title: 'You have the latest version.', text: u.checkedAt ? `Checked ${when(u.checkedAt)}.` : '', action: 'Check again' };
    default:
      return { icon: 'refresh-cw', title: 'Meccha looks for new versions by itself.', text: 'The Meccha program inside the app updates itself. The app asks first.', action: 'Check now' };
  }
}

export default {
  id: 'about',
  title: 'About and updates',
  icon: 'info',
  entries: [
    { id: 'update', label: 'Updates', words: 'version new download install release' },
    { id: 'data', label: 'Where data is kept', words: 'folder files chats storage privacy location' },
    { id: 'diagnostics', label: 'Copy diagnostics', words: 'bug report support version system' },
    { id: 'licences', label: 'Licences', words: 'license open source apache' },
  ],
  build(ctx) {
    const line = h('div.update-line', { dataset: { setting: 'update' } });
    const versions = h('p.about-versions.selectable');
    let drawn = '';
    let fill = null;
    let percent = null;
    const draw = () => {
      versions.textContent = `Version ${appInfo.appVersion || 'unknown'}${appInfo.binaryFound === false ? ' · Meccha program not found' : appInfo.cliVersion && appInfo.cliVersion !== appInfo.appVersion ? ` · Meccha program ${appInfo.cliVersion}` : ''}`;
      const view = updateView(update, appInfo.appVersion);
      if (update.status === 'downloading' && drawn === 'downloading') {
        percent.textContent = `${view.percent}%`;
        fill.parentElement.setAttribute('aria-valuenow', view.percent);
        fill.style.transform = `scaleX(${view.percent / 100})`;
        return;
      }
      const hadFocus = line.contains(document.activeElement);
      // Each state is said once; the percent only stands there to be read.
      if (drawn && drawn !== update.status) say([view.title, view.text].filter(Boolean).join(' '));
      drawn = update.status;
      const mark = icon(view.icon, 18);
      if (view.spin) mark.classList.add('spin');
      fill = null;
      const action = view.action ? h('button.btn', { type: 'button', class: view.primary ? 'primary' : '', onclick: () => advanceUpdate() }, view.action) : null;
      if (view.percent != null) {
        percent = h('span.tnum.update-percent', `${view.percent}%`);
        fill = h('i', { style: { transform: `scaleX(${view.percent / 100})` } });
      }
      clear(line).append(
        h('div.state-line', { class: view.tone || '' }, mark,
          h('div.grow', h('strong', view.title), view.text ? h('p', view.text) : null, fill ? h('div.progress', { role: 'progressbar', 'aria-label': view.title, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': view.percent }, fill) : null, view.error ? details(view.error) : null),
          fill ? percent : null,
          action)
      );
      if (hadFocus && action) action.focus();
    };
    ctx.on('update', draw);
    draw();
    if (update.status === 'idle') checkForUpdates();

    const data = h('div');
    readProvider().then((saved) => {
      if (!ctx.alive() || !saved.configPath) return;
      data.append(place('Configuration', 'The model connection and other settings of the Meccha program.', saved.configPath));
    });
    const place = (label, detail, path) =>
      row({ label, detail: [detail, h('span.set-path.selectable', path)], control: h('button.btn.sm', { type: 'button', onclick: () => window.meccha.showItem(path) }, 'Show') });
    if (appInfo.userData) data.append(place('Chats and preferences', 'Kept by this app on this computer.', appInfo.userData));

    const copy = h('button.btn', {
      type: 'button',
      onclick: async () => {
        const saved = await readProvider();
        await window.meccha.clipboardWrite(diagnostics(appInfo, { status: update.status, userAgent: navigator.userAgent, theme: state.prefs.theme, provider: saved.ok ? saved : null }));
        flash(copy, 'Copied');
      },
    }, 'Copy');
    const link = (text, url) => h('button.btn.sm.quiet', { type: 'button', onclick: () => window.meccha.openExternal(url) }, text, icon('external-link', 14));
    return [
      h('div.about-head', foxMark(56), h('div', h('div.about-name', 'Meccha'), versions)),
      line,
      h('div.about-links', link('Release notes', update.url || RELEASES), link('Report a problem', RELEASES.replace(/releases$/, 'issues'))),
      section('Your data',
        h('p.set-text', { dataset: { setting: 'data' } }, 'Chats, preferences and configuration stay in your user folder on this computer. What you write, and the files Meccha reads for it, go to the model server you connected. Web searches, web pages and connectors receive what Meccha asks them.'),
        data),
      section('Help', row({ id: 'diagnostics', label: 'Diagnostics for a bug report', detail: 'Versions and the kind of system. No keys, no paths, nothing from your chats.', control: copy })),
      section('Licences', h('p.set-text', { dataset: { setting: 'licences' } }, 'Meccha is open source under the Apache License 2.0. It includes the Geist and JetBrains Mono typefaces (SIL Open Font License), Lucide icons (ISC), and xterm.js, highlight.js, Electron and parts of browser-use (MIT and BSD).')),
    ];
  },
};
