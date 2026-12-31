// The conversation. Each message has a view that is told to update and only
// touches what changed; a reply that streams is drawn once per frame. Long
// chats open at the end: the messages in sight are built first, the rest while
// the window is idle.
import { state, currentChat, prefs, persist } from '../state.js';
import { on, emit } from '../bus.js';
import { action, getAction, runAction } from '../actions.js';
import { $, h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { focusHome, keepFocus } from '../ui/focus.js';
import { foxWorking } from '../brand.js';
import { fillComposer, focusComposer } from '../composer.js';
import * as engine from './engine.js';
import { markdownView, plainText } from './markdown.js';
import { copyButton } from './highlight.js';
import { giveWay } from './diff.js';
import { workGroup, describeStep, formatDuration, plural } from './tools.js';

let scroller;
let column;
let jump;
let spoken; // for screen readers: finished replies only
let trustBar;
let shown = null; // the chat on the page
let views = [];
let following = true; // the end stays in sight until the person scrolls away
let holdUntil = 0; // something was opened by hand: do not run to the end now
let lastTop = 0;
let lastFrame = 0;
let frameAsked = false;
let ticker = null;
const places = new Map(); // chat id → { index, offset }, only when not at the end
const dismissed = new Set(); // chats whose folder notice was put away
const openGroups = new WeakSet(); // first block of a run of work that is open

const smooth = () => document.documentElement.dataset.motion !== 'reduced';
const isLast = (msg) => !!shown && shown.messages[shown.messages.length - 1] === msg;

// ── Times ────────────────────────────────────────────────────────────────

const clock = (at) => new Date(at).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });

/** 14:02 today, "Yesterday 14:02", "12 Mar 14:02" before. */
export function timeText(at, now = Date.now()) {
  if (!at) return '';
  const day = (t) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((day(now) - day(at)) / 86400e3);
  if (days === 0) return clock(at);
  if (days === 1) return `Yesterday ${clock(at)}`;
  const sameYear = new Date(at).getFullYear() === new Date(now).getFullYear();
  return `${new Date(at).toLocaleDateString([], { day: 'numeric', month: 'short', ...(sameYear ? {} : { year: 'numeric' }) })} ${clock(at)}`;
}

const timeEl = (at) => (at ? h('time.msg-time.tnum', { datetime: new Date(at).toISOString(), dataset: { tip: new Date(at).toLocaleString([], { dateStyle: 'full', timeStyle: 'short' }) } }, timeText(at)) : null);

// ── What the person said ─────────────────────────────────────────────────

const FOLD_LINES = 14;
const FOLD_CHARS = 1400;

function attachmentEl(file) {
  const chip = () =>
    h('button.file-chip', { type: 'button', dataset: { tip: file.path }, onclick: () => openPath(file.path) }, icon(file.kind === 'folder' ? 'folder' : file.kind === 'image' ? 'image' : 'file-text', 16), h('span.truncate', file.name || file.path));
  if (file.kind !== 'image') return chip();
  const img = h('img', { alt: '' });
  const el = h('button.thumb', { type: 'button', 'aria-label': `Open ${file.name || 'picture'}`, dataset: { tip: file.name || file.path }, onclick: () => openPath(file.path) }, img);
  window.meccha
    .thumbnail({ path: file.path, size: 320 })
    .then((res) => {
      if (!res || !res.ok) return el.replaceWith(chip()); // moved or deleted since
      img.src = res.dataUrl;
      el.classList.add('ready');
      return null;
    })
    .catch(() => el.replaceWith(chip()));
  return el;
}

function userView(msg) {
  const el = h('article.msg.user', { 'aria-label': 'You' });
  return {
    el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      el.style.removeProperty('height');
      const text = msg.text || '';
      const files = msg.attachments || [];
      for (const row of [files.filter((f) => f.kind === 'image'), files.filter((f) => f.kind !== 'image')]) if (row.length) el.append(h('div.attachments', row.map(attachmentEl)));
      if (text) {
        const words = h('div.bubble-text.selectable', { dir: 'auto' }, text);
        const bubble = h('div.bubble', words);
        if (text.length > FOLD_CHARS || text.split('\n').length > FOLD_LINES) {
          bubble.classList.add('folded');
          const more = h('button.unfold', { type: 'button', 'aria-expanded': 'false' }, 'Show all');
          more.addEventListener('click', () => {
            const folded = bubble.classList.toggle('folded');
            more.textContent = folded ? 'Show all' : 'Show less';
            more.setAttribute('aria-expanded', String(!folded));
          });
          bubble.append(more);
        }
        el.append(bubble);
      }
      el.append(
        h(
          'div.msg-foot',
          timeEl(msg.at),
          text ? copyButton(() => text, { tip: 'Copy message' }) : null,
          text ? h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Edit and send again' }, onclick: () => fillComposer(text, { attachments: files }) }, icon('pencil', 14)) : null
        )
      );
    },
    update() {
      return false;
    },
    tick() {},
  };
}

// ── What Meccha answered ─────────────────────────────────────────────────

const replyText = (msg) => (msg.blocks || []).filter((b) => b.type === 'text').map((b) => b.text.trim()).filter(Boolean).join('\n\n');

/** Blocks → runs: a text on its own, or everything done between two texts. */
export function segments(blocks, { thinking = true } = {}) {
  const out = [];
  for (const block of blocks || []) {
    if (block.type === 'text') {
      if (block.text && block.text.trim()) out.push({ type: 'text', block });
    } else if (block.type === 'tool' || (block.type === 'thinking' && thinking && block.text)) {
      const last = out[out.length - 1];
      if (last && last.type === 'work') last.blocks.push(block);
      else out.push({ type: 'work', blocks: [block] });
    }
  }
  return out;
}

/** How many more characters to show after `dt` ms, so that bursts read as a flow. */
export function pace(left, dt) {
  if (left <= 0) return 0;
  if (left > 3000) return left; // came back to a window that was hidden
  return Math.min(left, Math.max(1, Math.ceil(left * (1 - Math.exp(-dt / 140)))));
}

function textPart(fresh) {
  const view = markdownView();
  let count = fresh ? 0 : -1; // -1: all of it at once
  return {
    type: 'text',
    el: view.el,
    /** Returns true while there is more to show. */
    update(part, { live, flush, dt }) {
      const text = part.block.text;
      if (count < 0 || flush || !smooth()) count = text.length;
      else count = Math.min(text.length, count + pace(text.length - count, dt));
      const code = text.charCodeAt(count - 1);
      if (code >= 0xd800 && code < 0xdc00 && count < text.length) count += 1;
      const more = count < text.length;
      view.update(more ? text.slice(0, count) : text, live || more);
      if (!live && !more) count = -1;
      return more;
    },
    tick() {},
  };
}

function workPart(first, root) {
  const group = workGroup({
    root,
    open: openGroups.has(first),
    onToggle: (open) => (open ? openGroups.add(first) : openGroups.delete(first)),
  });
  return {
    type: 'work',
    el: group.el,
    update(part, { live, agents }) {
      group.update(part.blocks, { live, agents });
      return false;
    },
    tick: (now) => group.tick(now),
  };
}

function replyView(msg, chat) {
  const body = h('div.reply-body');
  const extras = h('div.reply-extras');
  const foot = h('div.reply-foot');
  const el = h('article.msg.reply', { 'aria-label': 'Meccha' }, body, extras, foot);
  let parts = [];
  let endKey = '';
  let footKey = '';
  let changedAt = Date.now();
  let changeKey = '';

  const working = (fox, words) => {
    const key = `w:${fox}:${words}`;
    if (key === footKey) return;
    footKey = key;
    foot.className = 'reply-foot working';
    clear(foot).append(h('span.work-mark', fox ? foxWorking(18) : ''), h('span.work-words', words));
  };

  return {
    el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      el.style.removeProperty('height');
      this.update(0, !msg.done);
    },
    /** Returns true when it wants the next frame too. */
    update(dt = 0) {
      const live = !msg.done;
      const list = segments(msg.blocks, { thinking: prefs().showThinking });
      let more = false;
      list.forEach((part, i) => {
        const last = i === list.length - 1;
        if (parts[i] && parts[i].type !== part.type) for (const old of parts.splice(i)) old.el.remove();
        if (!parts[i]) {
          parts[i] = part.type === 'text' ? textPart(live) : workPart(part.blocks[0], chat.workspace);
          body.append(parts[i].el);
        }
        if (part.type === 'text') more = parts[i].update(part, { live: live && last && !!part.block.live, flush: !last, dt }) || more;
        else parts[i].update(part, { live: live && last, agents: msg.agents });
      });
      for (const old of parts.splice(list.length)) old.el.remove();
      el.classList.toggle('live', live);

      if (live) {
        const last = list[list.length - 1];
        const key = `${msg.blocks.length}:${last && last.type === 'text' ? last.block.text.length : ''}`;
        if (key !== changeKey) {
          changeKey = key;
          changedAt = Date.now();
        }
        const inLine = !!last && last.type === 'work';
        const quiet = Date.now() - changedAt > 2500;
        working(!inLine, msg.status || (!last || (quiet && !inLine) ? 'Thinking' : ''));
      } else if (!more) this.end();
      return more;
    },
    /** What stands under a finished reply. */
    end() {
      const last = isLast(msg);
      const key = [last, msg.stopped, msg.error, JSON.stringify(msg.failure || ''), (msg.denials || []).length, (msg.notes || []).length, !!msg.meta].join('|');
      if (key === endKey) return;
      endKey = key;
      footKey = '';
      const text = replyText(msg);
      keepFocus(el, () => {
        clear(extras).append(...[...endingEls(msg, chat, last)].filter(Boolean));
        foot.className = 'reply-foot msg-foot';
        foot.classList.toggle('last', last);
        clear(foot).append(...[text ? copyButton(() => text, { tip: 'Copy reply' }) : null, msg.meta || msg.model ? infoButton(msg) : null, timeEl(msg.endedAt || msg.startedAt)].filter(Boolean));
      });
    },
    tick(now) {
      if (msg.done) return;
      for (const part of parts) part.tick(now);
      this.update(0);
    },
  };
}

function infoButton(msg) {
  const button = h('button.icon-btn.sm', { type: 'button', 'aria-haspopup': 'dialog', 'aria-expanded': 'false', dataset: { tip: 'About this reply' } }, icon('info', 14));
  button.addEventListener('click', () => {
    if (button.popoverTargetElement) return; // open: the browser closes it
    const facts = replyFacts(msg);
    const copy = () => {
      window.meccha.clipboardWrite(facts.map((f) => f.join(': ')).join('\n'));
      about.hidePopover();
      toast('Details copied', { tone: 'ok' });
    };
    // Facts to read, not things to choose, so no menu.
    const about = h(
      'div.reply-about',
      { popover: 'auto', role: 'dialog', tabindex: '-1', 'aria-label': 'About this reply', 'aria-describedby': 'reply-facts' },
      h('dl.reply-facts.selectable', { id: 'reply-facts' }, facts.map(([name, value]) => h('div', h('dt', name), h('dd.tnum', value)))),
      h('button.btn.quiet.sm', { type: 'button', onclick: copy }, icon('copy', 14), 'Copy these details')
    );
    about.addEventListener('toggle', (ev) => {
      if (ev.newState !== 'closed') return;
      about.remove();
      button.popoverTargetElement = null;
      button.setAttribute('aria-expanded', 'false');
    });
    document.body.append(about);
    about.showPopover({ source: button });
    about.focus();
    button.setAttribute('aria-expanded', 'true');
    // Only after this click, which would close it again.
    setTimeout(() => about.isConnected && (button.popoverTargetElement = about));
  });
  return button;
}

const ENDINGS = { error_max_turns: 'Reached the limit of steps', error_max_budget: 'Reached the cost limit', error_max_budget_usd: 'Reached the cost limit', error_during_execution: 'An error' };

export function replyFacts(msg) {
  const meta = msg.meta || {};
  const use = meta.usage || {};
  const count = (value) => Number(value).toLocaleString();
  const duration = meta.durationMs || (msg.endedAt && msg.startedAt ? msg.endedAt - msg.startedAt : 0);
  const cached = (use.cache_read_input_tokens || 0) + (use.cache_creation_input_tokens || 0);
  return [
    msg.model && ['Model', msg.model],
    duration && ['Took', duration < 1000 ? 'Under a second' : formatDuration(duration)],
    meta.turns && ['Model calls', count(meta.turns)],
    (use.input_tokens || cached) && ['Tokens read', count((use.input_tokens || 0) + cached)],
    use.cache_read_input_tokens && ['From the cache', count(use.cache_read_input_tokens)],
    use.output_tokens && ['Tokens written', count(use.output_tokens)],
    meta.costUsd > 0 && ['Cost', `$${meta.costUsd < 0.01 ? meta.costUsd.toFixed(4) : meta.costUsd.toFixed(2)}`],
    ENDINGS[meta.subtype] && ['Ended by', ENDINGS[meta.subtype]],
  ].filter(Boolean);
}

// ── How a reply ended ────────────────────────────────────────────────────

function* endingEls(msg, chat, last) {
  if (!msg.blocks.length && !msg.failure && !msg.stopped) yield h('p.reply-empty', 'Meccha finished without writing a reply.');
  const failure = msg.failure || (msg.error && !msg.stopped ? { title: 'The reply ended with an error', detail: '' } : null);
  if (failure) yield failureEl(failure, msg, chat, last);
  if ((msg.denials || []).length && last) yield denialsEl(msg.denials, chat);
  if (msg.stopped) {
    yield h(
      'div.reply-stopped',
      icon('circle-stop', 14),
      h('span', msg.blocks.length ? 'Stopped before it was finished' : 'Stopped before it began'),
      last ? h('button.btn.quiet.sm', { type: 'button', onclick: () => (msg.blocks.length ? goOn(chat) : tryAgain(msg, chat)) }, msg.blocks.length ? 'Continue' : 'Try again') : null
    );
  }
  const notes = (msg.notes || []).filter((line) => line && line.trim());
  if (notes.length) yield disclosure(plural(notes.length, 'note from Meccha', 'notes from Meccha'), () => h('pre.reply-notes.selectable', notes.join('\n')));
}

function disclosure(label, build) {
  const button = h('button.disclosure', { type: 'button', 'aria-expanded': 'false' }, h('span', label), h('span.work-step-chevron', icon('chevron-right', 14)));
  let content = null;
  button.addEventListener('click', () => {
    const open = button.getAttribute('aria-expanded') !== 'true';
    button.setAttribute('aria-expanded', String(open));
    if (open) button.after((content = build()));
    else content.remove();
  });
  return h('div.disclosed', button);
}

// The button that was pressed goes away; the message box is where to go on.
function goOn(chat) {
  engine.send('Continue.', { chatId: chat.id });
  focusHome();
}

/** A failed reply gives its place to the new try; one that did work stays. */
function tryAgain(msg, chat) {
  if (engine.isRunning(chat.id)) return;
  const at = chat.messages.indexOf(msg);
  const asked = chat.messages[at - 1];
  if (at < 1 || !asked || asked.role !== 'user') return;
  if (!msg.blocks.length && at === chat.messages.length - 1) chat.messages.splice(at - 1, 2);
  engine.send(asked.text, { chatId: chat.id, attachments: asked.attachments || [] });
  focusHome();
}

function failureEl(failure, msg, chat, last) {
  // title and detail are for the person, raw is what the CLI or the server said.
  // failure.action: an action's id, or { id, label, arg }.
  const wanted = typeof failure.action === 'string' ? { id: failure.action } : failure.action;
  const known = wanted && getAction(wanted.id || wanted.action);
  return h(
    'div.notice.danger.reply-failure',
    { role: 'alert' },
    icon('circle-alert', 16),
    h('div.grow', h('div.failure-title', failure.title || 'The reply failed'), failure.detail ? h('div.failure-detail.selectable', failure.detail) : null, failure.raw && failure.raw !== failure.detail ? disclosure('Details', () => h('pre.reply-notes.selectable', failure.raw)) : null),
    last
      ? h(
          'div.failure-actions',
          known ? h('button.btn.sm', { type: 'button', onclick: () => runAction(known.id, ...(wanted.arg == null ? [] : [wanted.arg])) }, wanted.label || known.title) : null,
          h('button.btn.sm', { type: 'button', onclick: () => tryAgain(msg, chat) }, 'Try again')
        )
      : null
  );
}

const REFUSED = { command: 'Run', edit: 'Edit', create: 'Write', read: 'Read', page: 'Open', web: 'Search the web for', search: 'Search for', find: 'Look for', agent: 'Start a helper:', skill: 'Use the skill' };

/** All of what a yes would let through, uncut: nobody can agree to what they do not see. */
function wholeCall({ tool, input }) {
  if (!input || typeof input !== 'object') return '';
  if (typeof input.command === 'string') return input.command;
  return /^mcp__/.test(tool) ? JSON.stringify(input, null, 2) : '';
}

function denialsEl(denials, chat) {
  const excluded = new Map(); // denial -> the line that says a yes does not cover it
  const row = (d) => {
    const step = describeStep({ type: 'tool', name: d.tool, input: d.input, summary: d.summary, status: 'denied', result: '' }, chat.workspace);
    const whole = wholeCall(d);
    const short = whole && whole.length <= 80 && !/[\r\n]/.test(whole);
    const target = step.kind === 'command' ? (short ? whole : '') : step.target;
    return h('li', icon(step.icon, 14), h('div.refused', h('div.refused-what', h('span', step.kind === 'command' && !short ? 'Run this command' : REFUSED[step.kind] || step.live.replace(/^Using/, 'Use')), target ? h('span.target', { class: step.mono ? 'mono' : '', dir: step.mono ? 'ltr' : 'auto' }, target) : null), whole && !short ? h('pre.refused-call', { dir: 'ltr', tabindex: '0' }, whole) : null, d.reason && !/ requires approval$/.test(d.reason) ? h('div.refused-why', d.reason) : null, excluded.get(d)));
  };
  for (const d of denials) excluded.set(d, h('div.refused-why', { hidden: true }, 'Not covered by "Allow and continue"'));
  const actions = h('div.refusal-actions');
  const hint = h('p.refusal-hint');
  const list = h('ul.selectable', denials.slice(0, 6).map(row));
  let seen = Math.min(6, denials.length); // a yes covers only what is on the page
  let rules = [];
  let more = null;
  if (denials.length > seen) {
    more = h('button.unfold', { type: 'button' }, `Show all ${denials.length}`);
    more.addEventListener('click', () => {
      const rows = denials.slice(seen).map(row);
      seen = denials.length;
      list.append(...rows);
      giveWay(more, rows[0]);
      draw();
    });
  }
  const card = h('section.refusal', { 'aria-label': 'Not allowed' }, h('div.refusal-title', icon('shield-alert', 16), h('span', denials.length === 1 ? 'Meccha was not allowed to do this' : `Meccha was not allowed to do ${denials.length} things`)), list, more, hint, actions);

  const button = (label, run, cls = '') => h('button.btn.sm', { type: 'button', class: cls, onclick: run }, label);
  const others = (cls) => [button('Change permissions', () => runAction('mode.pick'), cls), button('Open Terminal', () => runAction('view.terminal'), cls)];
  const draw = () => {
    const allowed = denials.filter((_, i) => i < seen && rules[i]);
    if (!allowed.length) {
      hint.textContent = 'This cannot be allowed for one reply only. Change the permissions, or ask for it in Terminal, where Meccha asks you before it acts.';
      actions.replaceChildren(...others(''));
      return;
    }
    const all = allowed.length === denials.length;
    const open = denials.length - seen;
    denials.forEach((d, i) => (excluded.get(d).hidden = !!rules[i]));
    hint.textContent = all ? 'Allowing it counts for the next reply only.' : `${plural(allowed.length, 'of these can', 'of these can')} be allowed for the next reply. ${open ? `${plural(open, 'more is', 'more are')} not shown yet.` : 'The rest needs other permissions.'}`;
    actions.replaceChildren(
      button('Allow and continue', async (ev) => {
        const yes = ev.currentTarget;
        yes.disabled = true;
        const res = await engine.allowAndContinue(chat.id, allowed);
        if (!res || !res.error) {
          focusHome();
          return;
        }
        yes.disabled = false;
        yes.focus();
        toast(res.error, { tone: 'error' });
      }),
      ...others('quiet')
    );
  };
  draw();
  if (typeof engine.allowAndContinue === 'function') {
    import('./rules.js').then(
      ({ ruleFor }) => {
        rules = denials.map((d) => ruleFor(d));
        draw();
      },
      () => {}
    );
  }
  return card;
}

// ── The folder is not trusted ────────────────────────────────────────────

function drawTrust() {
  const show = !!shown && shown.untrusted && !dismissed.has(shown.id);
  trustBar.hidden = !show;
  if (!show) {
    keepFocus(trustBar, () => clear(trustBar));
    return;
  }
  if (trustBar.firstChild) return;
  const put = h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Not now' } }, icon('x', 14));
  put.addEventListener('click', () => {
    dismissed.add(shown.id);
    drawTrust();
  });
  trustBar.append(
    h('div.notice.warn', { role: 'status' }, icon('shield-question-mark', 16), h('div.grow', h('strong', 'This folder is not trusted yet. '), 'Its settings, skills, helpers and connectors stay off until you trust it. Its written instructions are read with caution.'), h('button.btn.sm', { type: 'button', onclick: () => runAction('folder.trust') }, 'Trust folder'), put)
  );
}

async function trustFolder() {
  const path = (currentChat() || {}).workspace || state.activeWorkspace;
  const res = await window.meccha.folderTrust(path);
  if (!res || !res.ok) {
    toast((res && res.error) || 'The folder could not be trusted. Try again.', { tone: 'error' });
    return false;
  }
  for (const chat of Object.values(state.chats)) {
    if (chat.workspace !== path || !chat.untrusted) continue;
    chat.untrusted = false;
    emit('trust', chat.id);
  }
  persist();
  toast('Folder trusted. Its settings, skills, helpers and connectors load with your next message.', { tone: 'ok' });
  return true;
}

// ── Files ────────────────────────────────────────────────────────────────

const absolute = (path, root) => (/^([a-z]:)?[\\/]/i.test(path) || path.startsWith('~') || !root ? path : `${root.replace(/[\\/]+$/, '')}${root.includes('\\') ? '\\' : '/'}${root.includes('\\') ? path.replace(/\//g, '\\') : path}`);

async function openPath(path, reveal = false) {
  const full = absolute(path, shown && shown.workspace);
  if (reveal) {
    window.meccha.showItem(full);
    return;
  }
  const res = await window.meccha.openFile({ path: full });
  if (res && res.ok === false) toast(res.error || 'The file could not be opened. It may have been moved or deleted.', { tone: 'error' });
}

// ── Scrolling ────────────────────────────────────────────────────────────

const distance = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;

function toEnd() {
  scroller.scrollTop = scroller.scrollHeight;
  lastTop = scroller.scrollTop;
}

function drawJump() {
  const show = !!shown && !following && distance() > 160;
  if (jump.classList.contains('shown') === show) return;
  jump.classList.toggle('shown', show);
  jump.inert = !show;
}

let placeTimer = null;
function rememberPlace() {
  clearTimeout(placeTimer);
  if (!shown || !scroller.clientHeight) return;
  if (following) {
    places.delete(shown.id);
    return;
  }
  const top = scroller.getBoundingClientRect().top;
  // The message at the top edge, found by halving.
  let low = 0;
  let high = views.length - 1;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (views[mid].el.getBoundingClientRect().bottom > top) high = mid;
    else low = mid + 1;
  }
  if (views[low]) places.set(shown.id, { index: low, offset: top - views[low].el.getBoundingClientRect().top });
}

function onScroll() {
  const top = scroller.scrollTop;
  const left = distance();
  // Only a move up is the person leaving the end; growth below is not.
  if (top < lastTop - 1 && left > 4) following = false;
  if (left <= 4 || (top > lastTop && left < 32)) following = true;
  lastTop = top;
  drawJump();
  clearTimeout(placeTimer);
  placeTimer = setTimeout(rememberPlace, 200);
}

/** Move towards the end; returns true while there is some way to go. */
function follow(dt) {
  if (!following || performance.now() < holdUntil) return false;
  const left = distance();
  if (left < 1) return false;
  if (!smooth() || left > scroller.clientHeight * 1.5) toEnd();
  else {
    scroller.scrollTop += Math.max(1, left * (1 - Math.exp(-dt / 50)));
    lastTop = scroller.scrollTop;
  }
  return distance() >= 1;
}

// ── Drawing ──────────────────────────────────────────────────────────────

const dirty = new Set();

function ask() {
  if (frameAsked) return;
  frameAsked = true;
  requestAnimationFrame(frame);
}

function frame(now) {
  frameAsked = false;
  const dt = Math.min(100, now - lastFrame || 16);
  lastFrame = now;
  for (const view of [...dirty]) {
    if (!view.filled) {
      dirty.delete(view);
      continue;
    }
    if (!view.update(dt)) dirty.delete(view);
  }
  const moving = follow(dt);
  drawJump();
  if (dirty.size || moving) ask();
  else lastFrame = 0;
}

const touch = (view) => {
  if (!view) return;
  dirty.add(view);
  ask();
};

/** Room for a message that is not built yet, close to what it will need. */
function guess(msg) {
  const lines = (text) => String(text || '').split('\n').reduce((sum, l) => sum + 1 + Math.floor(l.length / 95), 0);
  if (msg.role === 'user') return 60 + Math.min(12, lines(msg.text)) * 24 + ((msg.attachments || []).length ? 90 : 0);
  return 70 + segments(msg.blocks).reduce((sum, s) => sum + (s.type === 'text' ? lines(s.block.text) * 25 : 34), 0);
}

let waiting = []; // views still to be built, nearest to the end last
let idle = 0;
let watcher = null;

function fill(view) {
  if (view.filled) return;
  if (watcher) watcher.unobserve(view.el);
  view.fill();
}

function fillWhenIdle() {
  idle = requestIdleCallback(
    (deadline) => {
      idle = 0;
      do {
        const view = waiting.pop();
        if (!view) break;
        fill(view);
      } while (waiting.length && deadline.timeRemaining() > 6);
      if (following) toEnd();
      if (waiting.length) fillWhenIdle();
    },
    { timeout: 400 }
  );
}

const makeView = (msg, chat) => (msg.role === 'user' ? userView(msg) : replyView(msg, chat));

function show(chat) {
  if (shown) rememberPlace();
  cancelIdleCallback(idle);
  if (watcher) watcher.disconnect();
  dirty.clear();
  shown = chat;
  views = [];
  waiting = [];
  clear(column);
  $('transcript').classList.toggle('hidden', !chat);
  clear(trustBar);
  drawTrust();
  startTicking();
  if (!chat) return;

  views = chat.messages.map((msg) => makeView(msg, chat));
  const place = places.get(chat.id);
  const at = place && views[place.index] ? place.index : views.length - 1;
  following = !place;

  // Everything has its room at once; what is in sight is built now.
  const room = Math.max(1600, scroller.clientHeight * 2);
  let used = 0;
  const near = new Set();
  const order = place ? [...views.keys()].slice(at).concat([at - 1, at - 2, at - 3].filter((i) => i >= 0)) : [...views.keys()].reverse();
  for (const i of order) {
    if (used > room && near.size > 2) break;
    near.add(i);
    used += guess(chat.messages[i]);
  }
  views.forEach((view, i) => {
    if (near.has(i)) view.fill();
    else {
      // The same room before and after it is built: nothing moves until it is
      // close enough to be laid out, and then the browser keeps the place.
      const height = guess(view.msg);
      view.el.classList.add('far');
      view.el.style.height = `${height}px`;
      view.el.style.containIntrinsicHeight = `auto ${height}px`;
      waiting.push(view);
    }
  });
  column.append(...views.map((v) => v.el));
  if (following) toEnd();
  else {
    scroller.scrollTop = 0;
    scroller.scrollTop = views[at].el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + place.offset;
    lastTop = scroller.scrollTop;
  }
  if (waiting.length) {
    watcher = new IntersectionObserver((entries) => {
      for (const entry of entries) if (entry.isIntersecting) fill(views.find((v) => v.el === entry.target) || { filled: true });
    }, { root: scroller, rootMargin: '1200px' });
    for (const view of waiting) watcher.observe(view.el);
    fillWhenIdle();
  }
  drawJump();
}

/** Bring the page in line with the chat's list of messages. */
function sync() {
  const list = shown.messages;
  const same = views.findIndex((v, i) => v.msg !== list[i]);
  if (same >= 0) for (const old of views.splice(same)) {
    dirty.delete(old);
    old.el.remove();
  }
  const before = views[views.length - 1];
  for (const msg of list.slice(views.length)) {
    const view = makeView(msg, shown);
    view.fill();
    view.el.classList.add('new');
    views.push(view);
    column.append(view.el);
    touch(view);
  }
  if (before && before !== views[views.length - 1]) for (const v of views.slice(-4)) touch(v); // no longer the last
}

function onMessage({ chatId, msg, added }) {
  if (!shown || shown.id !== chatId) return;
  if (added || views.length !== shown.messages.length) {
    sync();
    if (added) {
      following = true;
      holdUntil = 0;
      if (msg.role === 'assistant' && !msg.done && state.view === 'chat') spoken.textContent = 'Meccha is working';
    }
    startTicking();
  }
  for (let i = views.length - 1; i >= 0; i -= 1) {
    if (views[i].msg !== msg) continue;
    touch(views[i]);
    break;
  }
}

function startTicking() {
  clearInterval(ticker);
  ticker = null;
  if (!shown || !shown.messages.some((m) => m.role === 'assistant' && !m.done)) return;
  ticker = setInterval(() => {
    const now = Date.now();
    let live = false;
    for (const view of views.slice(-6)) {
      if (view.msg.role !== 'assistant' || view.msg.done) continue;
      live = true;
      view.tick(now);
    }
    if (!live) startTicking();
  }, 1000);
}

/** For find.js: the messages on the page, and staying at one of them. */
export const page = {
  chat: () => shown,
  views: () => views,
  scroller: () => scroller,
  fill,
  hold(on) {
    holdUntil = on ? Infinity : 0;
    if (on) following = false;
    else following = following || distance() <= 4;
    drawJump();
  },
};

export function installTranscript() {
  trustBar = h('div.trust-bar', { hidden: true });
  column = h('div.transcript-column');
  scroller = h('div.transcript-scroll', { tabindex: '0', role: 'region', 'aria-label': 'Conversation' }, column);
  jump = h('button.btn.jump', { type: 'button', inert: true }, icon('arrow-down', 14), 'Jump to latest');
  spoken = h('div.sr-only', { 'aria-live': 'polite' });
  $('transcript').append(trustBar, h('div.transcript-frame', scroller, jump), spoken);

  scroller.addEventListener('scroll', onScroll, { passive: true });
  jump.addEventListener('click', () => {
    following = true;
    holdUntil = 0;
    if (distance() > scroller.clientHeight * 2 || !smooth()) toEnd();
    ask();
    drawJump();
    focusComposer();
  });
  column.addEventListener('open-file', (ev) => openPath(ev.detail.path, ev.detail.reveal));
  // Opening something is reading: the page must not run away from it.
  column.addEventListener(
    'click',
    (ev) => {
      if (!(ev.target instanceof Element) || !ev.target.closest('[aria-expanded], .unfold, .diff-fold')) return;
      holdUntil = performance.now() + 250;
      setTimeout(() => {
        following = distance() <= 4;
        drawJump();
      }, 60);
    },
    true
  );
  new ResizeObserver(() => {
    if (following && performance.now() >= holdUntil) {
      if (shown && shown.messages.some((m) => m.done === false)) ask();
      else toEnd();
    }
    drawJump();
  }).observe(column);
  new ResizeObserver(() => {
    if (following) toEnd();
    drawJump();
  }).observe(scroller);

  action({ id: 'folder.trust', title: 'Trust this folder', group: 'Folder', icon: 'shield-check', when: () => Object.values(state.chats).some((c) => c.untrusted && c.workspace === state.activeWorkspace), run: trustFolder });
  action({
    id: 'reply.copy',
    title: 'Copy the last reply',
    group: 'Chat',
    icon: 'copy',
    when: () => state.view === 'chat' && !!shown && shown.messages.some((m) => m.role === 'assistant' && replyText(m)),
    run: () => {
      const last = [...shown.messages].reverse().find((m) => m.role === 'assistant' && replyText(m));
      window.meccha.clipboardWrite(replyText(last));
      toast('Reply copied', { tone: 'ok' });
    },
  });

  // Once every part has added its actions: what a failed reply offers depends on them.
  queueMicrotask(() => (shown && shown === currentChat() ? null : show(currentChat())));
  on('chat', (chat) => {
    if (chat && shown === chat) sync();
    else show(chat);
  });
  on('message', onMessage);
  on('trust', (chatId) => {
    if (shown && shown.id === chatId) drawTrust();
  });
  on('prefs', ({ key }) => {
    if (key === 'showThinking') show(shown);
  });
  on('view', (view) => {
    if (view === 'chat' && shown && following) toEnd();
  });
  on('finished', ({ chatId, msg }) => {
    if (!shown || shown.id !== chatId || state.view !== 'chat') return;
    const text = replyText(msg);
    spoken.textContent = msg.stopped ? 'The reply was stopped.' : text ? `Meccha replied: ${plainText(text).slice(0, 1200)}` : 'The reply failed.';
  });
}
