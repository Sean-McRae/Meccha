// A long draft in the person's own editor. The message box keeps showing it:
// every time the file is saved there, the words come back here.
import { state, incognitoHere } from '../state.js';
import { on } from '../bus.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';

/** From here on a button offers it; the action is always there. */
const LONG = { lines: 8, letters: 700 };
export const isLongDraft = (text) => text.length > LONG.letters || text.split('\n').length > LONG.lines;

/**
 * `read(key)`: the words of a draft now; `write(key, text, before)`: they were
 * saved outside, `before` being what was handed over or came back last.
 * → { el, button, open(key), done(key), draw(key) }
 */
export function createEditor({ read, write, focus, changed }) {
  const drafts = new Map(); // draft key -> { id, text }
  const words = h('span.line-text.truncate', 'Open in your editor. What you save there appears here.');
  const el = h('div.composer-line.editing.hidden', { role: 'status' }, h('span.line-mark', icon('external-link', 14)), words, h('span.grow'), h('button.btn.quiet.sm', { type: 'button', onclick: () => finish(shown) }, 'Done'));
  const button = h('button.icon-btn.hidden', { type: 'button', dataset: { tip: 'Write in your editor', tipSide: 'top' }, onclick: () => open(shown) }, icon('external-link'));
  let shown = '';

  function take(key, text) {
    const draft = drafts.get(key);
    if (text === null || text === undefined || text === draft.text) return;
    write(key, text, draft.text);
    draft.text = text;
  }

  async function open(key) {
    const before = drafts.get(key);
    if (before) await done(key); // opened anew with what stands here now
    const text = read(key);
    const res = await window.meccha.draftEdit({ text, incognito: incognitoHere() }).catch(() => null);
    if (!res || !res.ok) return toast((res && res.error) || 'Your editor could not be opened.', { tone: 'error' });
    drafts.set(key, { id: res.id, text: text.replace(/\n+$/, '') });
    changed();
  }

  async function done(key) {
    const draft = drafts.get(key);
    if (!draft) return;
    const res = await window.meccha.draftDone({ id: draft.id }).catch(() => null);
    if (drafts.get(key) !== draft) return;
    if (res) take(key, res.text);
    drafts.delete(key);
    changed();
  }

  async function finish(key) {
    await done(key);
    focus();
  }

  /** What is saved later belongs to nothing any more. */
  function forget(key) {
    const draft = drafts.get(key);
    if (!draft) return;
    drafts.delete(key);
    window.meccha.draftDone({ id: draft.id }).catch(() => {});
    changed();
  }

  // The draft of a chat that was deleted goes with it.
  on('chats', () => {
    for (const key of drafts.keys()) if (key.startsWith('chat:') && !state.chats[key.slice(5)]) forget(key);
  });
  window.meccha.onDraftSaved(({ id, text }) => {
    const found = [...drafts].find(([, draft]) => draft.id === id);
    if (found) take(found[0], text);
  });

  return {
    el,
    button,
    open,
    done,
    draw(key, { quiet = false } = {}) {
      shown = key;
      el.classList.toggle('hidden', quiet || !drafts.has(key));
      button.classList.toggle('hidden', quiet || drafts.has(key) || !isLongDraft(read(key)));
    },
  };
}
