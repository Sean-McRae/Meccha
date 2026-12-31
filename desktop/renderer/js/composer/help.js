// /help: every command and skill of the session, to find and to take.
import { action, runAction } from '../actions.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { state, currentChat } from '../state.js';
import { loadCommands } from './commands.js';
import { findCommands } from './lines.js';

const byName = (c, words) => (words.length ? (c.name.toLowerCase().startsWith(words[0]) ? 2 : c.name.toLowerCase().includes(words[0]) ? 1 : 0) : 0);

/** installHelp(take): take(text) puts it in the message box. */
export function installHelp(take) {
  async function show() {
    if (document.querySelector('dialog.help')) return;
    let list = [];
    let failed = '';
    const search = h('input.field', { type: 'search', placeholder: 'Find a command', 'aria-label': 'Find a command', autocomplete: 'off', spellcheck: 'false', autofocus: true });
    const rows = h('div.help-rows', { role: 'status' }, h('p.help-none', 'Reading the commands'));
    const choose = (command) => {
      dialog.closeWith();
      take(`/${command.name} `);
    };
    const row = (command) =>
      h('button.help-row', { type: 'button', onclick: () => choose(command) }, h('span.help-name', `/${command.name}`, command.takes ? h('span.help-args', ` ${command.takes}`) : null), h('span.help-what', command.what, command.example ? h('span.help-example', `Example: ${command.example}`) : null));
    const draw = () => {
      const words = search.value.trim().toLowerCase().replace(/^\//, '').split(/\s+/).filter(Boolean);
      const found = findCommands(list, '')
        .map((r) => r.command)
        .filter((c) => words.every((w) => `${c.name} ${c.aliases.join(' ')} ${c.what} ${c.group}`.toLowerCase().includes(w)))
        // One whose name it is comes before one that only speaks of it.
        .sort((a, b) => byName(b, words) - byName(a, words));
      const groups = [...new Set(found.map((c) => c.group))];
      rows.removeAttribute('role');
      rows.replaceChildren(
        ...(groups.length
          ? groups.map((name) => h('section', h('h3', name), found.filter((c) => c.group === name).map(row)))
          : [h('p.help-none', { role: 'status' }, failed || (list.length ? `No command matches “${search.value.trim()}”.` : 'This session lists no commands.'))])
      );
    };
    search.addEventListener('input', draw);
    search.addEventListener('keydown', (ev) => {
      const first = rows.querySelector('.help-row');
      if (!first || ev.isComposing) return;
      if (ev.key === 'Enter' && search.value.trim()) first.click();
      else if (ev.key === 'ArrowDown') first.focus();
      else return;
      ev.preventDefault();
    });
    rows.addEventListener('keydown', (ev) => {
      const all = [...rows.querySelectorAll('.help-row')];
      const to = { ArrowDown: 1, ArrowUp: -1 }[ev.key];
      if (!to) return;
      ev.preventDefault();
      const next = all.indexOf(document.activeElement) + to;
      if (next < 0) search.focus();
      else if (all[next]) all[next].focus();
    });
    const dialog = openDialog({
      title: 'What you can ask for',
      className: 'help',
      body: h(
        'div.help-body',
        h('p.help-lead', 'Write what you want in your own words. These commands are a shorter way to some things; ', h('b', '!'), ' in front runs a line in the shell, ', h('b', '#'), ' keeps a lesson.'),
        h('div.search-box', icon('search', 14), search),
        rows
      ),
      actions: [{ label: 'Keyboard shortcuts', run: () => { setTimeout(() => runAction('shortcuts.show')); } }, { label: 'Close' }],
    });
    const res = await loadCommands((currentChat() || {}).workspace || state.activeWorkspace);
    list = res.list || [];
    if (!res.ok) failed = 'The commands could not be read.';
    if (dialog.isConnected) draw();
  }
  action({ id: 'help.show', title: 'What you can ask for', group: 'View', icon: 'circle-help', run: show });
}
