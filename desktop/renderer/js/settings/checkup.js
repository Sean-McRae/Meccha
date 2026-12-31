import { state } from '../state.js';
import { runAction } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { section, waiting, errorText, notice, details } from './kit.js';
import { factRow, factList } from './facts.js';
import { explainFailure } from '../chat/failures.js';

const many = (count, one, more = `${one}s`) => `${count} ${count === 1 ? one : more}`;
const page = (label, id, setting) => ({ label, run: () => runAction('settings.open', id, setting) });

/** The findings of `meccha doctor`, as rows: what is wrong first. */
export function checkRows(d) {
  const rows = [];
  const put = (ok, name, detail, action, more) => rows.push({ ok, name, detail, actions: action ? [action] : [], more });
  const toModel = page('Open Model', 'model');
  if (d.server.ok) put(true, 'The model server answers', [d.server.address, d.server.models ? many(d.server.models, 'model') : ''].filter(Boolean).join(' · '));
  else {
    const why = explainFailure(d.server.error || '');
    put(false, 'The model server does not answer', why.detail || d.server.address, toModel, d.server.error);
  }
  if (!d.model.name || d.model.name === 'default') put(false, 'No model is chosen', 'Choose one of those the server has.', toModel);
  else if (!d.server.ok) put(null, 'The model was not checked', d.model.name);
  else put(d.model.listed, d.model.listed ? 'The model is there' : 'The server does not list this model', d.model.name, d.model.listed ? null : toModel);
  if (d.chat.ok !== null && d.chat.ok !== undefined) put(d.chat.ok, d.chat.ok ? 'The model replies' : 'The model does not reply', d.chat.reply, d.chat.ok ? null : toModel);
  if (d.tools.ok !== null && d.tools.ok !== undefined) put(d.tools.ok, d.tools.ok ? 'The model can use tools' : 'The model does not use tools', d.tools.ok ? '' : 'It can talk, but not read files or run commands. Choose another model for work in a folder.', d.tools.ok ? null : toModel);
  const broken = d.connectors.servers.filter((s) => s.error);
  if (broken.length) for (const s of broken) put(false, `${s.name} does not work`, 'A connector that Meccha could not start.', page('Open Connectors', 'capabilities', 'connectors'), s.error);
  else if (d.connectors.count) put(true, 'Connectors work', many(d.connectors.count, 'connector'));
  for (const warning of d.warnings) {
    const folder = /restricted folder/i.test(warning);
    put(false, folder ? 'This folder’s own settings are off' : 'Something to look at', folder ? 'It brings settings of its own. They count only once you trust the folder.' : warning, folder ? page('Open Security', 'security', 'trust') : null);
  }
  put(true, 'What is in place here', [many(d.counts.skills, 'skill'), many(d.counts.helpers, 'helper'), many(d.counts.instructions, 'file') + ' with instructions'].join(' · '));
  return rows.sort((a, b) => (a.ok === false ? 0 : 1) - (b.ok === false ? 0 : 1));
}

export default {
  id: 'checkup',
  title: 'Check-up',
  icon: 'activity',
  entries: [
    { id: 'check', label: 'Check that everything works', words: 'doctor health problem diagnose test' },
    { id: 'full', label: 'Try the model too', words: 'doctor full reply tools' },
  ],
  build(ctx) {
    const result = h('div', { role: 'status', dataset: { setting: 'check' } });
    const again = h('button.btn', { type: 'button', onclick: () => check(false) }, 'Check again');
    const full = h('button.btn', { type: 'button', onclick: () => check(true) }, 'Try the model');
    let round = 0;
    async function check(whole) {
      const mine = (round += 1);
      again.disabled = full.disabled = true;
      clear(result).append(waiting(whole ? 'Asking the model for a reply and a tool call' : 'Checking the server, the model and the connectors'));
      let res;
      try {
        res = await window.meccha.checkUp({ cwd: state.activeWorkspace, full: whole });
      } catch (err) {
        res = { ok: false, error: errorText(err) };
      }
      if (mine !== round || !ctx.alive()) return;
      again.disabled = full.disabled = false;
      clear(result);
      if (!res.ok) {
        result.append(notice('danger', 'circle-alert', [h('strong', 'The check did not work.'), res.error ? h('p.selectable', res.error) : null]));
        return;
      }
      const rows = checkRows(res);
      const wrong = rows.filter((r) => r.ok === false).length;
      result.append(
        h('div.state-line.check-sum', { class: wrong ? 'bad' : 'ok' }, icon(wrong ? 'circle-alert' : 'circle-check', 18), h('div.grow', h('strong', wrong ? `${many(wrong, 'thing')} to look at` : 'Everything works.'), whole || wrong ? null : h('p', 'The model itself was not asked anything.'))),
        factList(rows.map((r) => {
          const el = factRow({ ...r, mark: r.ok === false ? 'circle-x' : r.ok ? 'circle-check' : 'circle-dashed', tone: r.ok === false ? 'bad' : r.ok ? 'ok' : '' });
          if (r.more) el.querySelector('.known-words').append(details(r.more));
          return el;
        }))
      );
      ctx.ready();
    }
    ctx.on('workspace', () => check(false));
    check(false);
    return [
      h('p.set-lead', 'Looks at everything Meccha needs in this folder, and says what is wrong and where to put it right.'),
      result,
      h('div.known-buttons', again),
      section('The model', h('div.set-row', { dataset: { setting: 'full' } }, h('div.set-words', h('div.set-label', 'Try the model too'), h('div.set-detail', 'Sends it a short message and asks it to use a tool. This uses a few tokens.')), full)),
    ];
  },
};
