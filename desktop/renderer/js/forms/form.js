// The forms: a dialog with a few tabs, each of which reads a command and shows
// what it says as rows with buttons (rows.js), or in its own words. What the
// window knows by itself stands above that at once, so nothing waits for the
// session to have time.
import { currentChat, state, openChat } from '../state.js';
import { on } from '../bus.js';
import { action } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { openDialog, promptDialog, confirmDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import { isCalm } from '../theme.js';
import * as engine from '../chat/engine.js';
import { markdownView } from '../chat/markdown.js';
import { contextOf, helpersOf, missionOf, tokens, activityOf } from '../activity.js';
import { helperRows, missionView } from '../panel.js';
import { PAGES } from './pages.js';
import { factsView } from './rows.js';
import { factLists, factWords, isFinal, proofOf, saysNothing, standsIn } from './facts.js';
import { runQuietly } from './run.js';
import { openRewind } from './rewind.js';
import { startMission } from './start-mission.js';

const missionNow = () => missionOf((currentChat() || {}).live);
const WHEN = {
  mission: () => !!missionNow(),
  'mission-runs': () => !!missionNow() && missionNow().phase !== 'Paused',
  'mission-paused': () => !!missionNow() && missionNow().phase === 'Paused',
};

/** Every open question of every chat: [{ chat, ask }]. */
export const waitingAsks = () => Object.values(state.chats).flatMap((chat) => (chat.asks || []).filter((a) => !a.answering).map((ask) => ({ chat, ask })));

// ── What the window knows itself ─────────────────────────────────────────

const TOPS = {
  asks(close) {
    const list = waitingAsks();
    if (!list.length) return null;
    return h('ul.entry-list', list.map(({ chat, ask }) => h('li.entry', h('div.entry-words', h('div.entry-name', h('span', ask.title || 'Meccha asks')), h('p.entry-more', chat.title)), h('div.entry-do', h('button.btn.sm.primary', { type: 'button', onclick: () => { close(); openChat(chat.id); } }, 'Answer')))));
  },
  mission: () => (missionNow() ? missionView(missionNow()) : null),
  helpers(close) {
    const chat = currentChat();
    const list = chat ? helpersOf(chat.live, activityOf(chat.messages, { cwd: chat.workspace }).agents, chat.asks || []) : [];
    return list.length ? helperRows(list, close) : null;
  },
  context() {
    const c = contextOf((currentChat() || {}).live);
    if (!c) return null;
    const percent = Math.round(c.share * 100);
    return h('div.place-context', h('strong.tnum', `${percent} % in use`), h('span.tnum', `${tokens(c.used)} of ${tokens(c.window)} tokens`), h('div.act-progress', { 'aria-hidden': 'true' }, h('span', { style: { transform: `scaleX(${c.share})` } })), h('p', 'Before it is full, Meccha sums up the older part by itself and goes on.'));
  },
};

// ── The dialog ───────────────────────────────────────────────────────────

let opened = null; // { page, go }

export function openForm(pageId, tabId) {
  if (pageId === 'mission' && !missionNow() && !tabId) return void startMission();
  const page = PAGES[pageId];
  if (opened) {
    if (opened.page === page) return void opened.go(tabId || page.tabs[0].id);
    opened.close();
  }
  const mine = { page };
  let tab = null;
  let round = 0;
  const strip = h('div.place-tabs', { role: 'tablist', 'aria-label': page.title });
  const body = h('div.place-scroll', { id: 'place-body', role: 'tabpanel', tabindex: '-1' });
  const foot = h('div.place-foot');
  const close = () => dialog.isConnected && dialog.closeWith();

  /** Into the conversation: what follows is work, and belongs there. */
  const inChat = (line) => {
    close();
    engine.command(line).then((res) => res && res.error && toast(res.error, { tone: 'error' }));
  };

  async function press(it, button) {
    let line = it.line;
    if (it.tab) return void go(it.tab, true);
    if (it.open) return void (close(), openPlace(it.open));
    if (it.ask) {
      const value = await promptDialog({ title: it.ask.title, placeholder: it.ask.placeholder, confirm: it.ask.confirm });
      if (!value) return;
      line += value;
    }
    if (it.danger || isFinal(line)) {
      if (!(await confirmDialog({ title: `${it.label}?`, body: 'This cannot be undone.', confirm: it.label, danger: true }))) return;
    }
    if (it.turn) return void inChat(line);
    await tell(line, button);
    if (mine === opened && tab.line) read();
  }

  async function tell(line, button) {
    if (button) button.setAttribute('aria-busy', 'true');
    const res = await runQuietly(line);
    if (button) button.removeAttribute('aria-busy');
    const words = res.markdown.split('\n').map((l) => l.replace(/^[#>*\s-]+/, '').replace(/[*`\\]/g, '').trim()).find(Boolean);
    toast(words || (res.ok ? 'Done' : 'This did not work.'), { tone: res.ok ? undefined : 'error' });
    return res;
  }

  function fieldsEl(spec) {
    const inputs = spec.names.map((n) => h('input.field', { type: 'text', dir: 'auto', autocomplete: 'off', spellcheck: n.long ? 'true' : 'false', name: n.name, class: n.long ? 'long' : 'short', placeholder: n.placeholder, 'aria-label': n.label }));
    const send = h('button.btn', { type: 'submit' }, spec.send);
    const check = () => { send.disabled = !spec.optional && inputs.some((i) => !i.value.trim()); };
    const form = h('form.place-fields', { onsubmit: async (ev) => {
      ev.preventDefault();
      if (send.disabled) return;
      const line = spec.line(Object.fromEntries(inputs.map((i) => [i.name, i.value])));
      if (spec.turn) return void inChat(line);
      if (spec.shows) return void read(line);
      const res = await tell(line, send);
      if (!res.ok) return;
      for (const i of inputs) i.value = '';
      check();
      if (tab.line) read();
    } }, inputs, send);
    form.addEventListener('input', check);
    check();
    if (spec.open) return form;
    const opener = h('button.btn.sm', { type: 'button', onclick: () => { opener.replaceWith(form); inputs[0].focus(); } }, spec.button);
    return opener;
  }

  const listed = h('div.place-read', { 'aria-live': 'polite' });
  let drawn = '';
  const emptyEl = ([title, words]) => (tab.lead ? h('p.place-none', `${title}.`) : h('div.place-empty', icon(page.icon, 20), h('strong', title), h('p', words)));
  /** What needs something there is offered when there is something. */
  const offer = (some) => {
    for (const button of foot.querySelectorAll('[data-some]')) button.classList.toggle('hidden', !some);
    foot.classList.toggle('hidden', !foot.querySelector('button:not(.hidden), input'));
  };
  function show(res, done) {
    // The end often adds nothing: what one already points at stays.
    const now = JSON.stringify([res.ok, res.markdown.trim(), res.data]);
    if (now === drawn && listed.childElementCount && res.data.length) return;
    drawn = now;
    const topped = !!body.querySelector('.place-top');
    if (tab.empty && saysNothing(res)) {
      if (topped) clear(listed);
      else listed.replaceChildren(emptyEl(tab.empty));
      return offer(topped);
    }
    offer(true);
    const known = res.data.map((d) => factWords(d, res.markdown)).filter(Boolean);
    if (known.length) return void listed.replaceChildren(...known.map((rows) => h('dl.fields.place-facts.selectable', rows.map(([name, words]) => [h('dt', name), h('dd', words)]))));
    const mission = tab.top === 'mission' && res.data.find((d) => Array.isArray(d.criteria));
    const facts = mission ? [proofOf(mission)] : res.markdown.trim() ? res.data.filter(standsIn) : res.data;
    // Its goal and what it is checked by stand above already.
    if (mission && !factLists(facts[0]).length) clear(listed);
    else if (facts.length && factLists(facts[0]).length) listed.replaceChildren(factsView(facts, { whole: false, after: (r) => r.ok && mine === opened && tab.line && read() }));
    else if (res.markdown.trim()) {
      const view = markdownView();
      view.update(res.markdown, !done);
      listed.replaceChildren(view.el);
    } else if (done && res.ok && topped) clear(listed);
    else if (done) listed.replaceChildren(h('p.place-none', res.ok ? 'Nothing here right now.' : 'This could not be read.'));
    if (done && !res.ok && res.markdown) listed.prepend(h('div.notice.danger', icon('circle-alert', 16), h('span', 'This did not work.')));
  }

  async function read(line = tab.line) {
    const now = (round += 1);
    const chat = currentChat();
    const busy = chat && engine.isRunning(chat.id);
    // What is there stays until the new one comes.
    if (!listed.childElementCount) listed.replaceChildren(h('p.place-none', { role: 'status' }, busy ? 'Meccha is at work. It answers this at its next pause.' : 'Reading'));
    // What is there at once is drawn once; only what takes its time is shown as it comes.
    const began = performance.now();
    const res = await runQuietly(line, { tell: (part) => now === round && performance.now() - began > 400 && show({ ...part, ok: true }, false) });
    if (now !== round || mine !== opened) return;
    show(res, true);
    hold(false);
  }

  let held = 0;
  const hold = (on) => {
    clearTimeout(held);
    if (on) held = setTimeout(() => hold(false), 400);
    dialog.style.minHeight = on ? `${dialog.offsetHeight}px` : '';
  };

  function go(id, focus = false) {
    // Most is read at once: until then it stays as tall as it is, not small for a blink.
    hold(!!tab);
    tab = page.tabs.find((t) => t.id === id) || page.tabs[0];
    round += 1;
    drawn = '';
    clear(listed);
    for (const button of strip.children) {
      const here = button.dataset.tab === tab.id;
      button.setAttribute('aria-selected', String(here));
      button.tabIndex = here ? 0 : -1;
      if (here) {
        button.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        if (focus) button.focus();
      }
    }
    body.setAttribute('aria-label', tab.label);
    const lacking = tab.needs && !WHEN[tab.needs]();
    const top = !lacking && tab.top ? TOPS[tab.top](close) : null;
    clear(body).append(
      ...[
        tab.lead ? h('p.place-lead', tab.lead) : null,
        lacking ? h('div.place-empty', icon(page.icon, 20), h('strong', 'This chat has no mission'), h('p', 'A mission works towards a goal until it is reached, for hours if it takes that.'), h('button.btn.primary', { type: 'button', onclick: () => { close(); startMission(); } }, 'Start a mission')) : null,
        top ? h('div.place-top', top) : null,
        lacking ? null : listed,
      ].filter(Boolean)
    );
    const menu = (list) => showMenu(more, list.map((m) => (m.separator ? m : { label: m.label, danger: m.danger, run: () => (m.more ? menu(m.more) : press(m, more)) })));
    const more = !lacking && tab.more && h('button.btn.sm.quiet', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', onclick: () => menu(tab.more) }, 'More', icon('chevron-down', 12));
    clear(foot).append(
      ...[
        more,
        !lacking && tab.fields ? fieldsEl(tab.fields) : null,
        lacking ? null : h('div.place-buttons', (tab.buttons || []).filter((b) => !b.when || WHEN[b.when]()).map((b) => h('button.btn.sm', { type: 'button', class: b.kind || '', dataset: { ...(b.tip ? { tip: b.tip, tipSide: 'top' } : {}), ...(b.some ? { some: '' } : {}) }, onclick: (ev) => press(b, ev.currentTarget) }, b.label))),
      ].filter(Boolean)
    );
    offer(!!top);
    body.scrollTop = 0;
    if (!lacking && tab.line) read();
    else hold(false);
  }

  strip.append(...page.tabs.map((t) => h('button.place-tab', { type: 'button', role: 'tab', dataset: { tab: t.id }, 'aria-controls': 'place-body', onclick: () => go(t.id) }, t.label)));
  strip.addEventListener('keydown', (ev) => {
    const at = page.tabs.indexOf(tab);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: page.tabs.length - 1 }[ev.key];
    if (to == null) return;
    ev.preventDefault();
    if (page.tabs[to]) go(page.tabs[to].id, true);
  });

  // What Meccha asks meanwhile stands above the message box: the way there must be free.
  const known = new Set(waitingAsks().map((w) => w.ask.id));
  const off = [
    on('ask', (chatId) => {
      const chat = currentChat();
      if (chat && chatId === chat.id && (chat.asks || []).some((a) => !known.has(a.id))) close();
      else if (tab.top === 'asks') go(tab.id);
    }),
    on('chat', close),
  ];
  const dialog = openDialog({
    label: page.title,
    className: 'place',
    body: [h('header.place-head', h('h2', page.title), h('button.icon-btn', { type: 'button', 'data-tip': 'Close', onclick: close }, icon('x'))), strip, body, foot],
    onClose: () => {
      off.forEach((fn) => fn());
      if (opened === mine) opened = null;
    },
  });
  // As tall as what it holds. Another height comes in a short movement, from the lower edge.
  let tall = 0;
  let moving = null;
  const settle = () => {
    if (moving || !dialog.open) return;
    const now = dialog.offsetHeight;
    if (tall && now !== tall && !isCalm()) {
      moving = dialog.animate([{ height: `${tall}px` }, { height: `${now}px` }], { duration: 160, easing: 'cubic-bezier(0.2, 0, 0, 1)' });
      moving.onfinish = moving.oncancel = () => { moving = null; settle(); };
    }
    tall = now;
  };
  // Another window is no movement.
  const fresh = () => { tall = 0; settle(); };
  window.addEventListener('resize', fresh);
  off.push(() => window.removeEventListener('resize', fresh));
  new MutationObserver(settle).observe(dialog, { childList: true, subtree: true, attributes: true, characterData: true });
  tall = dialog.offsetHeight;
  opened = Object.assign(mine, { go, close });
  go(tabId || page.tabs[0].id, true);
}

/** 'mission', 'mission#held', 'rewind': where a command leads. */
export function openPlace(target) {
  const [page, tab] = String(target).split('#');
  if (page === 'rewind') openRewind();
  else openForm(page, tab);
}

export function installForms() {
  action({ id: 'needs.show', title: 'What needs you', group: 'Chat', icon: 'bell', keys: 'mod+shift+n', run: (tab) => openForm('needs', tab) });
  action({ id: 'mission.show', title: 'Mission', group: 'Chat', icon: 'rocket', run: (tab) => openForm('mission', tab) });
  action({ id: 'team.show', title: 'Helpers and team', group: 'Chat', icon: 'users', run: (tab) => openForm('team', tab) });
  action({ id: 'changes.show', title: 'Changes, review and commit', group: 'Chat', icon: 'file-diff', run: (tab) => openForm('changes', tab) });
  action({ id: 'context.show', title: 'What the model has in view, tokens used', group: 'Chat', icon: 'gauge', run: (tab) => openForm('memory', tab) });
  action({ id: 'rewind.show', title: 'Go back to an earlier point', group: 'Chat', icon: 'undo-2', when: () => !!currentChat(), run: () => openRewind() });
}
