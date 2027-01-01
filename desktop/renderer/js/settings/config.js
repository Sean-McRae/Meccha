// The settings the Meccha program keeps itself: `/config` names them, says
// what each can be, and changes them.
import { h, clear } from '../ui/dom.js';
import { runLine, facts, chatsAnew } from './session.js';
import { onOff, select } from './kit.js';
import { place, trouble, words } from './facts.js';

const setting = (action) => /^\/config set /.test(action.line);

/** The settings by section, without those `skip(one)` names. */
export function configSections(settings, skip = () => false) {
  const out = new Map();
  for (const one of settings) {
    if (skip(one)) continue;
    if (!out.has(one.section)) out.set(one.section, []);
    out.get(one.section).push({ ...one, options: (one.actions || []).filter(setting), more: (one.actions || []).filter((a) => !setting(a)) });
  }
  return [...out].map(([name, rows]) => ({ name, rows }));
}

export const sentence = (text) => (text ? text[0].toUpperCase() + text.slice(1) : '');

/** The control for one setting: a switch for on and off, else a list. `said`: a choice in the words of this window. */
export function configControl(one, put, label = one.label, said = {}) {
  const words = (value) => said[value] || sentence(value);
  const known = one.options.some((o) => o.label === one.value);
  if (known && one.options.length === 2 && one.options.every((o) => ['on', 'off'].includes(o.label))) {
    const control = onOff({ label, checked: one.value === 'on', onchange: (on) => put(one, on ? 'on' : 'off', () => control.set(one.value === 'on')) });
    return control;
  }
  const options = one.options.map((o) => ({ value: o.label, label: words(o.label) }));
  const control = select({ label, options: known ? options : [{ value: one.value, label: words(one.value) }, ...options], value: one.value, onchange: (value) => put(one, value, () => control.set(one.value)) });
  return control;
}

/** The settings of a page, read and kept. `draw(settings, put)`; `put(one, label, back)` changes one and answers whether it did. */
export function configPlace(ctx, draw, name = (one) => one.label) {
  const said = h('div', { role: 'status' });
  async function put(one, value, back) {
    const option = one.options.find((o) => o.label === value);
    if (!option) return false;
    const res = await runLine(option.line);
    if (!ctx.alive()) return res.ok;
    clear(said);
    if (!res.ok) {
      said.append(trouble(res, `“${name(one)}” was not changed.`));
      back();
      return false;
    }
    one.value = option.label;
    chatsAnew();
    // It may say more than yes: that there is no sandbox here, say.
    if (/⚠|but /.test(res.markdown)) said.append(words(res));
    return true;
  }
  const list = place({ ctx, label: 'Reading the settings', load: () => runLine('/config'), title: 'The settings could not be read.', draw: (res) => {
    const known = facts(res, 'config');
    return known ? draw(known.settings || [], put) : words(res) || h('p.set-text', 'This version of the Meccha program does not say.');
  } });
  ctx.on('workspace', () => { clear(list); list.read(); });
  list.read();
  return [said, list];
}
