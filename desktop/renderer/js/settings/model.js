import { state, setModel } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { createProviderForm, readProvider } from '../provider-form.js';
import { section, row, select, notice, waiting, errorText } from './kit.js';
import { hostOf, shownModel } from './connection.js';

const EFFORTS = [
  { value: null, label: 'Default', detail: 'The model’s own default' },
  { value: 'off', label: 'Off', detail: 'Answers at once, without thinking first' },
  { value: 'low', label: 'Low', detail: 'Quick, for small questions' },
  { value: 'medium', label: 'Medium', detail: 'For everyday work' },
  { value: 'high', label: 'High', detail: 'Slower, for hard problems' },
  { value: 'max', label: 'Max', detail: 'Takes all the time it wants' },
];

// What was typed and not saved yet survives another page and a closed dialog.
let draft = null;

export default {
  id: 'model',
  title: 'Model',
  icon: 'brain',
  entries: [
    { id: 'model-server', label: 'Where the model runs', words: 'ollama lm studio llama.cpp anthropic openai openrouter local provider connection' },
    { id: 'model-address', label: 'Address', words: 'url base server host port endpoint' },
    { id: 'model-protocol', label: 'API style', words: 'protocol api openai anthropic compatible' },
    { id: 'model-key', label: 'Key', words: 'api key token secret environment variable password' },
    { id: 'model-model', label: 'Model', words: 'name choose list' },
    { id: 'model-small', label: 'Small model', words: 'fast summaries' },
    { id: 'effort', label: 'Thinking effort', words: 'reasoning depth slow fast' },
    { id: 'config', label: 'Configuration file', words: 'config.json edit advanced' },
  ],
  build(ctx) {
    const summary = h('p.set-lead');
    const override = h('div.set-override');
    const body = h('div', waiting('Reading the connection'));
    let form = null;

    const drawOverride = () => {
      clear(override);
      if (!state.model) return;
      override.append(notice('', 'info', `New messages use ${state.model}, picked in the message box.`, h('button.btn.sm', { type: 'button', onclick: () => setModel({ model: null }) }, 'Use the model below')));
    };

    const drawSummary = (saved) => {
      const model = shownModel(saved.model);
      summary.textContent = saved.configured
        ? `Meccha thinks with ${model || 'the server’s own choice of model'} at ${hostOf(saved.baseUrl)}.`
        : 'Meccha needs a model to think with. Choose where it runs.';
    };

    const load = async () => {
      const saved = await readProvider();
      if (!ctx.alive()) return;
      if (!saved.ok) {
        clear(body).append(notice('danger', 'circle-alert', [h('strong', 'The connection could not be read.'), h('p.selectable', saved.error)], h('button.btn.sm', { type: 'button', onclick: () => { clear(body).append(waiting('Reading the connection')); load(); } }, 'Try again')));
        return;
      }
      drawSummary(saved);
      const test = h('button.btn', { type: 'button', onclick: () => form.view().phase !== 'working' && form.submit() });
      const stop = h('button.btn.quiet', { type: 'button', onclick: () => { form.stop(); test.focus(); } }, 'Stop');
      const undo = h('button.btn.quiet', { type: 'button', onclick: () => { form.undo(); test.focus(); } }, 'Undo changes');
      const unsaved = h('span.unsaved', 'Not saved yet');
      const onview = (view) => {
        const working = view.phase === 'working';
        test.classList.toggle('hidden', !view.started);
        test.classList.toggle('primary', view.dirty || working || !view.saved.configured);
        test.classList.toggle('busy', working);
        test.setAttribute('aria-disabled', String(working));
        test.replaceChildren(...(working ? [icon('loader-circle')] : []), working ? 'Testing' : view.dirty || !view.saved.configured ? 'Test and save' : 'Test connection');
        stop.classList.toggle('hidden', !working);
        undo.classList.toggle('hidden', working || !view.dirty || !view.saved.configured);
        unsaved.classList.toggle('hidden', working || !view.dirty || !view.saved.configured);
        drawSummary(view.saved);
      };
      form = createProviderForm({ saved, draft, onview, reveal: ctx.setting });
      draft = null;
      onview(form.view());
      clear(body).append(form.el, h('div.form-foot', test, stop, undo, unsaved));
      ctx.ready();
    };
    ctx.leave(() => {
      if (!form) return;
      draft = form.draft();
      form.stop();
    });
    ctx.on('model', () => { drawOverride(); effort.set(state.effort); });
    drawOverride();
    load();

    const effort = select({ label: 'Thinking effort', value: state.effort, options: EFFORTS, onchange: (value) => setModel({ effort: value }), width: 280 });
    const problem = h('div.form-error', { role: 'alert' });
    const edit = h('button.btn', {
      type: 'button',
      onclick: async () => {
        clear(problem);
        let answer;
        try { answer = await window.meccha.openConfig({ which: 'config' }); } catch (err) { answer = { ok: false, error: errorText(err) }; }
        if (answer && answer.ok === false) problem.append(icon('circle-alert', 14), h('span', answer.error || 'The file could not be opened.'));
      },
    }, 'Edit file');
    return [
      summary,
      override,
      section('Connection', body),
      section('',
        row({ id: 'effort', label: 'Thinking effort', detail: 'How long the model considers before it answers, for new messages.', control: effort }),
        row({ id: 'config', label: 'Configuration file', detail: 'Extra headers, prices, limits and everything else about the connection.', control: edit }),
        problem),
    ];
  },
};
