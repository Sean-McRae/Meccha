// Plugins and the markets they come from: what is here, what there is, and a
// yes before anything new comes in. The program does the work and says what
// it did.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { confirmDialog } from '../ui/dialog.js';
import { section, waiting } from './kit.js';
import { runLine, facts, chatsAnew, sessionAnew, stopLine } from './session.js';
import { factRow, factList, fold, place, trouble, words, nothing } from './facts.js';

/** One word on a command line: a name, an address or a folder. */
export const oneWord = (text) => {
  const word = String(text).trim();
  return /\s/.test(word) ? `"${word.replace(/"/g, '')}"` : word;
};

export function pluginParts(ctx) {
  const said = h('div', { role: 'status' });
  const found = h('div');

  /** Something that changes what is installed: one at a time, with a way to stop it. */
  let busy = false;
  async function change(line, doing, done) {
    if (busy) return null;
    busy = true;
    const stop = h('button.btn.sm', { type: 'button', onclick: () => stopLine() }, 'Stop');
    clear(said).append(h('div.state-line', waiting(doing), h('span.grow'), stop));
    const res = await runLine(line);
    busy = false;
    if (!ctx.alive()) return res;
    clear(said);
    if (!res.ok) said.append(trouble(res, 'That did not work.'));
    else {
      if (done) toast(done, { tone: 'ok' });
      said.append(words(res) || '');
      // What a plugin brings is read when a session begins.
      await chatsAnew();
      sessionAnew();
    }
    installed.read();
    return res;
  }

  const nameOf = (plugin) => plugin.name.split('@')[0];
  async function install(plugin) {
    const from = plugin.name.split('@')[1];
    const yes = await confirmDialog({
      title: `Install ${nameOf(plugin)}?`,
      body: [
        h('p.selectable', plugin.about || plugin.name),
        h('p', from ? `It is fetched from the market “${from}” and kept on this computer. ` : 'It is fetched and kept on this computer. ', 'A plugin is somebody else’s work: it gives Meccha skills, and may start programs. If it does, you see which ones and are asked again.'),
      ],
      confirm: 'Install',
    });
    if (yes) await change(`/plugins add ${oneWord(plugin.name)}`, `Fetching ${nameOf(plugin)}`, `${nameOf(plugin)} is installed`);
  }
  async function remove(plugin) {
    const yes = await confirmDialog({ title: `Remove ${plugin.name}?`, body: 'Its files are deleted from this computer, and its skills, tools and commands are gone from every folder. You can install it again.', confirm: 'Remove', danger: true });
    if (yes) await change(`/plugins remove ${oneWord(plugin.name)}`, `Removing ${plugin.name}`, `${plugin.name} is removed`);
  }

  const DO = {
    on: (p) => ({ label: 'Switch on', run: () => change(`/plugins on ${oneWord(p.name)}`, `Switching ${p.name} on`) }),
    off: (p) => ({ label: 'Switch off', run: () => change(`/plugins off ${oneWord(p.name)}`, `Switching ${p.name} off`) }),
    update: (p) => ({ label: 'Update', icon: 'refresh-cw', run: () => change(`/plugins update ${oneWord(p.name)}`, `Looking for a newer ${p.name}`) }),
    remove: (p) => ({ label: 'Remove', icon: 'trash-2', danger: true, run: () => remove(p) }),
    add: (p) => ({ label: 'Install', run: () => install(p) }),
  };
  const actionsOf = (plugin) => (plugin.actions || []).map((a) => (/^\/plugins (\w+) /.exec(a.line) || [])[1]).filter((verb) => DO[verb]).map((verb) => DO[verb](plugin));
  const pluginRow = (plugin) => factRow({ name: plugin.name, detail: plugin.about, state: plugin.fact, actions: actionsOf(plugin) });

  const installed = place({ ctx, label: 'Reading the plugins', load: () => runLine('/plugins'), title: 'The plugins could not be read.', draw: (res) => {
    const known = facts(res, 'plugins');
    const list = (known && known.plugins) || [];
    if (!list.length) return nothing('No plugins yet', 'Say above what you need, and choose from what is found.', 'puzzle');
    return [factList(list.map(pluginRow)), h('div.known-buttons', h('button.btn.sm', { type: 'button', onclick: () => change('/plugins update', 'Looking for newer versions') }, 'Update all'))];
  } });

  const search = h('input.field', { type: 'search', spellcheck: 'false', placeholder: 'What do you need? Or a repository: owner/name', 'aria-label': 'Find a plugin' });
  const seek = h('button.btn', { type: 'button', onclick: () => look() }, 'Find');
  search.addEventListener('keydown', (ev) => ev.key === 'Enter' && look());
  async function look() {
    const query = search.value.trim();
    // An address or a repository is no search: it names what is wanted.
    if (/^(https?:\/\/\S+|git@\S+|[\w.-]+\/[\w.-]+)$/.test(query)) return install({ name: query, about: query });
    seek.disabled = true;
    clear(found).append(waiting('Looking'));
    const res = await runLine(`/plugins search ${query}`.trim());
    seek.disabled = false;
    if (!ctx.alive()) return undefined;
    const known = facts(res, 'plugins');
    clear(found);
    if (!res.ok) return found.append(trouble(res, 'The search did not work.', look));
    if (!known) return found.append(words(res) || nothing('Nothing was found', '', 'search'));
    return found.append(section(known.title, factList(known.plugins.map(pluginRow))));
  }

  const markets = (body) => {
    const field = h('input.field', { type: 'text', spellcheck: 'false', placeholder: 'owner/name or an address', 'aria-label': 'A market to add' });
    const add = async () => {
      const at = field.value.trim();
      if (!at) return field.focus();
      const yes = await confirmDialog({ title: 'Add this market?', body: [h('p.selectable', at), 'Its list of plugins is fetched, and searches look in it too. Nothing is installed.'], confirm: 'Add market' });
      if (!yes) return undefined;
      field.value = '';
      await change(`/plugins market add ${oneWord(at)}`, 'Fetching the list', 'The market is added');
      return list.read();
    };
    field.addEventListener('keydown', (ev) => ev.key === 'Enter' && add());
    const list = place({ ctx, label: 'Reading the markets', load: () => runLine('/plugins market'), title: 'The markets could not be read.', draw: (res) => {
      const known = facts(res, 'plugins');
      if (!known) return words(res);
      return [factList(known.plugins.map((m) => factRow({ name: m.name, detail: m.about, state: m.fact, actions: [{ label: 'Remove', run: async () => {
        const yes = await confirmDialog({ title: `Remove the market ${m.name}?`, body: 'Searches no longer look in it. Plugins you installed from it stay.', confirm: 'Remove market', danger: true });
        if (!yes) return;
        await change(`/plugins market remove ${oneWord(m.name)}`, 'Removing the market', `${m.name} is removed`);
        list.read();
      } }] }))),
      h('div.known-buttons', h('button.btn.sm', { type: 'button', onclick: async () => { await change('/plugins market refresh', 'Fetching the lists'); list.read(); } }, 'Fetch the lists again'))];
    } });
    body.append(list, h('div.with-act', field, h('button.btn', { type: 'button', onclick: add }, 'Add')));
    list.read();
  };

  return {
    read: () => installed.read(),
    nodes: [
      h('div.with-act', h('div.search-box', icon('search', 14), search), seek),
      said,
      found,
      section('Installed', installed),
      section('Where they come from', fold({ id: 'markets', title: 'Markets', detail: 'Lists of plugins that a search looks in.', load: markets })),
    ],
  };
}

const EVENTS = {
  SessionStart: 'When a chat begins',
  SessionEnd: 'When a chat ends',
  UserPromptSubmit: 'When you send a message',
  PreToolUse: 'Before a tool is used',
  PostToolUse: 'After a tool was used',
  PostToolUseFailure: 'After a tool failed',
  Notification: 'When Meccha tells you something',
  Stop: 'When a reply is finished',
  SubagentStart: 'When a helper begins',
  SubagentStop: 'When a helper is finished',
  PreCompact: 'Before the chat is shortened',
};

/** The person's own commands, by the moment they run at: [{ when, commands: [{ command, only }] }]. */
export function hookRows(hooks) {
  return Object.entries(hooks || {}).map(([event, matchers]) => ({
    when: EVENTS[event] || event,
    commands: (Array.isArray(matchers) ? matchers : []).flatMap((m) => (m.hooks || []).map((one) => ({ command: one.command || one.url || one.prompt || one.type || '', only: m.matcher && m.matcher !== '*' ? m.matcher : '' }))),
  })).filter((row) => row.commands.length);
}

export function hookParts(ctx) {
  const list = place({ ctx, label: 'Reading the hooks', load: () => runLine('/hooks'), title: 'The hooks could not be read.', draw: (res) => {
    const known = facts(res, 'hooks');
    const rows = known ? hookRows(known.hooks) : [];
    if (!rows.length) return nothing('No commands of yours', 'They stand under “hooks” in .meccha/settings.json: in this folder, or in your own Meccha folder for all of them.', 'webhook');
    return rows.map(({ when, commands }) => section(when, factList(commands.map(({ command, only }) => {
      const el = factRow({ name: command, detail: only ? `Only for ${only}` : '' });
      el.classList.add('code');
      return el;
    }))));
  } });
  return { read: () => list.read(), nodes: [list] };
}
