// The first run: a model to think with, a folder to work in, and how much
// Meccha may do on its own. Esc leaves it at any point; nothing is lost, and
// Settings has all of it.
import { state, appInfo, modeInfo, setPref, setPermissionMode, openWorkspace, removeWorkspace, chatsIn, baseName, shortPath } from './state.js';
import { action, getAction, runAction } from './actions.js';
import { focusComposer } from './composer.js';
import { foxMark } from './brand.js';
import { sittingFox } from './fox.js';
import { h, clear } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { openDialog } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import { createProviderForm, readProvider } from './provider-form.js';
import { choices, details, errorText } from './settings/kit.js';
import { hostOf, shownModel } from './settings/connection.js';
import { RELEASES } from './settings/about.js';

const MODES = [
  { value: 'default', icon: 'hand', label: modeInfo('default').label, detail: 'Meccha reads freely. Edits, and commands that change something, need your yes.' },
  { value: 'acceptEdits', icon: 'file-pen', label: modeInfo('acceptEdits').label, badge: 'Recommended', detail: 'Meccha changes files in the folder. Commands that change something need your yes.' },
  { value: 'bypassPermissions', icon: 'shield-off', warn: true, label: modeInfo('bypassPermissions').label, detail: 'Meccha changes files and runs commands without asking. Only for folders you can restore.' },
];

let opened = false;

function toMessageBox() {
  if (getAction('composer.focus')) runAction('composer.focus');
  else focusComposer();
}

export function openOnboarding() {
  if (opened) return;
  opened = true;
  let saved = null; // what providerGet() answered
  let finished = false;
  let form = null;
  let steps = ['connect', 'folder', 'permissions'];
  let at = null; // 'welcome', 'missing' or one of steps

  const stage = h('div.first-stage');
  const foot = h('footer.first-foot');
  const dots = h('div.first-dots', { role: 'img' });
  const page = h('div.first-frame', h('div.first-top.drag'), stage, foot);

  const button = (label, run, kind = '') => h('button.btn', { type: 'button', class: kind, onclick: run }, label);
  const later = () => button(state.prefs.onboarded ? 'Not now' : 'Set up later', () => dialog.close(), 'quiet');
  const heading = (title, text) => h('header.first-head', h('h1', { tabindex: '-1' }, title), h('p', text));

  function show(name, back = false) {
    at = name;
    const [body, actions] = SCREENS[name]();
    const view = h('div.first-screen', { class: `${name}${back ? ' back' : ''}` }, body);
    clear(stage).append(view);
    stage.scrollTop = 0;
    const place = steps.indexOf(name);
    clear(dots).append(...steps.map((step, i) => h('i', { class: i === place ? 'on' : i < place ? 'past' : '' })));
    dots.setAttribute('aria-label', `Step ${place + 1} of ${steps.length}`);
    clear(foot);
    foot.classList.toggle('hidden', place < 0);
    if (place >= 0) foot.append(h('div.first-foot-in', h('button.btn.quiet', { type: 'button', onclick: () => (place ? show(steps[place - 1], true) : show('welcome', true)) }, icon('arrow-left'), 'Back'), dots, h('div.first-actions', actions)));
    const target = view.querySelector('[data-first-focus]') || view.querySelector('h1');
    if (target) target.focus({ preventScroll: true });
  }
  const next = () => {
    const place = steps.indexOf(at);
    if (steps[place + 1]) show(steps[place + 1]);
    else finish();
  };

  function finish() {
    finished = true;
    setPref('onboarded', true);
    dialog.close();
  }

  const SCREENS = {
    welcome() {
      const connected = saved && saved.configured;
      const start = button('Get started', () => show(steps[0]), 'primary large');
      start.dataset.firstFocus = '';
      const fox = sittingFox();
      fox.comes();
      return [[
        h('div.first-fox', fox.el),
        h('h1', { tabindex: '-1' }, 'Meccha works in your folders'),
        h('p.first-lead', 'Give it a task. It reads, writes, runs and checks things for you, with the model you choose.'),
        connected ? h('p.first-connected', icon('circle-check', 16), h('span', `Already connected to ${shownModel(saved.model) || 'a model'} at ${hostOf(saved.baseUrl)}`)) : null,
        h('div.first-start', start, later()),
        h('p.first-small', 'Chats are kept on this computer. What you write goes to the model you connect.'),
      ]];
    },

    connect() {
      const draft = form ? form.draft() : null;
      const go = h('button.btn.primary', { type: 'button', onclick: () => press() });
      const stop = button('Stop', () => { form.stop(); go.focus(); });
      const skip = button('Set up later', next, 'quiet');
      const press = () => {
        const view = form.view();
        if (view.phase === 'working' || !view.started) return;
        if (view.phase === 'passed' && !view.dirty) next();
        else form.submit();
      };
      const draw = (view) => {
        const working = view.phase === 'working';
        const passed = view.phase === 'passed' && !view.dirty;
        saved = view.saved;
        go.classList.toggle('busy', working);
        go.disabled = !view.started;
        go.setAttribute('aria-disabled', String(working));
        go.replaceChildren(...(working ? [icon('loader-circle')] : []), working ? 'Testing' : passed ? 'Continue' : view.phase === 'failed' ? 'Try again' : 'Connect');
        stop.classList.toggle('hidden', !working);
        skip.classList.toggle('hidden', working || passed);
        if (passed) go.focus();
      };
      form = createProviderForm({ saved, draft, first: true, onview: draw });
      draw(form.view());
      const first = form.el.querySelector('.preset');
      if (first) first.dataset.firstFocus = '';
      return [[heading('Connect a model', 'A model is what reads, thinks and writes for Meccha. Choose where it runs.'), form.el], [skip, stop, go]];
    },

    folder() {
      const go = button('Continue', next, 'primary');
      const body = h('div');
      const draw = () => {
        const path = state.activeWorkspace;
        const isHome = path === appInfo.home;
        clear(body).append(
          h('div.first-folder', icon('folder', 22), h('div.grow', h('strong.truncate', baseName(path) || path), h('span.first-path.truncate', isHome ? 'Your home folder' : shortPath(path))), pick),
          isHome ? h('p.first-small', 'Your home folder holds everything you have. A folder for one task keeps Meccha to what matters.') : ''
        );
        pick.textContent = isHome ? 'Choose a folder' : 'Change';
      };
      const pick = button('', async () => {
        const path = await window.meccha.pickFolder().catch(() => null);
        if (!path) return;
        const before = state.activeWorkspace;
        openWorkspace(path);
        // The home folder was only there because a window needs one.
        if (before !== path && before === appInfo.home && !chatsIn(before).length) removeWorkspace(before);
        draw();
        go.focus();
      });
      pick.dataset.firstFocus = '';
      draw();
      return [[heading('Choose a folder', 'Each chat works in one folder: a project, a report, a pile of files to sort. You can add more folders later.'), body], [go]];
    },

    permissions() {
      const list = choices({ label: 'How much Meccha may do', value: state.permissionMode, options: MODES, onchange: (mode) => setPermissionMode(mode) });
      const now = list.querySelector('input:checked') || list.querySelector('input');
      now.dataset.firstFocus = '';
      return [[heading('How much may Meccha do on its own?', 'You can change this at any time in the message box.'), list], [button('Start working', finish, 'primary')]];
    },

    missing() {
      const answer = h('div', { role: 'status' });
      const again = button('Look again', async () => {
        clear(answer);
        let info;
        try {
          info = await window.meccha.info();
        } catch (err) {
          info = { binaryFound: false, problem: errorText(err) };
        }
        if (info.binaryFound) {
          Object.assign(appInfo, info);
          begin();
        } else answer.append(h('p.form-error', icon('circle-alert', 14), h('span', 'Still not there.')));
      }, 'primary');
      again.dataset.firstFocus = '';
      const where = appInfo.binary || 'meccha';
      return [[
        h('div.first-fox', foxMark(72)),
        h('h1', { tabindex: '-1' }, 'A part of Meccha is missing'),
        h('p.first-lead', 'This window needs the Meccha program that comes with it, and it is not where it should be. Security software sometimes moves it away.'),
        h('ol.first-fix',
          appInfo.isPackaged === false
            ? [h('li', 'Build it, then put it in desktop/vendor.'), h('li', 'Or set MECCHA_BIN to where it is, and start this window again.')]
            : [h('li', 'Download Meccha again and install it over this one. Your chats and settings stay.'), h('li', 'If it goes missing again, look in the quarantine of your security software.')]),
        details(`Looked for: ${where}`),
        answer,
        h('div.first-start', again, h('button.btn', { type: 'button', onclick: () => window.meccha.openExternal(RELEASES) }, 'Get the installer', icon('external-link', 14)), button('Close', () => dialog.close(), 'quiet')),
      ]];
    },
  };

  const dialog = openDialog({
    label: 'Set up Meccha',
    className: 'first-run',
    body: page,
    onClose: () => {
      opened = false;
      if (form) form.stop();
      if (!finished && at !== 'missing') {
        // Whoever has a working model can start; the others are asked again
        // the next time the window opens.
        if (saved && saved.configured) setPref('onboarded', true);
        else toast('No model is connected yet', { action: { label: 'Set up', run: openOnboarding } });
      }
      toMessageBox();
    },
  });

  async function begin() {
    saved = await readProvider();
    if (!opened) return;
    steps = saved.configured ? ['folder', 'permissions'] : ['connect', 'folder', 'permissions'];
    show('welcome');
  }

  if (appInfo.binaryFound === false) show('missing');
  else begin();
}

export function installOnboarding() {
  action({ id: 'setup.open', title: 'Show the first steps', group: 'App', icon: 'sparkles', run: openOnboarding });
  if (!state.prefs.onboarded || appInfo.binaryFound === false) openOnboarding();
}
