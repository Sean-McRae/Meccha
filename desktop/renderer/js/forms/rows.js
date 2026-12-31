// The rows of facts.js on the page, in the conversation and in the forms.
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { confirmDialog } from '../ui/dialog.js';
import { shortTime } from '../chat-list.js';
import { markdownView } from '../chat/markdown.js';
import { actionsOf, factLists, isFinal, typedOf } from './facts.js';
import { runQuietly } from './run.js';

const when = (at) => {
  if (!at) return '';
  const t = /^\d+$/.test(at) ? +at * (at.length < 12 ? 1000 : 1) : Date.parse(at);
  return Number.isFinite(t) ? shortTime(t) : at;
};
const count = (add, del) => (add || del ? h('span.act-counts.tnum', { 'aria-label': `${add} added, ${del} removed` }, add ? h('span.add', `+${add}`) : null, del ? h('span.del', `−${del}`) : null) : null);

/** The buttons of a row or of the whole: two in sight, the rest behind them. */
function buttons(actions, press, name) {
  const most = actions.length > 3 ? 2 : 3;
  const more = actions.slice(most);
  const other = more.length
    ? h('button.icon-btn.sm', { type: 'button', 'aria-label': `More for ${name}`, 'aria-haspopup': 'menu', 'aria-expanded': 'false', onclick: () => showMenu(other, more.map((a) => ({ label: a.label, run: () => press(a, other) })), { align: 'end' }) }, icon('ellipsis', 14))
    : null;
  return [...actions.slice(0, most).map((a) => h('button.btn.sm', { type: 'button', 'aria-label': `${a.label}: ${name}`, onclick: (ev) => press(a, ev.currentTarget) }, a.label)), other];
}

/** A button that becomes a field: what is typed ends its line. */
function typedButton({ label, line }, press, name) {
  const open = h('button.btn.sm', { type: 'button', 'aria-label': `${label}: ${name}`, onclick: () => {
    const field = h('input.field', { type: 'text', dir: 'auto', autocomplete: 'off', 'aria-label': `${label}: ${name}` });
    const send = h('button.btn.sm', { type: 'submit' }, 'Send');
    const form = h('form.entry-type', { onsubmit: async (ev) => {
      ev.preventDefault();
      const words = field.value.replace(/\s+/g, ' ').trim();
      const res = words && (await press({ label, line: line + words }, send));
      if (!res || !res.ok || !form.isConnected) return;
      form.replaceWith(open);
      open.focus();
    } }, field, send);
    form.addEventListener('keydown', (ev) => {
      if (ev.key !== 'Escape') return;
      ev.preventDefault();
      ev.stopPropagation();
      form.replaceWith(open);
      open.focus();
    });
    open.replaceWith(form);
    field.focus();
  } }, label);
  return open;
}

/**
 * factsView([data…], { after }) → a node. A button runs its line and says at
 * its row what came of it; after(result, action) may read everything again.
 */
export function factsView(list, { after = () => {}, run = runQuietly, whole: withWhole = true } = {}) {
  const el = h('div.entries');
  const presser = (name, note, page) => async (action, button) => {
    if (button.getAttribute('aria-expanded') === 'true') {
      page.replaceChildren(); // what it showed is put away again
      return void button.setAttribute('aria-expanded', 'false');
    }
    if (button.getAttribute('aria-busy') === 'true') return;
    if (isFinal(action.line) && !(await confirmDialog({ title: `${action.label}: ${name}?`, body: 'This cannot be undone.', confirm: action.label, danger: true }))) return;
    button.setAttribute('aria-busy', 'true');
    note.className = 'entry-note';
    note.textContent = 'One moment';
    const res = await run(action.line, { action });
    button.removeAttribute('aria-busy');
    // More than a line is something to read: it opens under the row.
    if (res.ok && page && /\n\s*\S/.test(res.markdown)) {
      const view = markdownView();
      view.update(res.markdown, false);
      // A thread that is opened can be answered where it stands.
      const about = res.data && res.data.find((d) => actionsOf(d).length || typedOf(d));
      page.replaceChildren(view.el, ...(about ? [factsView([{ actions: about.actions, reply: about.reply }], { after, run })] : []));
      note.textContent = '';
      if (button.isConnected) button.setAttribute('aria-expanded', 'true');
      return res;
    }
    const said = res.markdown.replace(/^[#>*\s-]+/, '').split('\n')[0].replace(/[*`\\]/g, '');
    note.classList.toggle('bad', !res.ok);
    note.textContent = said || (res.ok ? 'Done' : 'This did not work.');
    after(res, action);
    return res;
  };
  for (const data of list) {
    const whole = withWhole ? actionsOf(data) : [];
    const type = withWhole ? typedOf(data) : null;
    const lists = factLists(data);
    for (const { key, heading, rows } of lists) {
      el.append(
        h(
          'section.entry-list',
          heading && (lists.length > 1 || key === 'proof') ? h('h3', heading) : null,
          h(
            'ul',
            rows.map((row) => {
              const note = h('p.entry-note', { role: 'status' });
              const page = h('div.entry-page');
              const press = presser(row.title, note, page);
              const own = row.actions.length || row.type ? h('div.entry-do', buttons(row.actions, press, row.title), row.type ? typedButton(row.type, press, row.title) : null) : null;
              const small = row.actions.length === 1 && !row.type; // stands at the end of its row
              return h(
                'li.entry',
                h('div.entry-words', h('div.entry-name', h(row.code ? 'code.selectable' : 'span.selectable', { dir: 'auto' }, row.title), row.current ? h('span.badge', 'In use') : null), row.detail ? h('p.entry-more.selectable', { dir: 'auto' }, row.detail) : null, note),
                h('div.entry-side', count(row.add, row.del), row.state ? h('span', { class: row.state === 'Failed' ? 'bad' : row.state === 'Waiting for you' ? 'warn' : '' }, row.state) : null, when(row.at) ? h('span.tnum', when(row.at)) : null, small ? own : null),
                small ? null : own,
                page
              );
            })
          )
        )
      );
    }
    if (whole.length || type) {
      const note = h('p.entry-note', { role: 'status' });
      const press = presser(String(data.goal || data.title || 'this'), note);
      el.append(h('div.entry-whole', buttons(whole, press, 'this'), type ? typedButton(type, press, 'this') : null, note));
    }
  }
  return el;
}
