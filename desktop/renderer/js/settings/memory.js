import { state, currentChat, shortPath } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { openDialog, confirmDialog } from '../ui/dialog.js';
import { runAction } from '../actions.js';
import { row, section, uid } from './kit.js';
import { runLine, facts } from './session.js';
import { factRow, factList, fold, nothing, place, trouble, words } from './facts.js';

const MOST = 12; // rows of a section before "Show all"
const short = (text, max = 60) => (text.length > max ? `${text.slice(0, max).trimEnd()}…` : text);

/** The sections in the order the program gives them, with the rows that fit `query`. */
export function memorySections(items, query = '') {
  const wanted = query.toLowerCase().split(/\s+/).filter(Boolean);
  const out = new Map();
  for (const item of items) {
    const all = `${item.section} ${item.text} ${item.about || ''}`.toLowerCase();
    if (!wanted.every((w) => all.includes(w))) continue;
    if (!out.has(item.section)) out.set(item.section, []);
    out.get(item.section).push(item);
  }
  return [...out].map(([title, rows]) => ({ title, rows }));
}

export default {
  id: 'memory',
  title: 'Memory',
  icon: 'notebook-pen',
  entries: [
    { id: 'add', label: 'Remember something', words: 'learn lesson note teach' },
    { id: 'search', label: 'Search what is remembered', words: 'find memory notes' },
    { id: 'proposals', label: 'What helpers proposed', words: 'inbox suggestion skill accept take up' },
    { id: 'rules', label: 'Rules of this chat', words: 'keep to standing instructions strike' },
    { id: 'credit', label: 'Did the lessons help?', words: 'worked checks credit' },
    { id: 'registers', label: 'Questions, dead ends and decisions', words: 'claims open register' },
    { id: 'clear', label: 'Clear memory', words: 'purge delete forget wipe reset erase empty everything long-term short-term' },
    { id: 'loads', label: 'What every chat begins with', words: 'index context loads tidy consolidate merge' },
  ],
  build(ctx) {
    let items = [];
    const all = new Set(); // sections shown whole
    const said = h('div', { role: 'status' });
    const found = h('div');
    const rows = h('div');

    // ── Remember ──
    const lesson = h('input.field', { type: 'text', id: uid('lesson'), placeholder: 'Run the tests before saying that something works', 'aria-label': 'Something to remember' });
    const keep = h('button.btn', { type: 'button', onclick: () => add() }, 'Remember');
    lesson.addEventListener('keydown', (ev) => ev.key === 'Enter' && add());
    async function add() {
      const text = lesson.value.trim();
      if (!text) return lesson.focus();
      keep.disabled = true;
      const res = await runLine(`/learn ${text.replace(/\s+/g, ' ')}`);
      keep.disabled = false;
      if (!ctx.alive()) return undefined;
      clear(said);
      if (!res.ok) return said.append(trouble(res, 'This was not saved.'));
      lesson.value = '';
      toast('Remembered for this folder', { tone: 'ok' });
      return list.read();
    }

    // ── What there is ──
    const search = h('input.field', { type: 'search', spellcheck: 'false', placeholder: 'Search what is remembered', 'aria-label': 'Search what is remembered', oninput: () => { clear(found); draw(); } });
    const everywhere = h('button.btn.sm', { type: 'button', onclick: () => searchAll() }, 'Search inside the notes too');
    const more = h('div.known-more.hidden', everywhere);
    search.addEventListener('keydown', (ev) => ev.key === 'Enter' && search.value.trim() && searchAll());
    async function searchAll() {
      const query = search.value.trim();
      if (!query) return;
      everywhere.disabled = true;
      const res = await runLine(`/memory search ${query}`);
      everywhere.disabled = false;
      if (ctx.alive() && search.value.trim() === query) clear(found).append(res.ok ? section('Found in the notes', words(res)) : trouble(res, 'The search did not work.', searchAll));
    }

    const undo = async () => {
      const res = await runLine('/memory undo');
      toast(res.ok ? 'It is back' : 'This could not be taken back', { tone: res.ok ? 'ok' : 'error' });
      if (ctx.alive()) list.read();
    };
    /** Do what the program offers for a row, and say what became of it. */
    async function act(line, done) {
      const res = await runLine(line);
      if (!ctx.alive()) return;
      clear(said);
      if (!res.ok) said.append(trouble(res, 'That did not work.'));
      else if (done) toast(done, { tone: 'ok', action: { label: 'Undo', run: undo } });
      else said.append(words(res));
      list.read();
    }
    async function read(item) {
      const res = await runLine(`/memory read ${item.id}`);
      if (!ctx.alive()) return;
      openDialog({ label: item.text, className: 'reading', body: res.ok ? words(res) : trouble(res, 'This could not be read.'), actions: [{ label: 'Close', autofocus: true }] });
    }
    function change(item) {
      const field = h('textarea.field', { rows: 4, 'aria-label': 'What to remember', dir: 'auto' });
      field.value = item.text;
      openDialog({
        title: 'Change what is remembered',
        body: field,
        actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: () => {
          const text = field.value.trim().replace(/\s+/g, ' ');
          if (!text) return false;
          if (text !== item.text) act(`${item.change.trim()} ${text}`, 'Changed');
          return true;
        } }],
      });
      field.select();
    }
    async function takeUp(item, line) {
      const yes = await confirmDialog({ title: 'Take up this skill?', body: [h('p.selectable', item.text), 'From the next chat on, Meccha works by it whenever a task calls for it. “Read” shows the whole of it.'], confirm: 'Take it up' });
      if (yes) await act(line);
    }
    const ICONS = { Read: 'book-open', Forget: 'trash-2', move: 'folder', Everywhere: 'globe' };
    function actionsOf(item) {
      const offered = item.actions || [];
      const list = offered.map((a) => {
        if (a.label === 'Read') return { label: 'Read', icon: ICONS.Read, run: () => read(item) };
        if (/^\/memory adopt /.test(a.line)) return { label: 'Take it up', icon: 'check', run: () => takeUp(item, a.line) };
        const done = a.label === 'Forget' ? `Forgot “${short(item.text)}”` : /\/memory (move|reach) /.test(a.line) ? (a.label === 'Everywhere' ? 'Now it holds in every folder' : 'Now it holds in this folder only') : '';
        const move = /\/memory (move|reach) /.test(a.line);
        return { label: move ? (a.label === 'Everywhere' ? 'Use in every folder' : 'Use in this folder only') : a.label, icon: ICONS[a.label] || (move ? ICONS.move : undefined), danger: a.label === 'Forget', run: () => act(a.line, done) };
      });
      if (item.change) list.splice(1, 0, { label: 'Change', icon: 'pencil', run: () => change(item) });
      // A proposal waits for a yes: that stands in front.
      const take = offered.findIndex((a) => /\/memory adopt /.test(a.line));
      if (take > 0) list.unshift(...list.splice(list.findIndex((a) => a.label === 'Take it up'), 1));
      return list;
    }

    function draw() {
      const query = search.value.trim();
      more.classList.toggle('hidden', !query);
      const sections = memorySections(items, query);
      clear(rows);
      if (!sections.length) {
        rows.append(query
          ? nothing(`Nothing in this list has “${query}”`, 'The notes themselves may.', 'search')
          : nothing('Nothing is remembered here yet', 'Write what Meccha should keep to above, or let it learn: what you correct is remembered.', 'brain'));
        return;
      }
      for (const { title, rows: of } of sections) {
        const whole = all.has(title) || !!query || of.length <= MOST + 2;
        rows.append(section(title,
          factList((whole ? of : of.slice(0, MOST)).map((item) => factRow({ id: item.id, name: item.text, detail: item.about, tone: item.look ? 'warn' : '', mark: item.look ? 'triangle-alert' : null, actions: actionsOf(item) }))),
          whole ? null : h('button.btn.sm.quiet', { type: 'button', onclick: () => { all.add(title); draw(); } }, `Show all ${of.length}`)));
      }
    }
    const list = place({ ctx, label: 'Reading what is remembered', title: 'What is remembered could not be read.', load: () => runLine('/memory'), draw: (res) => {
      const known = facts(res, 'memory');
      items = known ? known.items || [] : [];
      if (!known && res.markdown && !/nothing|no memory/i.test(res.markdown)) return words(res);
      draw();
      return rows;
    } });

    // ── Read only when it is opened ──
    const answer = (line, options, extra) => (body) => {
      const spot = place({ ctx, load: () => runLine(line, options), draw: (res) => [words(res) || h('p.set-text', 'Nothing yet.'), extra ? extra(spot) : null] });
      body.append(spot);
      spot.read();
    };
    const go = (label, doing, line, after) => {
      const result = h('div', { role: 'status' });
      const button = h('button.btn.sm', { type: 'button', onclick: async () => {
        button.disabled = true;
        button.textContent = doing;
        const res = await runLine(line);
        button.disabled = false;
        button.textContent = label;
        if (!ctx.alive()) return;
        clear(result).append(res.ok ? words(res) || '' : trouble(res, 'That did not work.'));
        if (after) after();
      } }, label);
      return h('div.fold-act', button, result);
    };
    const rules = (body) => {
      if (!currentChat()) {
        body.append(h('p.set-text', 'Open a chat first: these rules belong to one.'));
        return;
      }
      const spot = place({ ctx, label: 'Reading the rules of this chat', load: () => runLine('/rules', { inChat: true }), draw: (res) => {
        const known = facts(res, 'rules');
        if (!known || !(known.rules || []).length) return h('p.set-text', 'Nothing you wrote in this chat goes on holding for later work.');
        return factList(known.rules.map((rule) => factRow({ id: `rule-${rule.number}`, name: rule.text, actions: (rule.actions || []).map((a) => ({ label: a.label, run: async () => {
          const gone = await runLine(a.line, { inChat: true });
          if (gone.ok) toast(`No longer held to: ${short(rule.text)}`, { tone: 'ok' });
          if (ctx.alive()) spot.read();
        } })) })));
      } });
      body.append(spot);
      spot.read();
    };

    ctx.on('memory-cleared', () => { items = []; clear(found); clear(said); list.read(); });
    ctx.on('workspace', () => { items = []; clear(list); folder.textContent = shortPath(state.activeWorkspace); list.read(); });
    const folder = h('span.selectable', shortPath(state.activeWorkspace));
    list.read();
    return [
      h('p.set-lead', 'What Meccha keeps from one chat to the next: what you asked it to remember, and what it learned while working. It stays on this computer.'),
      h('div.cap-folder', icon('folder', 14), folder, h('button.btn.sm', { type: 'button', onclick: () => { ctx.close(); runAction('memory.open', {}); } }, icon('brain', 14), 'See it as a picture')),
      h('div.with-act', { dataset: { setting: 'add' } }, lesson, keep),
      h('div.search-box.known-search', { dataset: { setting: 'search' } }, icon('search', 14), search),
      more,
      said,
      found,
      list,
      section('More about it',
        fold({ id: 'rules', title: 'Rules of this chat', detail: 'What you want kept to, in your words. Strike what no longer holds.', load: rules }),
        fold({ id: 'proposals', title: 'What helpers proposed', detail: 'Notes that helpers want kept. They count once you take them in.', load: (body) => body.append(
          h('p.set-text', 'Taking them in adds the notes that agree with what is known, and says which contradict each other. Proposed skills stand in the list above and wait for you there.'),
          go('Take them in', 'Taking them in', '/memory inbox', () => list.read())) }),
        fold({ id: 'credit', title: 'Did the lessons help?', detail: 'How checks went when a lesson, a skill or a note was in use.', load: answer('/memory credit') }),
        fold({ id: 'registers', title: 'Questions, dead ends and decisions', detail: 'What is still open, what did not work, and what was settled.', load: answer('/memory open') }),
        fold({ id: 'loads', title: 'What every chat begins with', detail: 'The part of the memory that is read into each new chat.', load: answer('/memory index', {}, (spot) => go('Tidy up now', 'Tidying up', '/memory consolidate', () => { list.read(); spot.read(); })) })),
      section('Begin afresh', row({ id: 'clear', label: 'Clear memory', detail: 'All of it, or only what you tick: entries, notes, brains, skills, what chats keep for themselves. You see how much there is before anything goes.', control: h('button.btn', { type: 'button', 'aria-haspopup': 'dialog', onclick: () => runAction('memory.clear') }, icon('trash-2', 14), 'Clear memory') })),
    ];
  },
};
