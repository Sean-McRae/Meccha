// Short messages in the corner: something finished or failed elsewhere. What
// belongs to a control is said beside that control instead.
import { h, $ } from './dom.js';
import { icon } from './icon.js';

/** toast('Copied'), toast('Could not save', { tone: 'error', action: { label, run } }) */
export function toast(text, { tone = '', action = null, ms } = {}) {
  const host = $('toasts');
  if (!host || !text) return;
  for (const old of host.children) if (old.dataset.text === text) old.remove();
  const el = h(
    'div.toast',
    { class: tone, role: tone === 'error' ? 'alert' : 'status', dataset: { text } },
    tone === 'error' ? icon('circle-alert') : tone === 'ok' ? icon('circle-check') : null,
    h('span.selectable', text),
    action ? h('button.btn.sm', { type: 'button', onclick: () => { el.remove(); action.run(); } }, action.label) : null
  );
  host.append(el);
  while (host.children.length > 3) host.firstChild.remove();
  setTimeout(() => {
    el.classList.add('leaving');
    setTimeout(() => el.remove(), 200);
  }, ms || (tone === 'error' || action ? 7000 : 3200));
}
