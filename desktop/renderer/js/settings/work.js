import { h, clear } from '../ui/dom.js';
import { runAction } from '../actions.js';
import { formOf } from '../command-forms.js';
import { section, row } from './kit.js';
import { runLine, facts } from './session.js';
import { place, trouble, words, fold } from './facts.js';
import { configSections, configPlace, configControl, sentence } from './config.js';

// These have a page of their own here, or belong to a terminal.
const ELSEWHERE = new Set(['provider', 'model', 'reasoning', 'permissions', 'trust-and-secrets', 'theme', 'motion', 'screen-reader', 'voice', 'window-title', 'memory', 'sandbox']);
const SECTIONS = { Input: 'Writing', Notices: 'Notices of the background service' };
const FROM = { 'this folder': 'Set by this folder.', 'this session': 'Set for now only.' };


/** The settings of the program that this page shows, by section. */
export const workSections = (settings) =>
  configSections(settings, (one) => ELSEWHERE.has(one.name) || one.section === 'Computer').map(({ name, rows }) => ({ title: SECTIONS[name] || name, rows }));

export default {
  id: 'work',
  title: 'Way of working',
  icon: 'sliders-horizontal',
  entries: [
    { id: 'look-first', label: 'Look first', words: 'web examples research before' },
    { id: 'camera', label: 'Camera', words: 'webcam see me watch look privacy pictures' },
    { id: 'second-opinion', label: 'Second opinion', words: 'review check verify' },
    { id: 'agents-at-once', label: 'Helpers at once', words: 'parallel swarm agents how many' },
    { id: 'questions', label: 'Questions of a mission', words: 'wait deadline answer' },
    { id: 'advisers', label: 'Advisers', words: 'mission decide' },
    { id: 'prompt-polish', label: 'Prompt polish', words: 'clearer rewrite improve' },
    { id: 'keep-what-worked', label: 'Keep what worked', words: 'memory methods steps' },
    { id: 'remember-by-itself', label: 'Remember by itself', words: 'memory keep what i said' },
    { id: 'merge-what-is-twice', label: 'Merge what is twice', words: 'memory duplicates double tidy' },
    { id: 'recheck-notes', label: 'Recheck notes', words: 'memory verify idle' },
  ],
  build(ctx) {
    const LABELS = { 'agents-at-once': 'Helpers at once' };
    const about = (one) => [sentence(one.about || '').replace(/([^.!?])$/, '$1.').replace(/\bagents?\b/g, (w) => (w === 'agent' ? 'helper' : 'helpers')).replace(/through this terminal/, 'through your system'), FROM[one.from] ? ` ${FROM[one.from]}` : ''].join('');
    const list = configPlace(ctx, (settings, put) =>
      workSections(settings).map(({ title, rows }) =>
        section(title, rows.map((one) => row({
          id: one.name,
          label: LABELS[one.name] || one.label,
          detail: about(one),
          control: one.options.length ? configControl(one, put, LABELS[one.name] || one.label) : h('button.btn', { type: 'button', onclick: () => open(one) }, sentence(one.value) || 'Open'),
        })))), (one) => LABELS[one.name] || one.label);
    /** What another command settles has a form in this window. */
    function open(one) {
      const found = one.more[0] && formOf(one.more[0].line);
      if (found && found.form === 'screen') runAction('settings.open', ...found.target.split('#'));
      else if (found && found.form === 'menu') { ctx.close(); runAction(found.target); }
    }
    const speedNow = (res) => {
      const now = facts(res, 'swarm');
      if (!now) return words(res);
      return h('p.set-text', `${now.slots === 1 ? 'One helper works' : `${now.slots} helpers work`} at the same time with ${now.model}${now.fixed ? ', as you set it' : ''}. ${now.in_use ? `Busy now: ${now.in_use}.` : ''}`.trim());
    };
    const speed = (body) => {
      const now = place({ ctx, load: () => runLine('/swarm'), draw: speedNow });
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
    return [
      h('p.set-lead', 'How Meccha goes about its work. New chats begin with this, and open ones take it up with your next message.'),
      list,
      section('Speed', fold({ id: 'speed', title: 'What your model server can carry', detail: 'How many helpers work side by side now, and how fast.', load: speed })),
    ];
  },
};
