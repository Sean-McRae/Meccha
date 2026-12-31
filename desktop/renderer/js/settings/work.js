import { h, clear } from '../ui/dom.js';
import { runAction } from '../actions.js';
import { formOf } from '../command-forms.js';
import { section, row, select, segmented } from './kit.js';
import { runLine, facts, chatsAnew } from './session.js';
import { place, trouble, words, fold } from './facts.js';

// These have a page of their own here, or belong to a terminal.
const ELSEWHERE = new Set(['provider', 'model', 'reasoning', 'permissions', 'trust-and-secrets', 'theme', 'motion', 'screen-reader', 'voice', 'window-title', 'memory']);
const SECTIONS = { Input: 'Writing', Notices: 'Notices of the background service' };
const FROM = { 'this folder': 'Set by this folder.', 'this session': 'Set for now only.' };

const sentence = (text) => (text ? text[0].toUpperCase() + text.slice(1) : '');
const setting = (action) => /^\/config set /.test(action.line);

/** The settings of the program that this page shows, by section. */
export function workSections(settings) {
  const out = new Map();
  for (const one of settings) {
    if (ELSEWHERE.has(one.name)) continue;
    if (!out.has(one.section)) out.set(one.section, []);
    out.get(one.section).push({ ...one, options: (one.actions || []).filter(setting), more: (one.actions || []).filter((a) => !setting(a)) });
  }
  return [...out].map(([name, rows]) => ({ title: SECTIONS[name] || name, rows }));
}

export default {
  id: 'work',
  title: 'Way of working',
  icon: 'sliders-horizontal',
  entries: [
    { id: 'look-first', label: 'Look first', words: 'web examples research before' },
    { id: 'second-opinion', label: 'Second opinion', words: 'review check verify' },
    { id: 'agents-at-once', label: 'Helpers at once', words: 'parallel swarm agents how many' },
    { id: 'questions', label: 'Questions of a mission', words: 'wait deadline answer' },
    { id: 'advisers', label: 'Advisers', words: 'mission decide' },
    { id: 'sandbox', label: 'Sandbox', words: 'commands folder network safe' },
    { id: 'prompt-polish', label: 'Prompt polish', words: 'clearer rewrite improve' },
    { id: 'keep-what-worked', label: 'Keep what worked', words: 'memory methods steps' },
    { id: 'recheck-notes', label: 'Recheck notes', words: 'memory verify idle' },
  ],
  build(ctx) {
    const said = h('div', { role: 'status' });
    async function put(one, option, back) {
      const res = await runLine(option.line);
      if (!ctx.alive()) return;
      clear(said);
      if (!res.ok) {
        said.append(trouble(res, `“${LABELS[one.name] || one.label}” was not changed.`));
        back();
        return;
      }
      one.value = option.label;
      chatsAnew();
      // It may say more than yes: that there is no sandbox here, say.
      if (/⚠|but /.test(res.markdown)) said.append(words(res));
    }
    const LABELS = { 'agents-at-once': 'Helpers at once' };
    function control(one) {
      const options = one.options.map((o) => ({ value: o.label, label: sentence(o.label) }));
      const known = options.some((o) => o.value === one.value);
      const label = LABELS[one.name] || one.label;
      const pick = (value) => put(one, one.options.find((o) => o.label === value), () => choose.set(one.value));
      const onOff = options.length === 2 && options.every((o) => ['on', 'off'].includes(o.value));
      const choose = onOff && known
        ? segmented({ label, options, value: one.value, onchange: pick })
        : select({ label, options: known ? options : [{ value: one.value, label: sentence(one.value) }, ...options], value: one.value, onchange: (value) => (one.options.some((o) => o.label === value) ? pick(value) : null) });
      return choose;
    }
    const about = (one) => [sentence(one.about || '').replace(/([^.!?])$/, '$1.').replace(/\bagents?\b/g, (w) => (w === 'agent' ? 'helper' : 'helpers')).replace(/through this terminal/, 'through your system'), FROM[one.from] ? ` ${FROM[one.from]}` : ''].join('');
    const list = place({ ctx, label: 'Reading the settings', load: () => runLine('/config'), title: 'The settings could not be read.', draw: (res) => {
      const known = facts(res, 'config');
      if (!known) return words(res) || h('p.set-text', 'This version of the Meccha program does not say.');
      return workSections(known.settings || []).map(({ title, rows }) =>
        section(title, rows.map((one) => row({
          id: one.name,
          label: LABELS[one.name] || one.label,
          detail: about(one),
          control: one.options.length ? control(one) : h('button.btn', { type: 'button', onclick: () => open(one) }, sentence(one.value) || 'Open'),
        }))));
    } });
    /** What another command settles has a form in this window. */
    function open(one) {
      const found = one.more[0] && formOf(one.more[0].line);
      if (found && found.form === 'screen') runAction('settings.open', ...found.target.split('#'));
      else if (found && found.form === 'menu') { ctx.close(); runAction(found.target); }
    }
    const speed = (body) => {
      const now = place({ ctx, load: () => runLine('/swarm'), draw: (res) => words(res) });
      const result = h('div', { role: 'status' });
      const button = h('button.btn.sm', { type: 'button', onclick: async () => {
        button.disabled = true;
        button.textContent = 'Measuring';
        const res = await runLine('/swarm bench');
        button.disabled = false;
        button.textContent = 'Measure';
        if (!ctx.alive()) return;
        clear(result).append(res.ok ? words(res) || '' : trouble(res, 'The speed could not be measured.'));
        now.read();
      } }, 'Measure');
      body.append(now, h('p.set-text', 'Measuring sends your model server several short questions at the same time. It uses tokens, and can take a few minutes.'), h('div.fold-act', button, result));
      now.read();
    };
    ctx.on('workspace', () => { clear(list); list.read(); });
    list.read();
    return [
      h('p.set-lead', 'How Meccha goes about its work. New chats begin with this, and open ones take it up with your next message.'),
      said,
      list,
      section('Speed', fold({ id: 'speed', title: 'What your model server can carry', detail: 'How many helpers work side by side now, and how fast.', load: speed })),
    ];
  },
};
