// With the application menu gone on Windows and Linux, text fields cannot be
// sure of Ctrl+C/V/X/A. These give them back, for fields and for selected
// text in a reply. Pasting goes the browser's own way first, because only that
// brings pictures and files (the composer takes those); when no paste happens,
// the text is fetched and put in by hand.
import { IS_MAC } from './ui/keys.js';

function isEditableElement(el) {
  if (!el) return false;
  if (el.tagName === 'TEXTAREA') return !el.readOnly && !el.disabled;
  if (el.tagName === 'INPUT') {
    const type = String(el.type || 'text').toLowerCase();
    return !el.readOnly && !el.disabled && ['text', 'search', 'url', 'tel', 'password', 'email', 'number'].includes(type);
  }
  return !!el.isContentEditable;
}

let pastes = 0; // paste events the browser sent by itself

async function pasteText(field) {
  let text = '';
  try {
    text = await window.meccha.clipboardRead();
  } catch {}
  if (!text || !document.contains(field)) return;
  field.focus();
  if (document.execCommand('insertText', false, text)) return;
  const start = typeof field.selectionStart === 'number' ? field.selectionStart : String(field.value || '').length;
  const end = typeof field.selectionEnd === 'number' ? field.selectionEnd : start;
  field.setRangeText(text, start, end, 'end');
  field.dispatchEvent(new Event('input', { bubbles: true }));
}

export function installClipboardShortcuts() {
  if (IS_MAC) return; // the Edit menu already gives Cmd+C/Cmd+V/Cmd+A
  document.addEventListener('paste', () => { pastes += 1; }, true);
  document.addEventListener(
    'keydown',
    (ev) => {
      if (!(ev.ctrlKey || ev.metaKey) || ev.altKey) return;
      if (ev.target && ev.target.closest && ev.target.closest('#terminal-host')) return;
      const active = document.activeElement;
      const field = isEditableElement(active) ? active : null;
      const key = String(ev.key || '').toLowerCase();
      if (key === 'c' && !ev.shiftKey) {
        let text = '';
        if (field && typeof field.selectionStart === 'number') {
          text = String(field.value || '').slice(field.selectionStart, field.selectionEnd);
        } else {
          const sel = window.getSelection();
          text = sel ? sel.toString() : '';
        }
        if (text) {
          window.meccha.clipboardWrite(text).catch(() => {});
          ev.preventDefault();
        }
        return;
      }
      if (key === 'x' && !ev.shiftKey && field && typeof field.selectionStart === 'number') {
        const text = String(field.value || '').slice(field.selectionStart, field.selectionEnd);
        if (!text) return;
        window.meccha.clipboardWrite(text).catch(() => {});
        ev.preventDefault();
        if (!document.execCommand('delete')) field.setRangeText('', field.selectionStart, field.selectionEnd, 'end');
        return;
      }
      if (key === 'v' && !ev.shiftKey && field) {
        const before = pastes;
        setTimeout(() => {
          if (pastes === before && !ev.defaultPrevented) pasteText(field);
        }, 30);
        return;
      }
      if (key === 'a' && !ev.shiftKey && field) {
        ev.preventDefault();
        field.select();
      }
    },
    true
  );
}
