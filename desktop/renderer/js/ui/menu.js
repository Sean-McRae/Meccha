// Menus: popup lists for pickers, "more" buttons and right-click.
import { h, append } from './dom.js';
import { icon } from './icon.js';
import { keysEl } from './keys.js';

let open = null;

export function closeMenu() {
  if (!open) return;
  const { el, anchor, cleanup, onClose, returnFocus } = open;
  open = null;
  cleanup();
  el.remove();
  if (anchor && anchor.setAttribute) anchor.setAttribute('aria-expanded', 'false');
  if (returnFocus && document.contains(returnFocus)) returnFocus.focus();
  if (onClose) onClose();
}

export const menuIsOpen = () => !!open;

/**
 * showMenu(anchor, items, options)
 * anchor: an element, or { x, y } for a right-click.
 * items: { label, detail, icon, keys, checked, danger, disabled, run, node }
 *        or { separator: true } or { heading: 'Text' }.
 * options: align 'start' | 'end', side 'bottom' | 'top', width, search
 *          (placeholder: adds a filter field), onClose.
 * Opening it again from the same anchor closes it.
 */
export function showMenu(anchor, items, options = {}) {
  if (open && open.anchor === anchor) {
    closeMenu();
    return null;
  }
  closeMenu();
  const isElement = anchor instanceof Element;
  const el = h('div.menu', { role: 'menu', tabindex: '-1' });
  if (options.width) Object.assign(el.style, { width: `${options.width}px`, maxWidth: 'none' });
  const list = h('div');

  const draw = (query = '') => {
    list.replaceChildren();
    const q = query.trim().toLowerCase();
    let shown = 0;
    for (const item of items) {
      if (!item) continue;
      if (item.separator) {
        if (!q) list.append(h('div.menu-sep', { role: 'separator' }));
        continue;
      }
      if (item.heading) {
        if (!q) list.append(h('div.menu-label', item.heading));
        continue;
      }
      if (q && !`${item.label} ${item.detail || ''}`.toLowerCase().includes(q)) continue;
      shown += 1;
      const row = h(
        'button.menu-item',
        {
          type: 'button',
          role: item.checked == null ? 'menuitem' : 'menuitemradio',
          'aria-checked': item.checked == null ? null : String(!!item.checked),
          class: item.danger ? 'danger' : '',
          disabled: !!item.disabled,
          tabindex: '-1',
          onclick: () => {
            closeMenu();
            if (item.run) item.run();
          },
        },
        item.node || (item.icon ? icon(item.icon) : null),
        h('span.menu-text', h('span', item.label), item.detail ? h('span.menu-detail', item.detail) : null),
        item.keys ? keysEl(item.keys) : null,
        item.checked ? h('span.menu-check', icon('check')) : null
      );
      list.append(row);
    }
    if (!shown && q) list.append(h('div.empty-note', 'Nothing matches'));
  };

  let field = null;
  if (options.search) {
    field = h('input.field', { type: 'search', placeholder: options.search, spellcheck: 'false', oninput: () => draw(field.value) });
    el.append(h('div.menu-search', field));
  }
  draw();
  append(el, list);

  // Inside an open modal dialog the menu must live in the same top layer.
  const host = (isElement && anchor.closest('dialog[open]')) || document.body;
  host.append(el);
  place(el, isElement ? anchor.getBoundingClientRect() : { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y }, options);

  const rows = () => [...el.querySelectorAll('.menu-item:not(:disabled)')];
  const step = (by) => {
    const all = rows();
    if (!all.length) return;
    const at = all.indexOf(document.activeElement);
    all[at < 0 ? (by > 0 ? 0 : all.length - 1) : (at + by + all.length) % all.length].focus();
  };
  const onKey = (ev) => {
    if (ev.key === 'Escape') {
      ev.preventDefault();
      ev.stopPropagation();
      closeMenu();
    } else if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      step(ev.key === 'ArrowDown' ? 1 : -1);
    } else if (ev.key === 'Home' || ev.key === 'End') {
      if (document.activeElement === field) return;
      ev.preventDefault();
      const all = rows();
      if (all.length) all[ev.key === 'Home' ? 0 : all.length - 1].focus();
    } else if (ev.key === 'Tab') {
      closeMenu();
    } else if (ev.key === 'Enter' && document.activeElement === field) {
      ev.preventDefault();
      const first = rows()[0];
      if (first) first.click();
    } else if (!field && ev.key.length === 1 && !ev.ctrlKey && !ev.metaKey) {
      const all = rows();
      const from = all.indexOf(document.activeElement) + 1;
      const hit = [...all.slice(from), ...all.slice(0, from)].find((r) => r.textContent.trim().toLowerCase().startsWith(ev.key.toLowerCase()));
      if (hit) hit.focus();
    }
  };
  const onDown = (ev) => {
    if (el.contains(ev.target)) return;
    if (isElement && anchor.contains(ev.target)) return; // the anchor's own click toggles it
    closeMenu();
  };
  const onBlur = () => closeMenu();
  document.addEventListener('keydown', onKey, true);
  document.addEventListener('pointerdown', onDown, true);
  window.addEventListener('blur', onBlur);
  window.addEventListener('resize', onBlur);
  open = {
    el,
    anchor,
    onClose: options.onClose,
    returnFocus: document.activeElement !== document.body ? document.activeElement : null,
    cleanup() {
      document.removeEventListener('keydown', onKey, true);
      document.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('resize', onBlur);
    },
  };
  if (isElement) anchor.setAttribute('aria-expanded', 'true');
  if (field) field.focus();
  else (el.querySelector('.menu-item[aria-checked="true"]') || el).focus({ preventScroll: false });
  return el;
}

function place(el, at, { align = 'start', side = 'bottom' }) {
  const gap = 5;
  const edge = 8;
  const w = el.offsetWidth;
  const height = el.offsetHeight;
  let left = align === 'end' ? at.right - w : at.left;
  let top = side === 'top' ? at.top - height - gap : at.bottom + gap;
  if (side === 'top' && top < edge) top = at.bottom + gap;
  if (top + height > window.innerHeight - edge) top = Math.max(edge, at.top - height - gap >= edge ? at.top - height - gap : window.innerHeight - height - edge);
  left = Math.min(Math.max(edge, left), window.innerWidth - w - edge);
  el.style.left = `${Math.round(left)}px`;
  el.style.top = `${Math.round(top)}px`;
}
