// The conversation. Each message has a view that is told to update and only
// touches what changed; a reply that streams is drawn once per frame. Of a
// long chat only the messages in sight and near it are built.
import { state, baseName, currentChat, prefs, persist, setPlace, setPref } from '../state.js';
import { atWork } from '../activity.js';
import { crewButton } from '../crew.js';
import { looking, pageChat } from '../look.js';
import { openLook } from '../look-view.js';
import { nameWords, wordsIn, wordsOf, wordsSum } from './words.js';
import { on, emit } from '../bus.js';
import { action, getAction, runAction } from '../actions.js';
import { $, h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { showMenu } from '../ui/menu.js';
import { focusHome, keepFocus } from '../ui/focus.js';
import { workingFox } from '../fox.js';
import { fillComposer, focusComposer } from '../composer.js';
import * as engine from './engine.js';
import { markdownView, plainText } from './markdown.js';
import { accountOf } from './account.js';
import { basisEl, basisOf } from './basis.js';
import { copyButton } from './highlight.js';
import { giveWay } from './diff.js';
import { worksElsewhere } from '../sessions.js';
import { foxDoes, workLine } from './working.js';
import { aloudButton } from '../aloud.js';
import { answerText, isEcho, isPlain, simplerWords } from './describe.js';
import { workGroup, describeStep, formatDuration, isStepOpen, plural } from './tools.js';
import { chatPictures } from './pictures.js';
import { commandText, commandView } from './command.js';
import { ICONS, filesOfReply, madeIn, showFile } from '../made.js';
import { fileMenu, installFileNames, openOutside } from './file-names.js';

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
const dismissed = new Set(); // chats whose folder notice was put away
const helperPlaces = new Map(); // where a helper's session was scrolled to: not saved
const openGroups = new WeakSet(); // first block of a run of work that is open

const smooth = () => document.documentElement.dataset.motion !== 'reduced';
const isLast = (msg) => !!shown && shown.messages[shown.messages.length - 1] === msg;

// ── Times ────────────────────────────────────────────────────────────────

const written = (how) => { const as = new Intl.DateTimeFormat([], how); return (at) => as.format(at); };
const clock = written({ hour: 'numeric', minute: '2-digit' });
const dayOf = written({ day: 'numeric', month: 'short' });
const dayAndYear = written({ day: 'numeric', month: 'short', year: 'numeric' });
const inFull = written({ dateStyle: 'full', timeStyle: 'short' });

/** 14:02 today, "Yesterday 14:02", "12 Mar 14:02" before. */
export function timeText(at, now = Date.now()) {
  if (!at) return '';
  const day = (t) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((day(now) - day(at)) / 86400e3);
  if (days === 0) return clock(at);
  if (days === 1) return `Yesterday ${clock(at)}`;
  const sameYear = new Date(at).getFullYear() === new Date(now).getFullYear();
  return `${(sameYear ? dayOf : dayAndYear)(at)} ${clock(at)}`;
}

const timeEl = (at) => (at ? h('time.msg-time.tnum', { datetime: new Date(at).toISOString(), dataset: { tip: inFull(at) } }, timeText(at)) : null);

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

/** What was said: files, then the words, long ones folded. */
function saidEls({ text = '', attachments = [] }) {
  const out = [attachments.filter((f) => f.kind === 'image'), attachments.filter((f) => f.kind !== 'image')].filter((row) => row.length).map((row) => h('div.attachments', row.map(attachmentEl)));
  if (!text) return out;
  const bubble = h('div.bubble', h('div.bubble-text.selectable', { dir: 'auto' }, text));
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
  return [...out, bubble];
}

/** What was sent beside the person's own words, when Meccha made them clearer (/polish). */
const clearerEl = ({ clearer }) => (clearer ? h('p.said-clearer.selectable', { dir: 'auto' }, h('span', 'Also sent in clearer words: '), clearer) : null);

function userView(msg, chat) {
  const brief = !!msg.brief;
  const el = h('article.msg.user', { 'aria-label': brief ? 'What it was asked' : 'You' }, brief ? h('p.said-by', 'What it was asked') : null);
  const clearer = h('div');
  return {
    el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      el.style.removeProperty('height');
      const text = msg.text || '';
      const files = msg.attachments || [];
      el.append(...saidEls({ text, attachments: files }), clearer);
      this.update();
      el.append(
        h(
          'div.msg-foot',
          timeEl(msg.at),
          text ? copyButton(() => text, { tip: 'Copy message' }) : null,
          text && !chat.helper ? h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Edit and send again' }, onclick: () => fillComposer(text, { attachments: files }) }, icon('pencil', 14)) : null
        )
      );
    },
    update() {
      if (msg.clearer && !clearer.firstChild) clearer.append(clearerEl(msg));
      return false;
    },
    tick() {},
  };
}

// ── What Meccha answered ─────────────────────────────────────────────────

/** How the person wants to see what the model thinks: not at all, behind a line, or open. */
export const thoughts = () => ({ thinking: prefs().showThinking, open: prefs().openThoughts });

/** Blocks → runs: a text on its own, something the person put in, a thought that is shown open, or everything done between them. `from`: the first block that counts. */
export function segments(blocks, { thinking = true, open = false } = {}, from = 0) {
  const out = [];
  for (let i = from; i < (blocks || []).length; i += 1) {
    const block = blocks[i];
    if (block.type === 'text') {
      if (block.text && block.text.trim() && !isEcho(blocks, i)) out.push({ type: 'text', block });
    } else if (block.type === 'user') out.push({ type: 'said', block });
    else if (block.type === 'summary') out.push({ type: 'summary', block });
    else if (block.type === 'thinking' && thinking && open) {
      if (block.text && block.text.trim()) out.push({ type: 'thought', block });
    } else if (block.type === 'tool' || block.type === 'word' || (block.type === 'thinking' && thinking && block.text)) {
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

/** A message that went into the running work: said there, not as a new turn. */
function saidPart({ block }) {
  const clearer = h('div');
  return {
    type: 'said',
    block,
    el: h('div.said', { role: 'group', 'aria-label': block.note || 'You, while Meccha worked' }, saidEls(block), clearer, h('span.said-note', block.note || 'Added while Meccha worked')),
    update() {
      if (block.clearer && !clearer.firstChild) clearer.append(clearerEl(block));
      return false;
    },
    tick() {},
  };
}

const LONG_THOUGHT = 700;

/** What the model thinks, open to be read: its last lines while it thinks, its beginning after. */
function thoughtPart({ block }) {
  const label = h('span');
  const text = document.createTextNode('');
  const words = h('div.thought-words.selectable', { dir: 'auto' }, h('div', text));
  const more = h('button.unfold', { type: 'button', 'aria-expanded': 'false', hidden: true }, 'Show all');
  const el = h('div.thought', { role: 'group', 'aria-label': 'What it thought' }, h('div.thought-label', label), words, more);
  more.addEventListener('click', () => {
    const folded = el.classList.toggle('folded');
    more.textContent = folded ? 'Show all' : 'Show less';
    more.setAttribute('aria-expanded', String(!folded));
  });
  let ended = false;
  return {
    type: 'thought',
    block,
    el,
    update(part, { live }) {
      const now = block.text.trimStart();
      if (now.startsWith(text.data)) text.appendData(now.slice(text.data.length));
      else text.data = now;
      el.classList.toggle('thinks', live);
      const took = block.endedAt - block.startedAt;
      const said = live ? 'Thinking' : took >= 1000 ? `Thought for ${formatDuration(took)}` : 'Thought';
      if (label.textContent !== said) label.textContent = said;
      if (live || ended) return false;
      ended = true;
      const long = now.length > LONG_THOUGHT || now.split('\n').length > 9;
      more.hidden = !long;
      el.classList.toggle('folded', long);
      return false;
    },
    tick() {},
  };
}

export const SUMMED_UP = 'Meccha summed up the chat so far';

/** Meccha made room: what stands above is still here to read, and this is what it goes on with. */
function summaryPart({ block }) {
  return {
    type: 'summary',
    block,
    el: h('div.summed-up', { role: 'note' }, block.text ? disclosure(SUMMED_UP, () => h('pre.reply-notes.selectable', { dir: 'auto' }, block.text)) : h('span', SUMMED_UP)),
    update: () => false,
    tick() {},
  };
}

function workPart(first, chat, fox) {
  const group = workGroup({
    root: chat.workspace,
    fox,
    pictures: () => chatPictures(chat),
    open: openGroups.has(first),
    onToggle: (open) => (open ? openGroups.add(first) : openGroups.delete(first)),
  });
  return {
    type: 'work',
    el: group.el,
    update(part, { live, waits, agents, crew }) {
      group.update(part.blocks, { live, waits, agents, crew });
      return false;
    },
    tick: (now) => group.tick(now),
  };
}

/** What the line under a reply that runs offers, by workLine's `act`. A helper has its Stop in the bar above. */
const ACTS = {
  skip: { label: 'Skip the check', tip: 'Keep the answer as it is', run: engine.stop },
  stop: { label: 'Stop', tip: 'What is written stays', run: engine.stop },
  force: { label: 'End it by force', tip: 'Ends the step and what it started. What is written stays.', run: engine.endByForce },
};

function replyView(msg, chat) {
  const body = h('div.reply-body');
  const extras = h('div.reply-extras');
  const foot = h('div.reply-foot');
  const el = h('article.msg.reply', { 'aria-label': 'Meccha' }, msg.why ? h('p.reply-why', msg.why) : null, body, extras, foot);
  let parts = [];
  let list = []; // what the parts show
  let endKey = '';
  let footKey = '';
  let changedAt = Date.now();
  let changeKey = '';
  // One fox for all of the reply: it runs from line to line, and nods at the end.
  const fox = msg.done ? null : workingFox();
  let foxAt = '';
  const crew = msg.done ? null : crewButton('btn quiet sm');

  const working = (here, words, act = '') => {
    const key = `w:${here}:${act}:${words}`;
    if (key === footKey) return;
    const same = footKey.startsWith(`w:${here}:${act}:`) && foot.querySelector('.work-words');
    footKey = key;
    // Only the words: the fox goes on as it was.
    if (same) {
      same.textContent = words;
      return;
    }
    foot.className = 'reply-foot working tnum';
    clear(foot).append(h('span.work-mark', here ? fox.el : ''), h('span.work-words', words), crew.el, ACTS[act] && !chat.helper ? h('button.btn.sm', { type: 'button', dataset: { tip: ACTS[act].tip, tipSide: 'top' }, onclick: () => ACTS[act].run(chat.id) }, ACTS[act].label) : '');
  };

  return {
    el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      el.style.removeProperty('height');
      this.update(0);
    },
    /**
     * Returns true when it wants the next frame too. `tail`: only words were
     * added at the end since the last time, so only there is looked. A reply
     * may have thousands of steps.
     */
    update(dt = 0, { whole = false, tail = false } = {}) {
      const live = !msg.done;
      const was = tail && live && list[list.length - 1];
      const from = was ? msg.blocks.lastIndexOf(was.block || was.blocks[0]) : -1;
      const at = from < 0 ? 0 : list.length - 1; // the first part that may be other
      if (from >= 0) list = [...list.slice(0, at), ...segments(msg.blocks, thoughts(), from)];
      else {
        nameWords(chat, msg);
        list = segments(msg.blocks, thoughts());
      }
      const crowd = live && !chat.helper ? atWork(chat.live).helpers : 0;
      let more = false;
      const end = list[list.length - 1];
      const inLine = !!end && end.type === 'work';
      const place = !live ? '' : inLine ? `line ${list.length}` : 'foot';
      const waits = live && (chat.asks || []).length > 0;
      const runs = live && !!foxAt && place !== foxAt;
      if (runs) fox.leaves();
      foxAt = place;
      for (let i = at; i < list.length; i += 1) {
        const part = list[i];
        const last = i === list.length - 1;
        if (parts[i] && (parts[i].type !== part.type || (['said', 'summary', 'thought'].includes(part.type) && parts[i].block !== part.block))) for (const old of parts.splice(i)) old.el.remove();
        if (!parts[i]) {
          parts[i] = part.type === 'text' ? textPart(live) : part.type === 'said' ? saidPart(part) : part.type === 'summary' ? summaryPart(part) : part.type === 'thought' ? thoughtPart(part) : workPart(part.blocks[0], chat, fox);
          body.append(parts[i].el);
        }
        if (part.type === 'text') more = parts[i].update(part, { live: live && last && !!part.block.live, flush: !last || whole, dt }) || more;
        else if (part.type === 'thought') parts[i].update(part, { live: live && last && !!part.block.live });
        else if (part.type === 'work') parts[i].update(part, live && last ? { live: true, waits, agents: msg.agents, crew: crowd } : { live: false });
      }
      for (const old of parts.splice(list.length)) old.el.remove();
      el.classList.toggle('live', live);

      if (live) {
        const last = list[list.length - 1];
        const key = `${msg.blocks.length}:${last && last.type === 'text' ? last.block.text.length : ''}`;
        if (key !== changeKey) {
          changeKey = key;
          changedAt = Date.now();
        }
        const quiet = Date.now() - changedAt > 2500;
        const line = workLine(msg, { empty: !last, inLine, quiet, waits, agents: chat.live.agents, time: clock });
        fox.does(foxDoes(line, { waits, thinks: !!last && (last.type === 'thought' || (inLine && last.blocks.at(-1).type === 'thinking')) }));
        working(!inLine, line.words, line.act);
        crew.draw(chat.live);
        if (runs) fox.arrives();
      } else if (!more) this.end();
      return more;
    },
    /** What stands under a finished reply. */
    end() {
      const last = isLast(msg);
      const key = [last, last && worksElsewhere(chat), msg.stopped, msg.error, JSON.stringify(msg.failure || ''), (msg.denials || []).length, (msg.notes || []).length, (msg.skills || []).length, filesOfReply(madeIn(chat).files, msg).map((f) => f.path).join(), wordsIn(chat, msg).length, !!msg.meta, !!msg.restsOn].join('|');
      if (key === endKey) return;
      endKey = key;
      footKey = '';
      const text = answerText(msg);
      const nods = fox && last && !msg.stopped && !msg.error && !msg.failure;
      if (nods) fox.does('done');
      keepFocus(el, () => {
        clear(extras).append(...[...endingEls(msg, chat, last && !chat.helper)].filter(Boolean));
        foot.className = 'reply-foot msg-foot';
        foot.classList.toggle('last', last);
        foot.classList.toggle('ended', !!nods);
        clear(foot).append(...[nods ? h('span.work-mark', fox.el) : null, text ? copyButton(() => text, { tip: 'Copy the answer' }) : null, text ? aloudButton(msg, el) : null, msg.meta || msg.model ? infoButton(msg) : null, text && !isPlain(text) && !chat.helper && !worksElsewhere(chat) ? simplerButton(chat, msg) : null, timeEl(msg.endedAt || msg.startedAt)].filter(Boolean));
      });
    },
    tick(now) {
      if (msg.done) return;
      for (const part of parts) part.tick(now);
      this.update(0);
    },
  };
}

/** The answer once more in simpler words, below. The first one stays: it may be needed again. */
async function saySimpler(chat, msg) {
  const res = await engine.send(simplerWords(isLast(msg) ? '' : answerText(msg)), { chatId: chat.id, plain: true });
  if (res.error) toast(res.error, { tone: 'error' });
}

const simplerButton = (chat, msg) => h('button.btn.quiet.sm.simpler', { type: 'button', dataset: { tip: 'The same again in plain words, below this one', tipSide: 'top' }, onclick: () => saySimpler(chat, msg) }, 'Say it simpler');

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
  // What the person said no to themselves is not news to them.
  const answered = new Set(msg.blocks.filter((b) => b.decision).map((b) => b.id));
  const denials = (msg.denials || []).filter((d) => !answered.has(d.toolUseId));
  const account = accountOf(msg.account);
  if (account.length) yield accountEl(account);
  const basis = basisOf(msg.restsOn);
  if (basis) yield basisEl(basis, (id) => chat.messages.flatMap((m) => m.blocks || []).find((b) => b.type === 'tool' && b.id === id), chat.workspace);
  const words = wordsIn(chat, msg);
  if (words.length) yield h('button.disclosure.reply-words', { type: 'button', onclick: () => openLook('words', 'words') }, icon('message-square', 14), h('span', wordsSum(words)));
  if (denials.length && last) yield denialsEl(denials, chat);
  // One that a terminal works on has not stopped: the line over the message box says so.
  if (msg.stopped && !(last && worksElsewhere(chat))) {
    // What was asked is in the session, also when nothing of the answer is yet.
    const kept = msg.blocks.length || chat.sessionId || chat.ownSession;
    yield h(
      'div.reply-stopped',
      icon('circle-stop', 14),
      h('span', msg.blocks.length ? 'Stopped before it was finished' : 'Stopped before it began'),
      last ? h('button.btn.sm', { type: 'button', onclick: () => (kept ? goOn(chat) : tryAgain(msg, chat)) }, kept ? 'Continue' : 'Try again') : null
    );
  }
  const skills = chat.helper ? [] : msg.skills || [];
  if (skills.length) {
    yield h(
      'div.reply-skills',
      icon('blocks', 14),
      h('span', skills.length === 1 ? 'New skill' : 'New skills'),
      ...skills.map((name) => h('button.cmd-chip', { type: 'button', dataset: { tip: 'Put it in the message box' }, onclick: () => fillComposer(`/${name} `) }, `/${name}`)),
      h('span', `Meccha also opens ${skills.length === 1 ? 'it' : 'them'} by itself when the work calls for it.`)
    );
  }
  const files = chat.helper ? [] : filesOfReply(madeIn(chat).files, msg);
  if (files.length) yield filesEl(files);
  const notes = (msg.notes || []).filter((line) => line && line.trim());
  if (notes.length) yield disclosure(plural(notes.length, 'note from Meccha', 'notes from Meccha'), () => h('pre.reply-notes.selectable', notes.join('\n')));
}

const CHIPS = 4;
/** The files it made, each a way to it, and the way to all of them. */
function filesEl(files) {
  const few = files.length > CHIPS + 1 ? files.slice(0, CHIPS) : files;
  return h(
    'div.reply-files',
    icon('files', 14),
    h('span', `Made ${plural(files.length, 'file')}`),
    ...few.map((file) => h('button.file-chip', { type: 'button', dataset: { tip: file.path }, oncontextmenu: (ev) => { ev.preventDefault(); showMenu({ x: ev.clientX, y: ev.clientY }, fileMenu(file.path, { folder: file.kind === 'folder' })); }, onclick: () => (file.kind === 'folder' ? openOutside(file.path) : showFile(file.path)) }, icon(ICONS[file.sort], 14), h('span.truncate', file.name))),
    files.length > few.length ? h('button.btn.quiet.sm', { type: 'button', onclick: () => runAction('files.show') }, 'Show all') : null
  );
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
          msg.blocks.length ? h('button.btn.sm', { type: 'button', onclick: () => goOn(chat) }, 'Continue') : h('button.btn.sm', { type: 'button', onclick: () => tryAgain(msg, chat) }, 'Try again')
        )
      : null
  );
}

const accountEl = (groups) =>
  h('section.account', { 'aria-label': 'What Meccha did by itself' }, groups.map(({ title, rows }) => [
    h('h4', title),
    h('ul.selectable', rows.map((r) => h('li', icon(r.icon, 14), h('div', r.did ? h('span.account-did', `${r.did} `) : null, h('span', { dir: 'auto' }, r.what), r.more ? h('span.account-more', { dir: 'auto' }, r.more) : null)))),
  ]));

const REFUSED = { command: 'Run', edit: 'Edit', create: 'Write', read: 'Read', page: 'Open', web: 'Search the web for', search: 'Search for', find: 'Look for', agent: 'Start a helper:', skill: 'Use the skill' };

/** All of what was refused, uncut. */
function wholeCall({ tool, input }) {
  if (!input || typeof input !== 'object') return '';
  if (typeof input.command === 'string') return input.command;
  return /^mcp__/.test(tool) ? JSON.stringify(input, null, 2) : '';
}

function denialsEl(denials, chat) {
  const row = (d) => {
    const step = describeStep({ type: 'tool', name: d.tool, input: d.input, summary: d.summary, status: 'denied', result: '' }, chat.workspace);
    const whole = wholeCall(d);
    const short = whole && whole.length <= 80 && !/[\r\n]/.test(whole);
    const target = step.kind === 'command' ? (short ? whole : '') : step.target;
    return h('li', icon(step.icon, 14), h('div.refused', h('div.refused-what', h('span', step.kind === 'command' && !short ? 'Run this command' : REFUSED[step.kind] || step.live.replace(/^Using/, 'Use')), target ? h('span.target', { class: step.mono ? 'mono' : '', dir: step.mono ? 'ltr' : 'auto' }, target) : null), whole && !short ? h('pre.refused-call', { dir: 'ltr', tabindex: '0' }, whole) : null, d.reason && !/ requires approval$/.test(d.reason) ? h('div.refused-why', d.reason) : null));
  };
  const list = h('ul.selectable', denials.slice(0, 6).map(row));
  let more = null;
  if (denials.length > 6) {
    more = h('button.unfold', { type: 'button' }, `Show all ${denials.length}`);
    more.addEventListener('click', () => {
      const rows = denials.slice(6).map(row);
      list.append(...rows);
      giveWay(more, rows[0]);
    });
  }
  return h(
    'section.refusal',
    { 'aria-label': 'Not allowed' },
    h('div.refusal-title', icon('shield-alert', 16), h('span', denials.length === 1 ? 'Meccha was not allowed to do this' : `Meccha was not allowed to do ${denials.length} things`)),
    list,
    more,
    h('p.refusal-hint', 'The permissions of this chat refuse such steps without asking you.'),
    h('div.refusal-actions', h('button.btn.sm', { type: 'button', onclick: () => runAction('mode.pick') }, 'Change permissions'))
  );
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
  const res = await window.meccha.filesFind({ cwd: (shown && shown.workspace) || '', names: [full] }).catch(() => null);
  const file = res && res.ok && res.found[full];
  if (!file) toast(`${baseName(full)} is no longer there. It may have been moved, renamed or deleted.`, { tone: 'error' });
  else if (file.kind === 'folder') openOutside(file.path);
  else showFile(file.path);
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

const placeOf = (chat) => (chat.helper ? helperPlaces.get(chat.id) : state.places[chat.id]);
const keepPlace = (id, place) => (shown.helper ? (place ? helperPlaces.set(id, place) : helperPlaces.delete(id)) : setPlace(id, place));

let placeTimer = null;
function rememberPlace() {
  clearTimeout(placeTimer);
  if (!shown || !scroller.clientHeight) return;
  if (following) return void keepPlace(shown.id, null);
  const top = scroller.getBoundingClientRect().top;
  const low = firstBelow(top);
  if (views[low]) keepPlace(shown.id, { index: low, offset: Math.round(top - views[low].el.getBoundingClientRect().top) });
}

function onScroll() {
  const top = scroller.scrollTop;
  const left = distance();
  const far = Math.abs(top - lastTop) > scroller.clientHeight;
  // Only a move up is the person leaving the end; growth below is not.
  if (top < lastTop - 1 && left > 4) following = false;
  if (left <= 4 || (top > lastTop && left < 32)) following = true;
  lastTop = top;
  buildNear();
  if (far) drawParts();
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
    const tail = !view.changed;
    view.changed = false;
    if (!view.update(dt, { tail })) dirty.delete(view);
  }
  if (wanted) {
    wanted = false;
    buildNear();
  }
  const moving = follow(dt);
  drawJump();
  if (dirty.size || moving) ask();
  else lastFrame = 0;
}

/** Draw it in the next frame. `tail`: nothing but words at its end is new. */
const touch = (view, tail = false) => {
  if (!view) return;
  if (!tail) view.changed = true;
  dirty.add(view);
  ask();
};

/** Room for a message that is not built yet, close to what it will need. */
function guess(msg) {
  const lines = (text) => String(text || '').split('\n').reduce((sum, l) => sum + 1 + Math.floor(l.length / 95), 0);
  if (msg.role === 'command') return 90 + Math.min(20, lines(commandText(msg))) * 22;
  if (msg.role === 'user') return 60 + Math.min(12, lines(msg.text)) * 24 + ((msg.attachments || []).length ? 90 : 0);
  return 70 + segments(msg.blocks, thoughts()).reduce((sum, s) => sum + (s.type === 'text' ? lines(s.block.text) * 25 : s.type === 'thought' ? 40 + Math.min(9, lines(s.block.text)) * 21 : 34), 0);
}

// Only what is on the screen and near it is built, however long the chat. The
// rest is room of the right height; what was opened by hand there is
// remembered by its block (openGroups, openSteps), or stays built.

const AHEAD = 1.5; // screens built beyond the edge
const KEPT = 4; // screens after which a message is room again
const MANY = 120; // so many are built at most while the page keeps moving

const built = new Set();
let tidyTimer = null;

function fill(view) {
  if (view.filled) return;
  view.fill();
  built.add(view);
}

/** Room for a message that is not built. */
function leaveRoom(view, height) {
  view.room = height;
  view.el.style.height = `${height}px`;
}

/** The first message that ends below `y`, or the first of `all`, found by halving. */
function firstBelow(y, all = views, box = (view) => view.el) {
  let low = 0;
  let high = all.length - 1;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (box(all[mid]).getBoundingClientRect().bottom > y) high = mid;
    else low = mid + 1;
  }
  return low;
}

/** Build what is in sight now, and what is near while there is time in this frame. */
function buildNear() {
  if (!shown || !views.length || !scroller.clientHeight) return;
  const until = performance.now() + 5;
  const { top, bottom, height } = scroller.getBoundingClientRect();
  /** Builds those between the two heights that are not yet; false when there were none. */
  const build = (from, to, late = () => false) => {
    // First which, then build: every look at a height after a change is a layout.
    const some = [];
    for (let i = firstBelow(from); i < views.length; i += 1) {
      if (views[i].el.getBoundingClientRect().top >= to) break;
      if (!views[i].filled || views[i].el.classList.contains('far')) some.push(views[i]);
    }
    for (const view of some) {
      if (late()) return true;
      fill(view);
      view.el.classList.remove('far');
    }
    return some.length > 0;
  };
  // Real heights differ from the guess: more may come into sight.
  let changed = false;
  while (build(top, bottom)) changed = true;
  // One thing at a time: what is near waits for a frame that had nothing else to do.
  if (changed || build(top - height * AHEAD, bottom + height * AHEAD, () => performance.now() > until)) {
    wanted = true;
    ask();
  }
  stay();
  if (built.size > MANY) tidy();
  else tidySoon();
}
let wanted = false; // more is to be built in the next frame

// The browser skips the parts of a long reply that are far away (markdown.css)
// and sees only after a picture is drawn that one came into sight. Where a
// jump is longer than it looks ahead, that picture would be empty.
const sooner = new Set();
function drawParts() {
  const { top, bottom, height } = scroller.getBoundingClientRect();
  const had = sooner.size;
  for (let i = firstBelow(top); i < views.length && views[i].el.getBoundingClientRect().top < bottom; i += 1) {
    for (const { children } of views[i].el.querySelectorAll('.md')) {
      if (children.length < 24) continue;
      for (let n = firstBelow(top - height / 2, children, (el) => el); n < children.length && children[n].getBoundingClientRect().top < bottom + height / 2; n += 1) sooner.add(children[n]);
    }
  }
  if (sooner.size === had) return;
  for (const part of sooner) part.classList.add('sooner');
  drawParts(); // real heights differ from the guess: more may come into sight
}

/** Whoever is at the end stays there when heights change. */
function stay() {
  if (following && performance.now() >= holdUntil && !shown.messages.some((m) => m.done === false)) toEnd();
}

function tidySoon() {
  clearTimeout(tidyTimer);
  tidyTimer = setTimeout(tidy, 600);
}

/** What is far from the screen becomes room again, unless somebody is at it. */
function tidy() {
  clearTimeout(tidyTimer);
  if (!shown || !scroller.clientHeight) return;
  const { top, bottom, height } = scroller.getBoundingClientRect();
  const past = [...sooner].filter((part) => {
    const box = part.getBoundingClientRect();
    return !part.isConnected || box.bottom < top - height || box.top > bottom + height;
  });
  for (const part of past) {
    part.classList.remove('sooner');
    sooner.delete(part);
  }
  const marked = getSelection();
  const range = marked.rangeCount && !marked.isCollapsed ? marked.getRangeAt(0) : null;
  const away = [];
  for (const view of built) {
    if (view.msg.done === false || view.kept || dirty.has(view) || view === views[views.length - 1]) continue;
    const box = view.el.getBoundingClientRect();
    if (box.bottom > top - height * KEPT && box.top < bottom + height * KEPT) continue;
    if (view.el.contains(document.activeElement) || (range && range.intersectsNode(view.el))) continue;
    away.push([view, box.height]);
  }
  for (const [view, tall] of away) {
    const room = makeView(view.msg, shown);
    leaveRoom(room, tall);
    views[views.indexOf(view)] = room;
    view.el.replaceWith(room.el);
    built.delete(view);
  }
}

// A reply that is still being written keeps what is drawn of it while the
// person is at another chat: back there, only what came meanwhile is drawn.
const left = new Map(); // message → its view, of the last few chats
const LEFT = 4;

function leave() {
  for (const view of views) if (view.filled && view.msg.role === 'assistant' && view.msg.done === false) left.set(view.msg, view);
  while (left.size > LEFT) left.delete(left.keys().next().value);
}

/** The view of a message that was left, caught up with it; null when there is none. */
function comeBack(msg) {
  const view = left.get(msg);
  if (!view) return null;
  left.delete(msg);
  view.el.classList.remove('new', 'far');
  view.update(0, { whole: true });
  return view;
}

const makeView = (msg, chat) => (msg.role === 'user' ? userView(msg, chat) : msg.role === 'command' ? commandView(msg, chat) : replyView(msg, chat));

function show(chat) {
  if (shown) {
    rememberPlace();
    leave();
  }
  clearTimeout(tidyTimer);
  built.clear();
  dirty.clear();
  for (const part of sooner) part.classList.remove('sooner');
  sooner.clear();
  shown = chat;
  views = [];
  clear(column);
  $('transcript').classList.toggle('hidden', !chat);
  clear(trustBar);
  drawTrust();
  startTicking();
  if (!chat) return;
  if (!chat.helper) engine.readHelpers(chat);

  views = chat.messages.map((msg) => comeBack(msg) || makeView(msg, chat));
  for (const msg of left.keys()) if (msg.done) left.delete(msg);
  const place = placeOf(chat);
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
    if (view.filled) built.add(view);
    else if (near.has(i)) fill(view);
    else {
      // The same room before and after it is built: nothing moves until it is
      // close enough to be laid out, and then the browser keeps the place.
      leaveRoom(view, guess(view.msg));
    }
  });
  column.append(...views.map((v) => v.el));
  for (const view of built) if (view.msg.done === false) touch(view);
  if (following) toEnd();
  else {
    scroller.scrollTop = 0;
    scroller.scrollTop = views[at].el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + place.offset;
    lastTop = scroller.scrollTop;
  }
  buildNear();
  drawJump();
}

/** Bring the page in line with the chat's list of messages. */
function sync() {
  const list = shown.messages;
  const same = views.findIndex((v, i) => v.msg !== list[i]);
  if (same >= 0) for (const old of views.splice(same)) {
    dirty.delete(old);
    built.delete(old);
    old.el.remove();
  }
  const before = views[views.length - 1];
  for (const msg of list.slice(views.length)) {
    const view = makeView(msg, shown);
    fill(view);
    view.el.classList.add('new');
    views.push(view);
    column.append(view.el);
    touch(view);
  }
  if (before && before !== views[views.length - 1]) for (const v of views.slice(-4)) touch(v); // no longer the last
  tidySoon();
}

function onMessage({ chatId, msg, added, tail }) {
  if (!shown || shown.id !== chatId) return;
  if (added || views.length !== shown.messages.length) {
    sync();
    if (added) {
      following = true;
      holdUntil = 0;
      if (msg.role === 'assistant' && !msg.done) spoken.textContent = 'Meccha is working';
    }
    startTicking();
  }
  for (let i = views.length - 1; i >= 0; i -= 1) {
    if (views[i].msg !== msg) continue;
    touch(views[i], tail);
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
  /** The place of the message at the top edge. */
  inSight: () => firstBelow(scroller.getBoundingClientRect().top),
  /** Whether this step, or the run of steps that begins with it, was opened. */
  isOpen: (block) => openGroups.has(block) || isStepOpen(block),
  /** Built, but laid out only when it comes near. */
  fill(view) {
    if (view.filled) return;
    fill(view);
    view.el.classList.add('far');
    view.el.style.containIntrinsicHeight = `auto ${view.room}px`;
  },
  hold(on) {
    holdUntil = on ? Infinity : 0;
    if (on) following = false;
    else following = following || distance() <= 4;
    drawJump();
  },
};

export function installTranscript() {
  trustBar = h('div.trust-bar', { hidden: true });
  // What is said for a moment (toast) comes under the band, not over its words.
  new ResizeObserver(() => document.documentElement.style.setProperty('--band', `${trustBar.offsetHeight && trustBar.offsetHeight + 8}px`)).observe(trustBar);
  column = h('div.transcript-column');
  scroller = h('div.transcript-scroll', { tabindex: '0', role: 'region', 'aria-label': 'Chat' }, column);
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
  // What is copied has to be there, also what lies between the two ends far off the screen.
  document.addEventListener('copy', () => {
    const marked = getSelection();
    if (!shown || !marked.rangeCount || marked.isCollapsed) return;
    const range = marked.getRangeAt(0);
    for (const view of views) if (!view.filled && range.intersectsNode(view.el)) fill(view);
  }, true);
  column.addEventListener('open-file', (ev) => openPath(ev.detail.path, ev.detail.reveal));
  installFileNames(column);
  // Opening something is reading: the page must not run away from it.
  column.addEventListener(
    'click',
    (ev) => {
      if (!(ev.target instanceof Element) || !ev.target.closest('[aria-expanded], .unfold, .diff-fold')) return;
      const view = views.find((v) => v.el.contains(ev.target));
      if (view && ev.target.closest('.unfold, .diff-fold, .disclosure')) view.kept = true;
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
    buildNear();
    drawJump();
  }).observe(scroller);

  action({ id: 'folder.trust', title: 'Trust this folder', group: 'Folder', icon: 'shield-check', when: () => Object.values(state.chats).some((c) => c.untrusted && c.workspace === state.activeWorkspace), run: trustFolder });
  action({
    id: 'thoughts.toggle',
    title: 'Show or hide thoughts',
    group: 'View',
    icon: 'brain',
    run: () => {
      const on = !(prefs().showThinking && prefs().openThoughts);
      if (on) setPref('showThinking', true);
      setPref('openThoughts', on);
    },
  });
  action({
    id: 'reply.simpler',
    title: 'Say the last answer simpler',
    group: 'Chat',
    icon: 'message-square',
    when: () => !!shown && !shown.helper && !engine.isRunning(shown.id) && !worksElsewhere(shown) && !!shown.messages.length && !!answerText(shown.messages.at(-1)),
    run: () => saySimpler(shown, shown.messages.at(-1)),
  });
  action({
    id: 'reply.copy',
    title: 'Copy the last answer',
    group: 'Chat',
    icon: 'copy',
    when: () => !!shown && shown.messages.some((m) => m.role === 'assistant' && answerText(m)),
    run: () => {
      const last = [...shown.messages].reverse().find((m) => m.role === 'assistant' && answerText(m));
      window.meccha.clipboardWrite(answerText(last));
      toast('Answer copied', { tone: 'ok' });
    },
  });

  // Once every part has added its actions: what a failed reply offers depends on them.
  queueMicrotask(() => (shown && shown === currentChat() ? null : show(currentChat())));
  on('chat', () => {
    const chat = pageChat();
    if (chat && shown === chat) sync();
    else show(chat);
  });
  on('message', onMessage);
  // Another session comes on the page, or all of its messages did.
  on('look', (what) => {
    const chat = pageChat();
    $('transcript').classList.toggle('behind', ['task', 'words'].includes((looking() || {}).kind));
    if (chat !== shown || (what === 'whole' && chat.helper)) show(chat);
    else if (chat && chat.helper) touch(views[views.length - 1]);
  });
  on('made', (chatId) => shown && shown.id === chatId && views.forEach((view) => view.filled && touch(view)));
  // Who wrote to whom is known now, or there is more of it.
  on('words', ({ chatId }) => shown && (shown.parent || shown).id === chatId && views.forEach((view) => view.filled && touch(view)));
  on('look-message', ({ chat, msg }) => shown === chat && onMessage({ chatId: chat.id, msg }));
  on('sessions', () => touch(views[views.length - 1])); // a terminal began to work on it, or is done
  on('ask', (chatId) => shown && shown.id === chatId && views.length && touch(views[views.length - 1])); // the fox looks up
  // Messages came in front or behind: the person stays where they were reading.
  on('joined', ({ chatId, before }) => {
    if (!shown || shown.id !== chatId) return;
    rememberPlace();
    const place = state.places[chatId];
    if (place) setPlace(chatId, { ...place, index: Math.max(0, place.index + before) });
    const chat = shown;
    shown = null; // its place is known, and the views are of the old list
    show(chat);
    engine.readHelpers(chat, { again: true });
  });
  window.addEventListener('beforeunload', rememberPlace, { capture: true });
  on('trust', (chatId) => {
    if (shown && shown.id === chatId) drawTrust();
  });
  on('prefs', ({ key }) => {
    if (key !== 'showThinking' && key !== 'openThoughts') return;
    rememberPlace();
    const chat = shown;
    shown = null;
    show(chat);
  });
  on('finished', ({ chatId, msg }) => {
    if (!shown || shown.id !== chatId) return;
    if (msg.role === 'command') {
      const said = plainText(commandText(msg)).slice(0, 1200);
      spoken.textContent = `${msg.ok === false ? 'The command failed.' : 'The command is done.'} ${said}`;
      return;
    }
    const text = answerText(msg);
    spoken.textContent = msg.stopped ? 'The reply was stopped.' : text ? `Meccha replied: ${plainText(text).slice(0, 1200)}` : 'The reply failed.';
  });
}
