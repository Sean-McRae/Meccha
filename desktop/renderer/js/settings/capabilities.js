import { state, shortPath } from '../state.js';
import { emit } from '../bus.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { segmented, notice, waiting, details, errorText } from './kit.js';
import { pluginParts, hookParts } from './plugins.js';

const KINDS = {
  skills: {
    label: 'Skills',
    load: (cwd) => window.meccha.skillsList(cwd),
    lead: 'Ways of working Meccha takes up by itself when a task calls for them. Type / and its name in a message to start one yourself.',
    empty: ['No skills here', 'Ask Meccha to make one. Or add your own: a folder with a SKILL.md file, in .meccha/skills inside this folder.'],
    find: 'Find a skill',
  },
  agents: {
    label: 'Helpers',
    load: (cwd) => window.meccha.agentsList(cwd),
    lead: 'Each helper has a job of its own. Meccha gives them parts of a task and reads what they report.',
    empty: ['No helpers here', 'A helper is a text file in the .meccha/agents folder inside this folder.'],
    find: 'Find a helper',
  },
  connectors: {
    label: 'Connectors',
    load: (cwd) => window.meccha.connectorsList(cwd),
    lead: 'Other programs and services Meccha can use. They connect through a standard called MCP.',
    empty: ['No connectors yet', 'Choose “Edit configuration” and add an MCP server. Its tools then appear here.'],
    find: 'Find a connector',
  },
  plugins: {
    label: 'Plugins',
    parts: pluginParts,
    lead: 'What others made for Meccha: skills, tools for a program, kinds of helpers. Nothing is installed without your yes.',
  },
  hooks: {
    label: 'Hooks',
    parts: hookParts,
    lead: 'Commands of your own that run by themselves at set moments. Those of a folder run only once you trust it.',
  },
};
const STATES = {
  connected: { icon: 'circle-check', tone: 'ok' },
  error: { icon: 'circle-alert', tone: 'bad' },
  off: { icon: 'circle-dashed', tone: '' },
};
const LONG = 8;

let kind = 'skills';

export default {
  id: 'capabilities',
  title: 'Capabilities',
  icon: 'blocks',
  entries: [
    { id: 'skills', label: 'Skills', words: 'playbook command slash' },
    { id: 'agents', label: 'Helpers', words: 'agents subagent' },
    { id: 'connectors', label: 'Connectors', words: 'mcp server tools integration' },
    { id: 'plugins', label: 'Plugins', words: 'install add extension market marketplace update remove find' },
    { id: 'hooks', label: 'Hooks', words: 'own commands events automation run' },
  ],
  build(ctx) {
    if (KINDS[ctx.setting]) kind = ctx.setting;
    let answers = {};
    let parts = {}; // plugins and hooks draw themselves
    let round = 0;
    const lead = h('p.set-lead');
    const list = h('div.cap-list');
    const search = h('input.field', { type: 'search', spellcheck: 'false', oninput: () => drawRows() });
    const searchBox = h('div.search-box', icon('search', 14), search);
    const problem = h('div.form-error', { role: 'alert' });
    const edit = h('button.btn.sm', { type: 'button', onclick: () => openConfig() }, icon('file-pen', 14), 'Edit configuration');
    const again = h('button.icon-btn.sm', { type: 'button', 'data-tip': 'Reload, in the open chats too', 'aria-label': 'Reload', onclick: reload }, icon('refresh-cw', 14));
    const tabs = segmented({ label: 'Kind', value: kind, options: Object.entries(KINDS).map(([value, k]) => ({ value, label: k.label })), onchange: (value) => { kind = value; search.value = ''; show(); } });

    function reload() {
      answers = {};
      parts = {};
      // Each chat reads everything anew with its next message.
      window.meccha.liveRefresh({}).catch(() => {}).then(() => emit('abilities'));
      show();
    }

    async function openConfig() {
      clear(problem);
      let answer;
      try {
        answer = await window.meccha.openConfig({ which: 'mcp' });
      } catch (err) {
        answer = { ok: false, error: errorText(err) };
      }
      if (answer && answer.ok === false) problem.append(icon('circle-alert', 14), h('span', answer.error || 'The file could not be opened.'));
    }

    function drawHead() {
      lead.textContent = KINDS[kind].lead;
      edit.classList.toggle('hidden', kind !== 'connectors');
      search.placeholder = KINDS[kind].find;
      search.setAttribute('aria-label', KINDS[kind].find);
    }

    function drawRows() {
      const answer = answers[kind];
      clear(list);
      const items = (answer && answer.items) || [];
      searchBox.classList.toggle('hidden', items.length <= LONG);
      if (!answer) return;
      if (!answer.ok) {
        list.append(notice('danger', 'circle-alert', [h('strong', `The ${KINDS[kind].label.toLowerCase()} of this folder could not be read.`), answer.error ? details(answer.error) : null], h('button.btn.sm', { type: 'button', onclick: () => again.click() }, 'Try again')));
        return;
      }
      if (!items.length) {
        const [title, text] = KINDS[kind].empty;
        list.append(h('div.cap-empty', icon('blocks', 20), h('strong', title), h('p', text)));
        return;
      }
      const q = search.value.trim().toLowerCase();
      const shown = items.filter((item) => !q || `${item.name} ${item.description || ''} ${item.detail || ''}`.toLowerCase().includes(q));
      if (!shown.length) {
        list.append(h('div.cap-empty', h('strong', `Nothing matches “${search.value.trim()}”`)));
        return;
      }
      if (kind === 'connectors') {
        list.append(h('div.cap-rows', shown.map(connectorRow)));
        return;
      }
      const groups = [['Yours and this folder’s', shown.filter((i) => !i.builtin)], ['Comes with Meccha', shown.filter((i) => i.builtin)]].filter(([, rows]) => rows.length);
      for (const [title, rows] of groups) {
        list.append(h('section.cap-group', groups.length > 1 || !rows[0].builtin ? h('h3', title, h('span.count.tnum', String(rows.length))) : null, h('div.cap-rows', rows.map((item) => h('div.cap-row', h('div.cap-name.selectable', kind === 'skills' && !item.builtin ? `/${item.name}` : item.name), h('div.cap-detail.selectable', item.description || 'No description'))))));
      }
    }

    function connectorRow(item) {
      const look = STATES[item.status] || STATES.off;
      const words = item.status === 'connected' ? `${item.tools || 0} tool${item.tools === 1 ? '' : 's'}` : item.status === 'error' ? 'Not working' : 'Off';
      return h('div.cap-row.connector', { class: look.tone }, icon(look.icon), h('div.cap-name.selectable', item.name), h('span.cap-state.tnum', words), item.detail ? h('div.cap-detail.selectable', item.detail) : null);
    }

    async function show() {
      drawHead();
      const wanted = kind;
      const mine = (round += 1);
      if (KINDS[wanted].parts) {
        searchBox.classList.add('hidden');
        if (!parts[wanted]) {
          parts[wanted] = KINDS[wanted].parts(ctx);
          parts[wanted].read();
        }
        clear(list).append(...parts[wanted].nodes);
        return;
      }
      if (!answers[wanted]) {
        searchBox.classList.add('hidden');
        clear(list).append(waiting(wanted === 'connectors' ? 'Connecting to each of them' : `Reading the ${KINDS[wanted].label.toLowerCase()}`));
        let answer;
        try {
          answer = (await KINDS[wanted].load(state.activeWorkspace)) || { ok: false };
        } catch (err) {
          answer = { ok: false, error: errorText(err) };
        }
        answers[wanted] = answer;
        if (mine !== round || !ctx.alive()) return;
      }
      drawRows();
    }

    const folder = h('span.selectable');
    const drawFolder = () => { folder.textContent = shortPath(state.activeWorkspace); };
    ctx.on('workspace', () => { answers = {}; parts = {}; drawFolder(); show(); });
    drawFolder();
    show();
    return [
      h('div.cap-bar', tabs, h('span.grow'), edit, again),
      problem,
      lead,
      h('div.cap-folder', icon('folder', 14), folder),
      searchBox,
      list,
    ];
  },
};
