// The two chips in the message box: what Meccha may do, and which model does
// it. The menus come from ui/menu.js; the model list comes from the server.
import { state, modeInfo, PERMISSION_MODES, setPermissionMode, setModel, prefs, setPref } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu, closeMenu } from '../ui/menu.js';
import { openDialog } from '../ui/dialog.js';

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
      'Meccha will change files and run commands without asking you first. That includes deleting files, installing programs and using the network, also outside this folder.',
      h('p', { style: { marginTop: 'var(--s2)' } }, 'It suits work you can undo, such as a folder under version control. The message box shows that it is on, and you can switch back there at any time.'),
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
  const open = () =>
    showMenu(
      chip,
      [
        { heading: 'What Meccha may do without asking' },
        ...PERMISSION_MODES.map((m) => ({
          label: m.label,
          detail: m.detail,
          icon: m.icon,
          node: m.warn ? h('span.warn-ink', icon(m.icon)) : null,
          checked: m.value === state.permissionMode,
          run: () => {
            done();
            choosePermissionMode(m.value);
          },
        })),
      ],
      { side: 'top', width: 340 }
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
    chip.setAttribute('aria-label', `Model: ${name}${state.effort ? `, effort ${effortLabel(state.effort)}` : ''}`);
    chip.replaceChildren(h('span', name), state.effort ? h('em', effortLabel(state.effort)) : '', icon('chevron-down', 12));
  };

  const readProvider = async () => {
    try {
      const p = await window.meccha.providerGet();
      if (p && p.ok !== false) {
        configured = p.model || '';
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
        if (res.current) configured = res.current;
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
    const out = [{ label: configured ? `Default (${short(configured)})` : 'Default', detail: 'The model from settings', checked: !state.model, run: pick(null) }];
    const models = list ? list.models : [];
    if (state.model && !models.some((m) => m.id === state.model)) {
      out.push({ label: state.model, detail: list ? 'The server does not offer it now' : '', checked: true, run: pick(state.model) });
    }
    for (const m of models) out.push({ label: m.id, checked: state.model === m.id, run: pick(m.id) });
    if (loading && !list) out.push({ label: 'Asking the server for its models…', node: h('span.spin', icon('loader-circle')), disabled: true });
    if (trouble) {
      out.push({ separator: true }, { heading: 'The server did not send its list of models' }, { label: 'Try again', detail: trouble, icon: 'refresh-cw', run: () => { load(); show(); } });
    } else if (list && !models.length) {
      out.push({ label: 'The server lists no models', detail: 'The one from settings is used.', disabled: true });
    }
    out.push({ separator: true }, { label: 'Model settings', icon: 'settings-2', run: settings });
    return out;
  };

  // How much the model thinks, at the foot of the menu: a click, or ← and →.
  const effortRow = () => {
    const set = (value) => {
      setModel({ effort: value });
      for (const b of row.children) b.setAttribute('aria-checked', String(b.dataset.value === String(value)));
    };
    const row = h(
      'div.segmented',
      { role: 'radiogroup', 'aria-label': 'Effort' },
      EFFORTS.map((e) => h('button', { type: 'button', role: 'radio', tabindex: '-1', dataset: { value: String(e.value) }, 'aria-checked': String(state.effort === e.value), onclick: () => set(e.value) }, e.label))
    );
    const move = (ev) => {
      if (ev.key !== 'ArrowLeft' && ev.key !== 'ArrowRight') return;
      if (ev.target.tagName === 'INPUT' && ev.target.value) return;
      ev.preventDefault();
      const at = EFFORTS.findIndex((e) => e.value === state.effort) + (ev.key === 'ArrowRight' ? 1 : -1);
      if (EFFORTS[at]) set(EFFORTS[at].value);
    };
    return { el: h('div.menu-effort', h('div.menu-label', 'Effort'), row), move };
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
