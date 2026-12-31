// The few shapes the settings pages are made of. Everything you can press in
// them comes from the component kit.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';

let count = 0;
export const uid = (name = 'set') => `${name}-${(count += 1)}`;

export function section(title, ...children) {
  const id = uid('section');
  return h('section.set-section', { 'aria-labelledby': title ? id : null }, title ? h('h3', { id }, title) : null, children);
}

/**
 * One setting: words on the left, its control on the right. `id` is what the
 * search jumps to. `stack` puts the control under the words.
 */
export function row({ id, label, detail, control, stack = false, labelFor }) {
  const detailId = detail ? uid('detail') : null;
  const target = labelFor || (control instanceof HTMLInputElement ? (control.id = control.id || uid('field')) : null);
  if (detailId && control) (labelFor ? control.querySelector(`#${labelFor}`) || control : control).setAttribute('aria-describedby', detailId);
  return h(
    'div.set-row',
    { class: stack ? 'stack' : '', dataset: id ? { setting: id } : {} },
    h('div.set-words', h(target ? 'label.set-label' : 'div.set-label', target ? { for: target } : null, label), detail ? h('div.set-detail', { id: detailId }, detail) : null),
    control
  );
}

export const switchRow = ({ id, label, detail, checked, onchange }) => row({ id, label, detail, control: onOff({ checked, onchange }) });

/** On or off, for a row that names it. `set(on)` puts it back without a change being told. */
export function onOff({ label, checked, onchange }) {
  const control = h('input.switch', { type: 'checkbox', role: 'switch', 'aria-label': label, checked: !!checked, onchange: () => onchange(control.checked) });
  control.set = (on) => { control.checked = !!on; };
  return control;
}

/** A segmented control that behaves like radio buttons. */
export function segmented({ label, options, value, onchange }) {
  let current = value;
  const buttons = options.map((option) =>
    h('button', { type: 'button', role: 'radio', onclick: () => choose(option.value) }, option.icon ? icon(option.icon, 14) : null, option.label)
  );
  const el = h('div.segmented', { role: 'radiogroup', 'aria-label': label }, buttons);
  const draw = () =>
    buttons.forEach((button, i) => {
      const on = options[i].value === current;
      button.setAttribute('aria-checked', String(on));
      button.tabIndex = on || (i === 0 && !options.some((o) => o.value === current)) ? 0 : -1;
    });
  const choose = (next) => {
    if (next === current) return;
    current = next;
    draw();
    onchange(next);
  };
  el.addEventListener('keydown', (ev) => {
    const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[ev.key];
    if (!by) return;
    ev.preventDefault();
    const at = (buttons.indexOf(document.activeElement) + by + buttons.length) % buttons.length;
    buttons[at].focus();
    choose(options[at].value);
  });
  el.set = (next) => {
    current = next;
    draw();
  };
  draw();
  return el;
}

/** A button that shows the current choice and opens the rest as a menu. */
export function select({ label, options, value, onchange, width = 260 }) {
  let current = value;
  const words = h('span.truncate');
  const button = h('button.btn.set-select', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', onclick: () => open() }, words, icon('chevrons-up-down', 14));
  const draw = () => {
    const now = options.find((o) => o.value === current) || options[0];
    words.textContent = now ? now.label : '';
    button.setAttribute('aria-label', `${label}: ${words.textContent}`);
  };
  const open = () =>
    showMenu(
      button,
      options.map((o) => ({ label: o.label, detail: o.detail, checked: o.value === current, run: () => { current = o.value; draw(); onchange(o.value); } })),
      { align: 'end', width: Math.max(width, button.offsetWidth) }
    );
  button.set = (next, nextOptions) => {
    if (nextOptions) options = nextOptions;
    current = next;
    draw();
  };
  draw();
  return button;
}

/** Choices with a sentence each, as real radio buttons. */
export function choices({ label, options, value, onchange }) {
  const name = uid('choice');
  return h(
    'div.choices',
    { role: 'radiogroup', 'aria-label': label },
    options.map((o) => {
      const input = h('input.sr-only', { type: 'radio', name, value: o.value, checked: o.value === value, onchange: () => onchange(o.value) });
      return h(
        'label.choice',
        { class: o.warn ? 'warn' : '', dataset: { setting: o.id || o.value } },
        input,
        h('span.choice-icon', icon(o.icon, 18)),
        h('span.choice-words', h('span.choice-label', o.label, o.badge ? h('span.badge', o.badge) : null), h('span.choice-detail', o.detail)),
        h('span.choice-mark', icon('check', 16))
      );
    })
  );
}

/** notice('warn', 'triangle-alert', 'Text', button) */
export function notice(tone, name, words, ...actions) {
  return h('div.notice', { class: tone, role: tone === 'danger' ? 'alert' : null }, icon(name), h('div.grow', words), actions);
}

export const waiting = (text) => h('div.set-waiting', { role: 'status' }, icon('loader-circle', 16), h('span', text));

/** A button that says what it did for a moment. */
export function flash(button, text) {
  const before = [...button.childNodes];
  button.replaceChildren(icon('check', 14), text);
  setTimeout(() => button.replaceChildren(...before), 1600);
}

export function details(text, label = 'Details') {
  return h('details.set-more', h('summary', icon('chevron-right', 14), label), h('pre.selectable', text));
}

export const errorText = (err) => String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, '');
