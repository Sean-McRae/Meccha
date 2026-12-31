// One tooltip for the whole window: put data-tip="New chat" on an element,
// and data-keys="mod+n" for its shortcut. It also names the element for
// screen readers when nothing else does.
import { h } from './dom.js';
import { keysEl } from './keys.js';

let tip = null;
let timer = null;
let current = null;
let lastHidden = 0;

function hide() {
  clearTimeout(timer);
  if (tip) {
    tip.remove();
    tip = null;
    lastHidden = Date.now();
  }
  current = null;
}

function show(el) {
  if (!document.contains(el) || !el.dataset.tip || el.getAttribute('aria-expanded') === 'true') return;
  tip = h('div', { id: 'tip', role: 'tooltip' }, h('span', el.dataset.tip), el.dataset.keys ? keysEl(el.dataset.keys) : null);
  (el.closest('dialog[open]') || document.body).append(tip);
  const at = el.getBoundingClientRect();
  const w = tip.offsetWidth;
  const height = tip.offsetHeight;
  if (el.dataset.tipSide === 'right' && at.right + 8 + w < window.innerWidth - 6) {
    tip.style.left = `${Math.round(at.right + 8)}px`;
    tip.style.top = `${Math.round(Math.min(Math.max(6, at.top + at.height / 2 - height / 2), window.innerHeight - height - 6))}px`;
    return;
  }
  const below = el.dataset.tipSide !== 'top' && at.bottom + 6 + height < window.innerHeight - 6;
  tip.style.top = `${Math.round(below ? at.bottom + 6 : at.top - height - 6)}px`;
  tip.style.left = `${Math.round(Math.min(Math.max(6, at.left + at.width / 2 - w / 2), window.innerWidth - w - 6))}px`;
}

export function installTooltips() {
  const enter = (ev) => {
    const el = ev.target instanceof Element ? ev.target.closest('[data-tip]') : null;
    if (el === current) return;
    hide();
    if (!el) return;
    current = el;
    timer = setTimeout(() => show(el), Date.now() - lastHidden < 300 ? 40 : 450);
  };
  document.addEventListener('pointerover', enter);
  document.addEventListener('focusin', (ev) => {
    if (ev.target instanceof Element && ev.target.matches(':focus-visible')) enter(ev);
  });
  document.addEventListener('focusout', hide);
  document.addEventListener('pointerdown', hide, true);
  document.addEventListener('keydown', hide, true);
  document.addEventListener('scroll', hide, true);
  // Icon-only buttons take their name from the tip, unless they have one.
  const given = new WeakMap();
  const hasName = (el) =>
    (el.hasAttribute('aria-label') && el.getAttribute('aria-label') !== given.get(el)) ||
    el.hasAttribute('aria-labelledby') ||
    !!el.textContent.trim() ||
    !!el.querySelector('img[alt]:not([alt=""])') ||
    // Last: to answer, the browser goes through the whole page.
    (!(el instanceof HTMLButtonElement) && !!(el.labels && el.labels.length));
  const name = (root) => {
    for (const el of root.querySelectorAll ? [root, ...root.querySelectorAll('[data-tip]')] : []) {
      if (!el.dataset || !el.dataset.tip || hasName(el)) continue;
      given.set(el, el.dataset.tip);
      el.setAttribute('aria-label', el.dataset.tip);
    }
  };
  name(document.body);
  new MutationObserver((records) => {
    for (const r of records) {
      if (r.type === 'attributes') name(r.target);
      else for (const node of r.addedNodes) if (node instanceof Element) name(node);
    }
    if (current && !document.contains(current)) hide();
  }).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-tip'] });
}
