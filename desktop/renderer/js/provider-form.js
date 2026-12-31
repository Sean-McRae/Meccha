// The connection to the model server, as a form. Settings and the first run
// show the same one; whoever shows it draws the buttons from form.view().
// What was typed is tried first and saved only when it works, or when the
// person says so: a wrong key does not replace a connection that is in use.
import { state, setModel } from './state.js';
import { emit } from './bus.js';
import { h, clear } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu, closeMenu } from './ui/menu.js';
import { uid, segmented, details, errorText } from './settings/kit.js';
import { PRESETS, readAddress, hostOf, originOf, isThisComputer, keyIsExposed, requestUrl, presetOf, shownModel, formFrom, formErrors, formChange, savedAfter, explainProblem, seconds } from './settings/connection.js';

const OTHER = 'Any other address, in your network or online';

const ask = async (call) => {
  try {
    return (await call()) || { ok: false, error: 'No answer.' };
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
};

export const readProvider = () => ask(() => window.meccha.providerGet());

/**
 * createProviderForm({ saved, draft, first, onview }) →
 *   { el, submit(), stop(), undo(), draft(), view(), focus() }
 * saved: what providerGet() answered. draft: draft() of an earlier form, to
 * go on where the person left. first: the first run, which leaves out what
 * can wait. The fields come once a server is chosen. reveal: the id of the setting somebody looks for.
 * onview(view) hears about { phase, dirty, saved }
 * with phase idle | working | choose | passed | failed. passed: it is saved.
 */
export function createProviderForm({ saved, draft = null, first = false, reveal = '', onview = () => {} }) {
  let form = { ...formFrom(saved), ...(draft || {}) };
  let phase = 'idle';
  let round = 0; // a new number makes the answers of an older test worthless
  let errors = {};
  let models = null; // { of, ids }: the list of the server and key in `of`
  const looksFor = (/-(address|protocol|key|small)$/.exec(reveal) || [])[1];
  let started = !!form.address || !!looksFor;
  let own = !presetOf(form.address); // a server of the person's own: its address is asked first
  // What most people leave as it is stays under More; what is set there is in sight.
  const needsMore = () => form.keyMode === 'env' || (!first && !!form.small) || form.protocol !== (presetOf(form.address) || { protocol: 'openai' }).protocol;
  let open = needsMore() || looksFor === 'protocol' || looksFor === 'small' || (looksFor === 'address' && !own);
  const id = uid('provider');

  const dirty = () => !!formChange({ ...given(), address: readAddress(form.address).url || form.address }, saved) || (form.keyMode === 'paste' && !!form.key);
  const view = () => ({ phase, dirty: started && dirty(), saved, started });
  const setPhase = (next) => {
    phase = next;
    // Not `disabled`: that would throw the keyboard's place away.
    const busy = phase === 'working';
    fields.setAttribute('aria-disabled', String(busy));
    for (const control of fields.querySelectorAll('input')) control.readOnly = busy;
    onview(view());
  };

  // ── Fields ─────────────────────────────────────────────────────────────

  const input = (name, props) =>
    h('input.field', {
      id: `${id}-${name}`,
      type: 'text',
      spellcheck: 'false',
      autocomplete: 'off',
      autocapitalize: 'off',
      'aria-describedby': `${id}-${name}-help ${id}-${name}-error`,
      oninput: (ev) => {
        form[name] = ev.target.value;
        if (name === 'key') form.keyMode = form.key || !own ? 'paste' : 'none';
        edited(name);
      },
      ...props,
    });
  const field = (name, label, control, help) =>
    h(
      'div.form-field',
      { dataset: { setting: `model-${name}` } },
      h('label.set-label', { for: `${id}-${name}` }, label),
      control,
      h('div.form-error', { id: `${id}-${name}-error`, role: 'alert' }),
      h('div.form-help', { id: `${id}-${name}-help` }, help || null)
    );

  const address = input('address', { placeholder: 'http://localhost:11434/v1', class: 'mono-field', onblur: () => tidyAddress() });
  const key = input('key', { type: 'password', placeholder: 'Paste the key' });
  const env = input('env', { placeholder: 'MODEL_API_KEY', class: 'mono-field' });
  const model = input('model', { placeholder: 'Name of the model', role: 'combobox', 'aria-expanded': 'false', 'aria-haspopup': 'menu' });
  const small = input('small', { placeholder: 'Same as the model' });

  const showKey = h('button.icon-btn.sm', { type: 'button', 'data-tip': 'Show the key', onclick: () => {
    const hidden = key.type === 'password';
    key.type = hidden ? 'text' : 'password';
    showKey.replaceChildren(icon(hidden ? 'eye-off' : 'eye'));
    showKey.dataset.tip = hidden ? 'Hide the key' : 'Show the key';
  } }, icon('eye'));
  const listButton = (target) => {
    const button = h('button.icon-btn.sm', { type: 'button', 'data-tip': 'Choose from the server’s list', onclick: () => pickModel(target, button) }, icon('chevrons-up-down'));
    return button;
  };
  const modelButton = listButton('model');
  const smallButton = listButton('small');
  for (const [control, target, button] of [[model, 'model', modelButton], [small, 'small', smallButton]]) {
    control.addEventListener('keydown', (ev) => {
      if (ev.key !== 'ArrowDown' || button.disabled) return;
      ev.preventDefault();
      pickModel(target, button);
    });
    control.addEventListener('pointerdown', closeMenu);
  }

  const presets = h(
    'div.presets',
    { role: 'group', 'aria-label': 'Where the model runs', dataset: { setting: 'model-server' } },
    [
      ['On this computer', 'Free, and what you write stays here. Good models need a strong computer.', true],
      ['Online', 'Strong models on any computer. Most are paid by use, and you need a key.', false],
    ].map(([title, words, local]) =>
      h('div.preset-group', h('div.preset-title', h('strong', title), words), PRESETS.filter((p) => !!p.local === local).map((p) =>
        h('button.preset', { type: 'button', dataset: { preset: p.id }, onclick: () => usePreset(p) }, h('span.preset-name', p.name), h('span.preset-host', p.about))
      ))
    )
  );
  const otherCard = h('button.preset.other', { type: 'button', onclick: () => useOther() }, h('span.preset-name', 'Another server'), h('span.preset-host', OTHER));
  presets.append(otherCard);
  const getLink = h('button.link', { type: 'button', onclick: () => window.meccha.openExternal(getLink.dataset.url) });
  const needs = h('span');
  const getIt = h('div.form-help.get-it', needs, getLink);

  const protocol = segmented({
    label: 'API style',
    value: form.protocol,
    options: [{ value: 'openai', label: 'OpenAI style' }, { value: 'anthropic', label: 'Anthropic style' }],
    onchange: (value) => { form.protocol = value; edited('protocol'); },
  });
  const goesTo = h('div.form-help');

  const wantsKey = () => !own && !!(presetOf(readAddress(form.address).url) || {}).keyPage;
  const keyMode = segmented({
    label: 'Where the key is',
    value: form.keyMode === 'env' ? 'env' : 'field',
    options: [{ value: 'field', label: 'In the field above' }, { value: 'env', label: 'In an environment variable' }],
    onchange: (value) => {
      form.keyMode = value === 'env' ? 'env' : hasSavedKey() ? 'keep' : form.key || wantsKey() ? 'paste' : 'none';
      edited('key');
    },
  });
  const useKey = (mode) => () => {
    Object.assign(form, { keyMode: mode, key: '' });
    edited('key');
    if (mode !== 'keep') key.focus();
  };
  const removeKey = h('button.btn.sm', { type: 'button', onclick: useKey('none') }, 'Remove');
  const savedKey = h('div.saved-key', icon('key-round'), h('span', 'A key is saved'), h('button.btn.sm', { type: 'button', onclick: useKey('paste') }, 'Replace'), removeKey);
  const inVariable = h('div.saved-key', icon('key-round'), h('span'));
  const keyBox = h('div.with-button', key, showKey);
  const keyLink = h('button.link', { type: 'button', onclick: () => window.meccha.openExternal(keyLink.dataset.url) });
  const keepKey = h('button.link', { type: 'button', onclick: useKey('keep') }, 'Keep the saved key');
  const keyHelp = h('span');
  const keyField = field('key', 'Key', [savedKey, inVariable, keyBox], [keyHelp, keepKey, keyLink]);
  const modeField = h('div.form-field', h('div.set-label', 'Where the key is'), keyMode);
  const envField = field('env', 'Name of the variable', env, 'Set it for your account, then restart Meccha. One that only another program has is not seen here.');
  envField.classList.add('sub');
  const noValue = h('div.form-help.warn', icon('triangle-alert', 14), 'This variable has no value here yet.');
  const exposed = h('div.form-help.warn', icon('triangle-alert', 14), 'This address is not encrypted: others on the network could read the key. Use https:// if the server has it.');

  const modelHelp = h('span');
  const smallField = first ? null : field('small', 'Small model', h('div.with-button', small, smallButton), 'Does quick side work such as summaries. Leave it empty to use the model above.');
  const addressField = field('address', 'Address', address, null);
  const styleField = h('div.form-field', { dataset: { setting: 'model-protocol' } }, h('div.set-label', 'API style'), protocol, goesTo);
  const moreWords = h('span.more-words');
  const more = h('div.form-more', { id: `${id}-more` }, styleField, modeField, envField, noValue, smallField);
  const moreButton = h('button.more-button', { type: 'button', 'aria-controls': more.id, onclick: () => { open = !open; sync(); } }, icon('chevron-right', 14), h('span', 'More'), moreWords);
  const rest = h(
    'div.form-rest',
    getIt,
    keyField,
    exposed,
    field('model', 'Model', h('div.with-button', model, modelButton), modelHelp),
    moreButton,
    more
  );
  const replaces = h('div.form-help.replaces');
  const report = h('div.form-report', { 'aria-live': 'polite' });
  const fields = h('fieldset.form-fields', presets, rest);
  // While it is tried, nothing in the form changes; moving through it and copying go on.
  const hold = (ev) => {
    if (phase !== 'working') return;
    const typing = ev.target instanceof HTMLInputElement;
    if (ev.type === 'click' ? typing : ['Tab', 'Escape'].includes(ev.key) || ev.ctrlKey || ev.metaKey || (typing && ev.key !== 'ArrowDown')) return;
    ev.preventDefault();
    ev.stopPropagation();
  };
  fields.addEventListener('click', hold, true);
  fields.addEventListener('keydown', hold, true);
  // Enter in a field submits, and the CSP forbids a real submission anyway.
  const el = h('form.provider-form', { novalidate: true, autocomplete: 'off', onsubmit: (ev) => { ev.preventDefault(); submit(); } }, fields, replaces, report, h('button.sr-only', { type: 'submit', tabindex: '-1', 'aria-hidden': 'true' }));

  const hasSavedKey = () => !!saved && saved.hasKey && !saved.keyEnv && saved.auth !== 'none' && originOf(readAddress(form.address).url) === originOf(saved.baseUrl);
  // The saved key goes to no other server: there an empty field means none.
  const given = () => (own && form.keyMode === 'keep' && !hasSavedKey() ? { ...form, keyMode: 'none' } : form);
  const moved = () => !!saved && saved.configured && hostOf(readAddress(form.address).url || '') !== hostOf(saved.baseUrl);

  // ── Drawing ────────────────────────────────────────────────────────────

  function drawErrors() {
    for (const [name, control] of Object.entries({ address, key, env, model, small })) {
      control.setAttribute('aria-invalid', String(!!errors[name]));
      const slot = el.querySelector(`#${id}-${name}-error`);
      if (slot) clear(slot).append(...(errors[name] ? [icon('circle-alert', 14), h('span', errors[name])] : []));
    }
  }

  function sync() {
    const { url } = readAddress(form.address);
    const preset = presetOf(url || form.address);
    for (const [control, name] of [[address, 'address'], [key, 'key'], [env, 'env'], [model, 'model'], [small, 'small']]) {
      if (control.value !== form[name]) control.value = form[name];
    }
    for (const button of presets.querySelectorAll('.preset')) button.setAttribute('aria-pressed', String(button === otherCard ? started && (own || !preset) : !own && !!preset && preset.id === button.dataset.preset));
    otherCard.lastChild.textContent = ((own || !preset) && hostOf(url)) || OTHER;
    rest.classList.toggle('hidden', !started);
    // It changes its place only with the card that is chosen, never under somebody's typing.
    if (own && addressField.parentNode !== rest) keyField.before(addressField);
    if (!own && addressField.parentNode !== more) more.prepend(addressField);
    if (errors.env || (errors.address && !own)) open = true;
    more.classList.toggle('hidden', !open);
    moreButton.setAttribute('aria-expanded', String(open));
    moreWords.textContent = open ? '' : `${own ? '' : 'Address, '}API style, key in a variable${first ? '' : ', small model'}`.replace(/^k|^A/, (c) => c.toUpperCase());
    // Most programs on this computer have no key.
    keyField.classList.toggle('hidden', !open && !own && !!preset && !!preset.local && form.keyMode === 'none');
    const get = preset && preset.getPage && hostOf(url) !== hostOf(saved && saved.configured ? saved.baseUrl : '');
    getIt.classList.toggle('hidden', !get);
    if (get) {
      needs.textContent = `${preset.name} must be ${preset.ready}.`;
      getLink.textContent = `Get ${preset.name}`;
      getLink.dataset.url = preset.getPage;
    }
    protocol.set(form.protocol);
    goesTo.textContent = url ? `Messages go to ${requestUrl(url, form.protocol)}` : 'How the server expects messages. Most use the OpenAI style, also those on your own computer.';
    keyMode.set(form.keyMode === 'env' ? 'env' : 'field');
    removeKey.classList.toggle('hidden', wantsKey());
    inVariable.classList.toggle('hidden', form.keyMode !== 'env');
    // A key put there by mistake is not shown a second time.
    inVariable.lastChild.textContent = formErrors(given(), saved).env ? 'Read from the variable named below' : `Read from the variable ${form.env.trim()}`;
    savedKey.classList.toggle('hidden', form.keyMode !== 'keep' || !hasSavedKey());
    keyBox.classList.toggle('hidden', form.keyMode === 'env' || (form.keyMode === 'keep' && hasSavedKey()));
    keepKey.classList.toggle('hidden', !(['paste', 'none'].includes(form.keyMode) && hasSavedKey()));
    envField.classList.toggle('hidden', form.keyMode !== 'env');
    const getsKey = !!(preset && preset.keyPage) && form.keyMode !== 'env' && !hasSavedKey();
    keyLink.classList.toggle('hidden', !getsKey);
    if (getsKey) {
      keyLink.dataset.url = preset.keyPage;
      keyLink.textContent = `Get a key from ${preset.name}`;
    }
    keyHelp.textContent =
      given().keyMode === 'none' ? (preset && preset.keyPage ? `${preset.name} does not answer without a key.` : 'Leave it empty when the server asks for none, as most on your own computer do.')
      : form.keyMode === 'env' ? 'Meccha reads the key from your system and never writes it down.'
      : `${getsKey ? `A key is like a password: ${preset.name} gives you one on its website. It is kept` : 'Kept'} as plain text in Meccha’s configuration file on this computer, and sent only to ${hostOf(url) || 'this server'}.`;
    noValue.classList.toggle('hidden', !(form.keyMode === 'env' && saved && saved.hasKey === false && saved.keyEnv && saved.keyEnv === form.env.trim()));
    exposed.classList.toggle('hidden', given().keyMode === 'none' || !url || !keyIsExposed(url));
    const listable = canList();
    for (const button of [modelButton, smallButton]) button.disabled = !listable;
    modelHelp.textContent = listable ? 'Choose from the list, or type the exact name.' : 'Type the exact name, or leave it empty: Meccha then asks the server what it has.';
    const losesKey = moved() && saved.hasKey && !saved.keyEnv && saved.auth !== 'none';
    replaces.classList.toggle('hidden', !moved() || !started);
    replaces.textContent = moved() ? `Once the test passes, this replaces the connection to ${hostOf(saved.baseUrl)}${losesKey ? ' and forgets its key' : ''}.` : '';
    drawErrors();
  }

  // A server can be asked as soon as address and key could be used.
  const canList = () => started && !['address', 'key', 'env'].some((name) => formErrors(given(), saved)[name]);
  const change = () => formChange(given(), saved);

  function edited(name) {
    delete errors[name];
    if (name === 'key') delete errors.env;
    if (name === 'address') delete errors.key;
    if (phase !== 'idle' && phase !== 'working') {
      clear(report);
      phase = 'idle';
    }
    sync();
    onview(view());
  }

  function tidyAddress() {
    if (!form.address.trim()) return;
    const { url, error } = readAddress(form.address);
    if (url) form.address = url;
    if (error) errors.address = error;
    sync();
  }

  function usePreset(preset) {
    const { url } = readAddress(form.address);
    started = true;
    if (own || hostOf(url) !== hostOf(preset.address)) {
      const back = !!saved && saved.configured && hostOf(saved.baseUrl) === hostOf(preset.address);
      const was = formFrom(saved);
      Object.assign(form, { model: back ? was.model : '', small: back ? was.small : '', key: '', keyMode: back ? was.keyMode : preset.key, env: back ? was.env : preset.env || '' });
    }
    Object.assign(form, { address: preset.address, protocol: preset.protocol });
    own = false;
    open = needsMore();
    errors = {};
    edited('address');
    if (form.keyMode === 'paste') key.focus();
  }

  function useOther() {
    const back = !own && !!presetOf(readAddress(form.address).url);
    started = true;
    own = true;
    if (back) {
      // Back to the person's own server, or an empty form for a new one.
      const was = saved && saved.configured && !presetOf(saved.baseUrl) ? saved : null;
      form = formFrom(was);
      open = needsMore();
      errors = {};
      edited('address');
    } else {
      sync();
      onview(view());
    }
    address.focus();
  }

  // ── The list of models ─────────────────────────────────────────────────

  async function loadModels() {
    const { model: _model, smallModel: _small, ...server } = change() || {};
    const of = JSON.stringify([saved && saved.baseUrl, server]);
    if (models && models.of === of) return { ok: true, models: models.ids };
    const answer = await ask(() => window.meccha.modelsList(Object.keys(server).length ? server : undefined));
    if (!answer.ok) return answer;
    models = { of, ids: (answer.models || []).map((m) => m.id).filter(Boolean) };
    return { ok: true, models: models.ids };
  }

  /** A program on this computer that lists nothing has nothing downloaded yet. */
  function noModels(instead) {
    const preset = presetOf(readAddress(form.address).url);
    return preset && preset.local ? `${preset.name} answers, but has no model yet. Download one in it, then try again.` : `The server lists no models. ${instead}`;
  }

  async function pickModel(target, button, list = null) {
    const control = target === 'model' ? model : small;
    if (!list) {
      tidyAddress();
      button.replaceChildren(icon('loader-circle'));
      button.firstChild.classList.add('spin');
      const answer = await loadModels();
      button.replaceChildren(icon('chevrons-up-down'));
      if (!el.isConnected) return;
      if (!answer.ok || !answer.models.length) {
        errors[target] = answer.ok ? noModels('Type the name instead.') : `${explainProblem(answer.error, where()).title} Type the name instead.`;
        drawErrors();
        control.focus();
        return;
      }
      list = answer.models;
    }
    const choose = (name) => {
      form[target] = name;
      const waited = phase === 'choose' && target === 'model';
      edited(target);
      control.focus();
      if (waited) submit();
    };
    const items = list.map((name) => ({ label: name, checked: name === form[target], run: () => choose(name) }));
    if (target === 'small') items.unshift({ label: 'Same as the model', checked: !form.small, run: () => choose('') }, { separator: true });
    control.setAttribute('aria-expanded', 'true');
    const box = control.parentElement;
    showMenu(box, items, {
      width: box.offsetWidth,
      search: list.length > 8 ? 'Find a model' : null,
      onClose: () => {
        control.setAttribute('aria-expanded', 'false');
        box.removeAttribute('aria-expanded'); // the field says it, not the box around it
      },
    });
    box.removeAttribute('aria-expanded');
  }

  // ── Test, then save ──────────────────────────────────────────────────────

  const where = () => ({ address: readAddress(form.address).url || '', model: form.model.trim(), env: form.keyMode === 'env' ? form.env : '' });

  function step(text) {
    const mark = h('span.check-step-mark', icon('loader-circle'));
    mark.firstChild.classList.add('spin');
    const words = h('span.step-words', text);
    const line = h('li.check-step', mark, words);
    list().append(line);
    line.scrollIntoView({ block: 'nearest' });
    const finish = (ok, next = text, detail = '') => {
      line.classList.add(ok ? 'ok' : 'bad');
      mark.replaceChildren(icon(ok ? 'check' : 'x'));
      clear(words).append(next, detail ? h('span.check-step-detail', detail) : '');
    };
    finish.remove = () => line.remove();
    return finish;
  }
  const list = () => report.querySelector('.check-steps') || report.appendChild(h('ul.check-steps'));

  function fail(problem, raw, keep = null) {
    const target = problem.field && { address, key: form.keyMode === 'paste' ? key : null, env, model }[problem.field];
    report.append(
      h('div.notice.danger.form-problem', icon('circle-alert'), h('div.grow.selectable', h('strong', problem.title), h('p', problem.hint), raw && raw !== problem.title ? details(raw) : null, keep))
    );
    // What the test failed on is in sight, wherever it stands.
    if (problem.field === 'env' || problem.style) open = true;
    setPhase('failed');
    sync();
    if (target && el.contains(document.activeElement) === false) target.focus();
    report.lastChild.scrollIntoView({ block: 'nearest' });
  }

  async function submit() {
    if (phase === 'working') return;
    closeMenu();
    if (!started) return;
    tidyAddress();
    errors = formErrors(given(), saved);
    sync();
    const wrong = ['address', 'key', 'env'].find((name) => errors[name]);
    if (wrong) {
      ({ address, key, env })[wrong].focus();
      return;
    }
    const mine = (round += 1);
    const stale = () => mine !== round;
    clear(report);
    setPhase('working');

    if (!form.model.trim()) {
      const done = step(`Asking ${hostOf(form.address)} for its models`);
      const answer = await loadModels();
      if (stale()) return;
      if (!answer.ok) {
        done(false, 'No list of models');
        fail(explainProblem(answer.error, where()), answer.error, saveAnyway());
        return;
      }
      done(true, `${hostOf(form.address)} answers`);
      if (answer.models.length !== 1) {
        errors.model = answer.models.length ? '' : noModels('Type the name.');
        setPhase('choose');
        sync();
        clear(modelHelp).append(answer.models.length ? h('strong', `Now choose one of ${answer.models.length} models.`) : '');
        model.scrollIntoView({ block: 'center' });
        model.focus();
        if (answer.models.length) pickModel('model', modelButton, answer.models);
        return;
      }
      [form.model] = answer.models;
      sync();
    }

    const done = step(isThisComputer(form.address) ? `Asking ${form.model} to answer. The first time can take a minute` : `Asking ${form.model} to answer`);
    const answer = await ask(() => window.meccha.providerTest(change() || undefined));
    if (stale()) return;
    done.remove();
    const checks = answer.checks || [];
    for (const check of checks) step(check.name)(check.ok, check.name, check.ok ? check.detail || '' : '');
    if (!answer.ok) {
      if (!checks.length) step('Test')(false, 'No useful answer');
      const bad = checks.find((c) => !c.ok);
      const raw = answer.error || (bad && bad.detail) || '';
      fail(explainProblem(raw, where()), raw, saveAnyway());
      return;
    }
    if (!(await save(stale))) return;
    settled(`${shownModel(answer.model) || form.model} is ready.`, answer.ms ? ` The test took ${seconds(answer.ms)}.` : '');
  }

  /** Write down what is in the form. False when that failed or nobody waits for it any more. */
  async function save(stale) {
    const now = change();
    if (!now) return true;
    const done = step('Saving the connection');
    const answer = await ask(() => window.meccha.providerSet(now));
    if (!answer.ok) {
      if (stale()) return false;
      done(false, 'Not saved');
      fail({ title: 'The connection could not be saved.', hint: 'Nothing changed, and what you typed is still here.' }, answer.error);
      return false;
    }
    saved = savedAfter(saved, now);
    if (now.apiKey) Object.assign(form, { key: '', keyMode: 'keep' });
    // A model picked in the message box belonged to the old choice.
    if (('model' in now || now.baseUrl) && state.model) setModel({ model: null });
    emit('provider');
    if (stale()) return false;
    done(true, 'Saved');
    return true;
  }

  function settled(title, words) {
    report.append(h('div.form-success', { role: 'status' }, icon('circle-check'), h('span', h('strong', title), words)));
    setPhase('passed');
    sync();
    report.lastChild.scrollIntoView({ block: 'nearest' });
  }

  /** For a server that is off right now, or a test that is wrong. */
  function saveAnyway() {
    if (!change()) return null;
    const kept = saved && saved.configured ? h('p', `Nothing was saved. Meccha still uses ${shownModel(saved.model) || 'the model'} at ${hostOf(saved.baseUrl)}.`) : null;
    const button = h('button.btn.sm.save-anyway', {
      type: 'button',
      onclick: async () => {
        if (phase === 'working') return;
        const mine = (round += 1);
        clear(report);
        setPhase('working');
        if (await save(() => mine !== round)) settled('Saved without a passed test.', ' Meccha uses this connection from now on.');
      },
    }, 'Save anyway');
    return [kept, button];
  }

  function stop() {
    if (phase !== 'working') return;
    round += 1;
    clear(report);
    setPhase('idle');
    sync();
  }

  function undo() {
    form = formFrom(saved);
    own = !presetOf(form.address);
    open = needsMore();
    errors = {};
    clear(report);
    phase = 'idle';
    started = !!form.address;
    sync();
    onview(view());
  }

  sync();
  return {
    el,
    submit,
    stop,
    undo,
    view,
    draft: () => (started && dirty() ? { ...form } : null),
    focus: () => (started ? (form.address ? model : address) : presets.querySelector('.preset')).focus(),
  };
}
