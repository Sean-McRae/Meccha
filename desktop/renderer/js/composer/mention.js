// "@" in the message box: the folder's files in a list that follows what is
// typed. The box keeps the keyboard; the list only shows what Enter will take.
import { state, currentChat } from '../state.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { kindOf, mentionAt, mentionText, nameOf } from './words.js';

const ICONS = { image: 'image', folder: 'folder', file: 'file' };

/** createMention(input, box, replace) → { update, onKey, close, isOpen } */
export function createMention(input, box, replace) {
  let el = null;
  let hit = null; // what is being completed
  let files = [];
  let at = 0;
  let asked = 0;
  let timer = null;
  let shown = null; // the query the list belongs to
  let waiting = ''; // Enter or Tab pressed before the list caught up
  let refused = -1; // Esc: not again for the "@" at this position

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
    el.style.width = `${Math.round(Math.min(r.width, 460))}px`;
    el.style.top = up ? 'auto' : `${Math.round(r.bottom + 6)}px`;
    el.style.bottom = up ? `${Math.round(window.innerHeight - r.top + 6)}px` : 'auto';
  };

  const mark = () => {
    [...el.querySelectorAll('.menu-item')].forEach((row, i) => {
      row.classList.toggle('active', i === at);
      row.setAttribute('aria-selected', String(i === at));
      if (i === at) row.scrollIntoView({ block: 'nearest' });
    });
    if (files.length) input.setAttribute('aria-activedescendant', `mention-${at}`);
    else input.removeAttribute('aria-activedescendant');
  };

  const draw = (note = '') => {
    if (!el) {
      el = h('div.menu.mention', { id: 'mention-list', role: 'listbox', 'aria-label': 'Files in this folder' });
      // Keep the cursor in the box while the list is clicked.
      el.addEventListener('pointerdown', (ev) => ev.preventDefault());
      document.body.append(el);
      input.setAttribute('aria-controls', 'mention-list');
    }
    if (note) el.replaceChildren(h('div.empty-note', note));
    else {
      el.replaceChildren(
        ...files.map((f, i) => {
          const rel = f.rel.replace(/\\/g, '/').replace(/\/$/, '');
          const dir = rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '';
          const row = h(
            'button.menu-item',
            { type: 'button', role: 'option', id: `mention-${i}`, tabindex: '-1', onclick: () => take(i) },
            icon(ICONS[f.kind === 'folder' ? 'folder' : kindOf(rel)]),
            h('span.menu-text.truncate', h('span', nameOf(rel)), dir ? h('span.mention-dir', dir) : null)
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
    const file = files[i];
    if (!file || !hit) return;
    const { start, end } = hit;
    const folder = file.kind === 'folder';
    const rel = file.rel.replace(/\\/g, '/');
    const text = mentionText(rel, { folder, into: into && folder, after: input.value.slice(end) });
    close();
    replace(start, end, text);
    if (into && folder) update();
  };

  const ask = async (query) => {
    const mine = (asked += 1);
    const slow = setTimeout(() => mine === asked && !el && draw('Looking for files…'), 300);
    let res;
    try {
      res = await window.meccha.searchFiles({ cwd: (currentChat() || {}).workspace || state.activeWorkspace, query, limit: 40 });
    } catch (err) {
      res = { ok: false, error: String((err && err.message) || err) };
    }
    clearTimeout(slow);
    if (mine !== asked || !hit) return;
    files = (res && res.ok && res.files) || [];
    at = 0;
    shown = query;
    const key = waiting;
    waiting = '';
    if (files.length && key) {
      take(0, key === 'Tab');
      return;
    }
    if (files.length) draw();
    else if (res && !res.ok) draw(res.error || 'The files of this folder could not be read.');
    else draw(query ? 'No file here has that name' : 'No files in this folder yet');
  };

  /** Look at the cursor: open, follow or close. */
  const update = () => {
    const next = input.selectionStart === input.selectionEnd && document.activeElement === input ? mentionAt(input.value, input.selectionStart) : null;
    if (!next) {
      refused = -1;
      if (hit) close();
      return;
    }
    if (next.start === refused) return;
    const same = hit && hit.start === next.start && hit.query === next.query;
    hit = next;
    if (same) return;
    clearTimeout(timer);
    timer = setTimeout(() => ask(next.query), 50);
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
      if (accepts && hit && shown !== hit.query) {
        waiting = ev.key;
        return true;
      }
      if (!files.length || !el.querySelector('.menu-item')) return false;
      if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
        at = (at + (ev.key === 'ArrowDown' ? 1 : -1) + files.length) % files.length;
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
