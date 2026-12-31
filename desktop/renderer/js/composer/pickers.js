// The two chips in the message box: what Meccha may do, and which model does
// it. The menus come from ui/menu.js; the model list comes from the server.
import { state, modeInfo, PERMISSION_MODES, setPermissionMode, setModel, prefs, setPref } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu, closeMenu } from '../ui/menu.js';
import { openDialog } from '../ui/dialog.js';
import { say as sayAloud } from '../ui/say.js';
import { autonomyItems } from '../autonomy.js';
import { shownModel } from '../settings/connection.js';

const EFFORTS = [
  { value: null, label: 'Default' },
  { value: 'off', label: 'Off' },
  { value: 'low', label: 'Low' },
  { value: 'medium', label: 'Medium' },
  { value: 'high', label: 'High' },
  { value: 'max', label: 'Max' },
];
const effortLabel = (value) => (EFFORTS.find((e) => e.value === value) || EFFORTS[0]).label;

// ── What Meccha may do ───────────────────────────────────────────────────

/** Change the mode. Full access is explained once, before it is first on. */
export function choosePermissionMode(mode) {
  if (mode !== 'bypassPermissions' || state.permissionMode === mode || prefs().fullAccessExplained) {
    setPermissionMode(mode);
    return;
  }
  openDialog({
    title: 'Turn on full access?',
    body: [
      'Meccha will change files and run commands without asking you first. That includes deleting files, installing programs and using the network, also outside this folder. It covers your programs and the browser too: there Meccha sends, buys and deletes without asking.',
      h('p', { style: { marginTop: 'var(--s2)' } }, 'Use it for work you can restore, such as a folder with a backup or in Git. The message box shows that it is on, and you can switch back there at any time.'),
    ],
    actions: [
      { label: 'Cancel', autofocus: true },
      {
        label: 'Turn on full access',
        kind: 'danger',
        run: () => {
          setPref('fullAccessExplained', true);
          setPermissionMode(mode);
        },
      },
    ],
  });
}

/** Shift+Tab in the message box: the next of the everyday modes. The others are chosen by name. */
export function nextMode() {
  const round = ['default', 'acceptEdits', 'plan'];
  const mode = round[(round.indexOf(state.permissionMode) + 1) % round.length];
  setPermissionMode(mode);
  sayAloud(`${modeInfo(mode).label}. ${modeInfo(mode).detail}`);
}

/** The modes as menu rows. */
export const MODE_MENU_WIDTH = 380;
export const modeItems = (done = () => {}) =>
  PERMISSION_MODES.map((m) => ({
    label: m.label,
    detail: m.detail,
    icon: m.icon,
    node: m.warn ? h('span.warn-ink', icon(m.icon)) : null,
    checked: m.value === state.permissionMode,
    run: () => {
      done();
      choosePermissionMode(m.value);
    },
  }));

export function modeChip(done) {
  const chip = h('button.chip.mode-chip', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false' });
  const draw = () => {
    const info = modeInfo(state.permissionMode);
    chip.classList.toggle('warn', !!info.warn);
    chip.dataset.tip = info.detail;
    chip.dataset.tipSide = 'top';
    chip.setAttribute('aria-label', `What Meccha may do: ${info.label}`);
    chip.replaceChildren(icon(info.icon, 14), h('span', info.label), icon('chevron-down', 12));
  };
  // In a low window an open ask has its place: the menu is still at the message box.
  const place = () => {
    const box = chip.closest('#composer');
    if (chip.offsetParent || !box) return chip;
    const { left, bottom } = box.getBoundingClientRect();
    return { x: left, y: bottom };
  };
  const open = () =>
    showMenu(
      place(),
      [
        { heading: 'What Meccha may do without asking' },
        ...modeItems(done),
        { separator: true },
        { heading: 'How far it goes by itself' },
        ...autonomyItems(done),
      ],
      { side: 'top', width: MODE_MENU_WIDTH, tall: true }
    );
  chip.addEventListener('click', open);
  on('mode', draw);
  draw();
  return { el: chip, open };
}

// ── The model ────────────────────────────────────────────────────────────

const short = (id) => String(id || '').split('/').pop();

export function modelChip(done) {
  const chip = h('button.chip.model-chip', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false' });
  let configured = ''; // the model in Meccha's own configuration
  let ready = true; // a server is configured
  let list = null; // { models, at } from the server
  let trouble = '';
  let loading = null;
  let menu = null;

  const draw = () => {
    const name = short(state.model || configured) || (ready ? 'Model' : 'Connect a model');
    chip.dataset.tip = state.model || configured || 'Choose a model';
    chip.dataset.tipSide = 'top';
    chip.setAttribute('aria-label', `Model: ${name}${state.effort ? `, thinking effort ${effortLabel(state.effort)}` : ''}`);
    chip.replaceChildren(h('span', name), state.effort ? h('em', effortLabel(state.effort)) : '', icon('chevron-down', 12));
  };

  const readProvider = async () => {
    try {
      const p = await window.meccha.providerGet();
      if (p && p.ok !== false) {
        configured = shownModel(p.model);
        ready = p.configured !== false;
      }
    } catch {}
    draw();
  };

  const load = () => {
    if (loading) return loading;
    trouble = '';
    loading = (async () => {
      let res;
      try {
        res = await window.meccha.modelsList();
      } catch (err) {
        res = { ok: false, error: String((err && err.message) || err) };
      }
      loading = null;
      if (res && res.ok) {
        list = { models: (res.models || []).filter((m) => m && m.id), at: Date.now() };
        if (shownModel(res.current)) configured = res.current;
      } else {
        trouble = (res && res.error) || 'The model server is not answering.';
      }
      draw();
      // Fill the menu in place if it is still the one on screen.
      if (menu && document.contains(menu)) show(true);
    })();
    return loading;
  };

  const settings = () => runAction('settings.open', 'model');

  const items = () => {
    if (!ready) {
      return [{ label: 'Connect a model', detail: 'Meccha needs a model server to work with.', icon: 'plug', run: settings }];
    }
    const pick = (model) => () => {
      setModel({ model });
      done();
    };
    const models = list ? list.models : [];
    const known = models.some((m) => m.id === configured);
    const out = known ? [] : [{ label: configured || 'Default', detail: 'From settings', checked: !state.model, run: pick(null) }];
    if (state.model && !models.some((m) => m.id === state.model)) {
      out.push({ label: state.model, detail: list ? 'The server does not offer it now' : '', checked: true, run: pick(state.model) });
    }
    for (const m of models) {
      const own = m.id === configured;
      out.push({ label: m.id, detail: own ? 'From settings' : '', checked: state.model ? state.model === m.id : own, run: pick(own ? null : m.id) });
    }
    if (loading && !list) out.push({ label: 'Asking the server for its models…', node: h('span.spin', icon('loader-circle')), disabled: true });
    if (trouble) {
      out.push({ separator: true }, { heading: 'The server did not send its list of models' }, { label: 'Try again', detail: trouble, icon: 'refresh-cw', run: () => { load(); show(); } });
    } else if (list && !models.length) {
      out.push({ label: 'The server lists no models', detail: 'The one from settings is used.', disabled: true });
    }
    return out;
  };

  // How much the model thinks, at the foot of the menu: a click, or ← and →.
  // Under it the way to the settings, a row like the others.
  const effortRow = () => {
    const set = (value) => {
      setModel({ effort: value });
      for (const b of row.children) b.setAttribute('aria-checked', String(b.dataset.value === String(value)));
    };
    const row = h(
      'div.segmented',
      { role: 'radiogroup', 'aria-label': 'Thinking effort' },
      EFFORTS.map((e) => h('button', { type: 'button', role: 'radio', tabindex: '-1', dataset: { value: String(e.value) }, 'aria-checked': String(state.effort === e.value), onclick: () => set(e.value) }, e.label))
    );
    const move = (ev) => {
      if (ev.key !== 'ArrowLeft' && ev.key !== 'ArrowRight') return;
      if (ev.target.tagName === 'INPUT' && ev.target.value) return;
      ev.preventDefault();
      const at = EFFORTS.findIndex((e) => e.value === state.effort) + (ev.key === 'ArrowRight' ? 1 : -1);
      if (EFFORTS[at]) set(EFFORTS[at].value);
    };
    const more = h('button.menu-item', { type: 'button', role: 'menuitem', tabindex: '-1', onclick: () => { closeMenu(); settings(); } }, icon('settings-2'), h('span.menu-text', h('span', 'Model settings')));
    return { el: h('div.menu-effort', h('div.menu-label', 'Thinking effort'), row, h('div.menu-sep', { role: 'separator' }), more), move };
  };

  function show(again = false) {
    if (again) closeMenu();
    const many = list && list.models.length > 9;
    const el = showMenu(chip, items(), {
      side: 'top',
      align: 'end',
      width: 320,
      search: many ? 'Find a model' : undefined,
      onClose: () => {
        if (menu === el) menu = null;
      },
    });
    menu = el;
    if (!el) return;
    if (again) el.style.animation = 'none';
    if (ready) {
      const effort = effortRow();
      el.append(effort.el);
      el.addEventListener('keydown', effort.move);
      // The menu was placed before it had this row.
      const at = chip.getBoundingClientRect();
      const top = at.top - el.offsetHeight - 5;
      el.style.top = `${Math.round(top >= 8 ? top : Math.min(at.bottom + 5, window.innerHeight - el.offsetHeight - 8))}px`;
    }
  }

  const open = () => {
    if (ready && (!list || Date.now() - list.at > 60e3)) load();
    show();
  };

  chip.addEventListener('click', open);
  on('model', draw);
  on('provider', () => {
    list = null;
    trouble = '';
    readProvider();
  });
  draw();
  readProvider();
  return { el: chip, open };
}
