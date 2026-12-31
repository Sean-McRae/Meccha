// How full the model's window is: a ring at the message box, always there in a
// chat, and a card with the whole of it. Only what the program tells is shown;
// what it does not know is left out.
import { currentChat } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import * as engine from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { toast } from '../ui/toast.js';
import { contextFacts, tokens } from '../activity.js';
import { shortTime } from '../chat-list.js';

const NS = 'http://www.w3.org/2000/svg';
const LEAVE = 260; // ms the mouse may be on its way from the ring to the card
const ROUND = 2 * Math.PI * 6;

function ringEl() {
  const svg = document.createElementNS(NS, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('class', 'ring');
  svg.setAttribute('aria-hidden', 'true');
  const [track, fill] = ['ring-track', 'ring-fill'].map((cls) => {
    const c = document.createElementNS(NS, 'circle');
    for (const [name, value] of Object.entries({ cx: 8, cy: 8, r: 6, class: cls })) c.setAttribute(name, value);
    svg.append(c);
    return c;
  });
  fill.setAttribute('stroke-dasharray', `0 ${ROUND}`);
  return { svg, set: (share) => fill.setAttribute('stroke-dasharray', `${Math.max(share > 0 ? 0.6 : 0, share * ROUND).toFixed(2)} ${ROUND}`) };
}

/** Under one percent is not nothing. */
export const percent = (share) => (share > 0 && share < 0.01 ? 'under 1%' : `${Math.round(share * 100)}%`);

const since = (at) => {
  const words = shortTime(at);
  return /^\d+ (min|h|d)$/.test(words) ? `${words} ago` : words === 'now' ? 'just now' : `on ${words}`;
};

/** The sentences under the bar: when the older part is summed up, and when it was. */
export function contextSentences(facts) {
  const { at, left, times, last } = facts;
  const out = [];
  if (at) out.push(left > 0 ? `Meccha sums up the older part at about ${tokens(at)} tokens, that is ${tokens(left)} from now.` : 'Meccha sums up the older part before its next step.');
  if (times > 0) out.push(`It did so ${times === 1 ? 'once' : `${times} times`} in this chat${last ? `, ${times === 1 ? '' : 'last '}${since(last)}` : ''}.`);
  return out;
}

export function createContextRing() {
  const ring = ringEl();
  const words = h('span.tnum');
  const button = h('button.context-ring', { type: 'button', 'aria-haspopup': 'dialog', 'aria-expanded': 'false' }, ring.svg, words);
  const body = h('div.context-body');
  const sum = h('button.btn.sm', { type: 'button', onclick: () => sumUp() }, 'Sum up now');
  const keep = h('button.btn.quiet.sm', { type: 'button', onclick: () => { close(); runAction('context.show'); } }, 'Choose what to keep');
  const card = h('div.context-card', { popover: 'manual', role: 'dialog', 'aria-label': 'What the model has in view' }, body, h('div.context-foot', sum, keep));
  const el = h('div.context', button, card);
  let open = false;
  let held = false; // by a click: it stays when the mouse goes
  let timer = null;
  let drawn = '';

  async function sumUp() {
    const chat = currentChat();
    close();
    const res = await engine.command('/compact', { chatId: chat.id });
    if (res.error) toast(res.error, { tone: 'error' });
  }

  const facts = () => contextFacts(currentChat());

  function drawCard() {
    const now = facts();
    sum.disabled = !now || !now.used;
    if (!now) {
      body.replaceChildren(h('p.context-total', 'Not known yet'), h('p.context-say', 'Meccha tells how much of the model’s window is used once it works in this chat.'));
      return;
    }
    const wide = (n) => `${((100 * n) / now.window).toFixed(2)}%`;
    const bar = h('div.context-bar', { 'aria-hidden': 'true' }, now.rows.filter((r) => r.tokens > 0 && r.name !== 'free').map((r) => h('span', { dataset: { part: r.name }, style: { width: wide(r.tokens), ...(r.name === 'answer' ? { marginLeft: 'auto' } : {}) } })));
    body.replaceChildren(
      h('p.context-total', h('strong.tnum', `${tokens(now.used)} of ${tokens(now.window)} tokens`), h('span.tnum', percent(now.share))),
      h('div.context-gauge', bar, now.at ? h('i.context-mark', { style: { left: wide(now.at) } }) : null),
      ...(now.rows.length ? [h('ul.context-parts', now.rows.map((r) => h('li', h('i', { dataset: { part: r.name } }), h('span', r.label, r.count ? h('em', r.count) : null), h('span.tnum', tokens(r.tokens)), h('span.tnum', percent(r.tokens / now.window)))))] : []),
      ...contextSentences(now).map((text) => h('p.context-say', text)),
      now.parts ? h('p.context-say.context-about', `${now.old ? 'As it was after the last reply. ' : ''}The sizes of the parts are about right, not exact.`) : now.old ? h('p.context-say.context-about', 'As it was after the last reply.') : ''
    );
  }

  function place() {
    const at = button.getBoundingClientRect();
    const [w, height] = [card.offsetWidth, card.offsetHeight];
    card.style.left = `${Math.round(Math.min(Math.max(8, at.right - w + 8), window.innerWidth - w - 8))}px`;
    card.style.top = `${Math.round(Math.max(8, at.top - height - 8))}px`;
  }

  function show() {
    clearTimeout(timer);
    if (open || !currentChat()) return;
    open = true;
    drawCard();
    card.showPopover();
    place();
    button.setAttribute('aria-expanded', 'true');
  }

  function close() {
    clearTimeout(timer);
    held = false;
    if (!open) return;
    if (card.contains(document.activeElement)) button.focus(); // while it is still open: the focus alone would open it again
    open = false;
    card.hidePopover();
    button.setAttribute('aria-expanded', 'false');
  }

  const later = (work, ms) => {
    clearTimeout(timer);
    timer = setTimeout(work, ms);
  };
  const within = (node) => node instanceof Node && el.contains(node);
  el.addEventListener('pointerenter', () => later(show, open ? 0 : 140));
  el.addEventListener('pointerleave', () => later(() => !held && !(within(document.activeElement) && document.activeElement.matches(':focus-visible')) && close(), LEAVE));
  button.addEventListener('focus', () => button.matches(':focus-visible') && show());
  el.addEventListener('focusout', (ev) => !within(ev.relatedTarget) && document.hasFocus() && !el.matches(':hover') && close());
  button.addEventListener('click', () => {
    if (open && held) return close();
    show();
    held = true;
  });
  document.addEventListener('pointerdown', (ev) => open && !within(ev.target) && close(), true);
  // Esc closes the card and nothing under it: not the reply that runs.
  window.addEventListener('keydown', (ev) => {
    if (!open || ev.key !== 'Escape') return;
    ev.preventDefault();
    ev.stopPropagation();
    close();
  }, true);
  window.addEventListener('resize', close);

  function draw() {
    const chat = currentChat();
    el.classList.toggle('hidden', !chat);
    if (!chat) return close();
    const now = facts();
    const next = JSON.stringify([chat.id, now]);
    if (next === drawn) return;
    drawn = next;
    const share = now ? now.share : 0;
    ring.set(share);
    words.textContent = now ? `${Math.round(share * 100)}%` : '';
    button.dataset.level = now ? now.level : 'unknown';
    button.setAttribute('aria-label', now ? `The model’s window is ${percent(share)} full: ${tokens(now.used)} of ${tokens(now.window)} tokens. What fills it` : 'How full the model’s window is: not known yet');
    if (!open) return;
    drawCard();
    place();
  }
  on('live', (id) => id === (currentChat() || {}).id && draw());
  on('chat', () => { close(); draw(); });
  draw();
  return { el };
}
