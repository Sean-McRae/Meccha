// "@" and "/" in the message box: the folder's files, or its skills, in a list
// that follows what is typed. The box keeps the keyboard; the list only shows
// what Enter will take.
import { state, currentChat } from '../state.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { findSkills, isRtl, kindOf, mentionAt, mentionText, nameOf, skillText, slashAt, wantsMark } from './words.js';
import { skillsOf } from './skills.js';

const ICONS = { image: 'image', folder: 'folder', file: 'file' };
const folderNow = () => (currentChat() || {}).workspace || state.activeWorkspace;
const slashes = (rel) => rel.replace(/\\/g, '/');

// What can be completed. load() → { ok, items, error }; row() → what a line
// shows; text() → what takes the place of the typed word.
const FILES = {
  label: 'Files in this folder',
  waiting: 'Looking for files…',
  failed: 'The files of this folder could not be read.',
  none: (query) => (query ? 'No file here has that name' : 'No files in this folder yet'),
  async load(query) {
    const res = await window.meccha.searchFiles({ cwd: folderNow(), query, limit: 40 });
    return { ok: !!(res && res.ok), items: (res && res.files) || [], error: res && res.error };
  },
  row(file) {
    const rel = slashes(file.rel).replace(/\/$/, '');
    return { icon: ICONS[file.kind === 'folder' ? 'folder' : kindOf(rel)], name: nameOf(rel), detail: rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '' };
  },
  opens: (file) => file.kind === 'folder',
  text: (file, options) => mentionText(slashes(file.rel), { ...options, folder: file.kind === 'folder' }),
};
const SKILLS = {
  label: 'Skills',
  waiting: 'Reading the skills…',
  failed: 'The skills of this folder could not be read.',
  none: (query) => (query ? 'No skill has that name. It is sent as you typed it.' : 'No skills in this folder'),
  wide: true,
  async load(query) {
    const res = await skillsOf(folderNow());
    return { ...res, items: findSkills(res.items, query) };
  },
  row: (skill) => ({ icon: 'blocks', name: skill.name, detail: String(skill.description || '').replace(/\s+/g, ' ').trim() }),
  opens: () => false,
  text: (skill, options) => skillText(skill.name, options),
};

/** createMention(input, box, replace) → { update, onKey, close, isOpen } */
export function createMention(input, box, replace) {
  let el = null;
  let hit = null; // what is being completed: { source, start, end, query }
  let items = [];
  let at = 0;
  let asked = 0;
  let timer = null;
  let shown = null; // the `hit` the list belongs to
  let waiting = ''; // Enter or Tab pressed before the list caught up
  let refused = -1; // Esc: not again for the sign at this position

  const close = () => {
    clearTimeout(timer);
    asked += 1;
    if (el) el.remove();
    el = null;
    hit = null;
    shown = null;
    waiting = '';
    input.removeAttribute('aria-activedescendant');
    input.removeAttribute('aria-controls');
  };

  const place = () => {
    const r = box.getBoundingClientRect();
    const above = r.top - 14;
    const below = window.innerHeight - r.bottom - 14;
    const up = above >= Math.min(300, el.scrollHeight) || above >= below;
    el.style.maxHeight = `${Math.round(Math.min(300, up ? above : below))}px`;
    el.style.left = `${Math.round(r.left)}px`;
    el.style.width = `${Math.round(hit && hit.source.wide ? r.width : Math.min(r.width, 460))}px`;
    el.style.top = up ? 'auto' : `${Math.round(r.bottom + 6)}px`;
    el.style.bottom = up ? `${Math.round(window.innerHeight - r.top + 6)}px` : 'auto';
  };

  const mark = () => {
    [...el.querySelectorAll('.menu-item')].forEach((row, i) => {
      row.classList.toggle('active', i === at);
      row.setAttribute('aria-selected', String(i === at));
      if (i === at) row.scrollIntoView({ block: 'nearest' });
    });
    if (items.length) input.setAttribute('aria-activedescendant', `mention-${at}`);
    else input.removeAttribute('aria-activedescendant');
  };

  const draw = (note = '') => {
    if (!el) {
      el = h('div.menu.mention', { id: 'mention-list', role: 'listbox' });
      // Keep the cursor in the box while the list is clicked.
      el.addEventListener('pointerdown', (ev) => ev.preventDefault());
      document.body.append(el);
      input.setAttribute('aria-controls', 'mention-list');
    }
    el.setAttribute('aria-label', hit.source.label);
    el.classList.toggle('skills', hit.source === SKILLS);
    if (note) el.replaceChildren(h('div.empty-note', note));
    else {
      el.replaceChildren(
        ...items.map((item, i) => {
          const { icon: sign, name, detail } = hit.source.row(item);
          const row = h(
            'button.menu-item',
            { type: 'button', role: 'option', id: `mention-${i}`, tabindex: '-1', onclick: () => take(i) },
            icon(sign),
            h('span.menu-text.truncate', h('span.mention-name', name), detail ? h('span.mention-dir', detail) : null)
          );
          row.addEventListener('pointermove', () => {
            if (at === i) return;
            at = i;
            mark();
          });
          return row;
        })
      );
      mark();
    }
    place();
  };

  const take = (i, into = false) => {
    const item = items[i];
    if (!item || !hit) return;
    const { source, start, end } = hit;
    const further = into && source.opens(item);
    const text = source.text(item, { into: further, after: input.value.slice(end), rtl: isRtl(input.value, start), mark: wantsMark(input.value, start) });
    close();
    replace(start, end, text);
    if (further) update();
  };

  const ask = async (wanted) => {
    const { source, query } = wanted;
    const mine = (asked += 1);
    const slow = setTimeout(() => mine === asked && !el && draw(source.waiting), 300);
    let res;
    try {
      res = await source.load(query);
    } catch (err) {
      res = { ok: false, error: String((err && err.message) || err) };
    }
    clearTimeout(slow);
    if (mine !== asked || !hit) return;
    items = (res.ok && res.items) || [];
    at = 0;
    shown = wanted;
    const key = waiting;
    waiting = '';
    if (items.length && key) {
      take(0, key === 'Tab');
      return;
    }
    if (items.length) draw();
    else draw(res.ok ? source.none(query) : res.error || source.failed);
  };

  const find = (value, caret) => {
    const slash = slashAt(value, caret);
    if (slash) return { source: SKILLS, ...slash };
    const file = mentionAt(value, caret);
    return file && { source: FILES, ...file };
  };

  /** Look at the cursor: open, follow or close. */
  const update = () => {
    const next = input.selectionStart === input.selectionEnd && document.activeElement === input ? find(input.value, input.selectionStart) : null;
    if (!next) {
      refused = -1;
      if (hit) close();
      return;
    }
    if (next.start === refused) return;
    if (hit && hit.source === next.source && hit.start === next.start && hit.query === next.query) {
      hit.end = next.end;
      return;
    }
    hit = next;
    clearTimeout(timer);
    timer = setTimeout(() => ask(next), 50);
  };

  return {
    update,
    close,
    isOpen: () => !!el,
    /** True when the list used the key. */
    onKey(ev) {
      if (!el) return false;
      if (ev.key === 'Escape') {
        refused = hit ? hit.start : -1;
        close();
        return true;
      }
      const accepts = (ev.key === 'Enter' && !ev.shiftKey) || ev.key === 'Tab';
      if (accepts && hit && shown !== hit) {
        waiting = ev.key;
        return true;
      }
      if (!items.length || !el.querySelector('.menu-item')) return false;
      if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
        at = (at + (ev.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
        mark();
        return true;
      }
      if (accepts) {
        take(at, ev.key === 'Tab');
        return true;
      }
      return false;
    },
  };
}
