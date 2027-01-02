// Reading aloud: a reply, or what is marked. The program says how each
// sentence is spoken and who speaks it, Meccha's own voice or one of this
// computer, and the sentence being read is marked on the page. Nothing leaves
// the computer.
import { on, emit } from './bus.js';
import { currentChat, prefs, setPref } from './state.js';
import { action } from './actions.js';
import { voice } from './voice.js';
import { $, h, clear } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu, menuIsOpen } from './ui/menu.js';
import { toast } from './ui/toast.js';
import { renderMarkdown } from './chat/markdown.js';
import { answerBlocks } from './chat/describe.js';
import { pieces, placeOf } from './aloud/pieces.js';
import { SPEEDS, readyVoices, voiceFor, speak, hush, hold, goOn } from './aloud/voices.js';
import { own, offerOnce, setOwn, speakOwn, hushOwn, holdOwn, goOnOwn } from './aloud/own.js';

export const aloud = {
  on: false,
  paused: false,
  what: null, // the message that is read; null for marked text
  at: -1, // the sentence being said
  sentences: [],
};

let run = 0; // each reading has a number: what an ended one still says is not heard
let places = [];
let again = null; // finds the text on the page once more, after it was drawn anew
let held = []; // the sentences given to the voice
const shownIn = new WeakMap(); // message → its element, held weakly: messages stay, and what is far from the screen has to go
const changed = () => emit('aloud', aloud);

// ── The sentence on the page ─────────────────────────────────────────────

const mark = (name, range) => {
  if (typeof CSS === 'undefined' || !CSS.highlights) return;
  if (range) CSS.highlights.set(name, new Highlight(range));
  else CSS.highlights.delete(name);
};

function rangeOf(sentence) {
  let place = placeOf(places, sentence);
  if (again && (!place || !place.start[0].isConnected)) {
    places = again();
    place = placeOf(places, sentence);
  }
  if (!place || !place.start[0].isConnected || !place.end[0].isConnected) return null;
  const range = new Range();
  range.setStart(...place.start);
  range.setEnd(...place.end);
  return range;
}

let inSight = false;
function show(sentence) {
  let range = null;
  try {
    range = rangeOf(sentence);
  } catch {}
  mark('aloud', range);
  const scroller = range && range.startContainer.parentElement.closest('.transcript-scroll');
  if (!scroller) return;
  const box = scroller.getBoundingClientRect();
  const { top, bottom } = range.getBoundingClientRect();
  const seen = top >= box.top && bottom <= box.bottom - 24;
  // Whoever has scrolled away reads something else: the page stays.
  if (!seen && inSight && bottom > box.bottom - 24) {
    scroller.scrollBy({ top: top - box.top - box.height / 4, behavior: document.documentElement.dataset.motion === 'reduced' ? 'auto' : 'smooth' });
    return;
  }
  inSight = seen;
}

// ── Reading ──────────────────────────────────────────────────────────────

/** Silence, also of a voice that is held: that one would keep the next waiting. */
function silence() {
  hushOwn();
  hush();
  goOnOwn();
  goOn();
}

export function stopReading() {
  if (!aloud.on) return;
  run += 1;
  silence();
  held = [];
  mark('aloud', null);
  Object.assign(aloud, { on: false, paused: false, what: null, at: -1, sentences: [] });
  changed();
}

export function pauseReading() {
  if (!aloud.on) return;
  aloud.paused = !aloud.paused;
  for (const each of aloud.paused ? [hold, holdOwn] : [goOn, goOnOwn]) each();
  changed();
}

/** Say the sentences from `first` on. */
function sayFrom(first) {
  const mine = (run += 1);
  silence();
  aloud.paused = false;
  held = [];
  let next = first;
  const give = () => {
    // One ahead: no gap between two sentences. Another voice does not know
    // when this one is done, and waits.
    if (next >= aloud.sentences.length || held.length > 1 || (held.length && !!aloud.sentences[next].own !== !!aloud.sentences[next - 1].own)) return;
    const n = next;
    next += 1;
    const { say, voice: who, own: ours, language } = aloud.sentences[n];
    held.push(
      (ours ? speakOwn : speak)({
        say,
        language,
        voice: ours ? undefined : who,
        speed: prefs().aloudSpeed || 1,
        started: () => {
          if (mine !== run) return;
          aloud.at = n;
          show(aloud.sentences[n]);
          changed();
        },
        done: (ok) => {
          if (mine !== run) return;
          held.shift();
          if (!ok) {
            stopReading();
            toast('The voice stopped. Choose another one in the settings under Voice.', { tone: 'error' });
          } else if (n === aloud.sentences.length - 1) stopReading();
          else give();
        },
      })
    );
    give();
  };
  give();
}

export function setSpeed(speed) {
  setPref('aloudSpeed', speed);
  setOwn({ speed }).then((error) => error && toast(error, { tone: 'error' })); // voice mode speaks as fast
  if (aloud.on && !aloud.paused) sayFrom(Math.max(0, aloud.at));
  changed();
}

/** `find` gives the blocks and their places; `chosen` for text the person has marked. */
async function read({ find, what = null, chosen = false }) {
  stopReading();
  const mine = (run += 1);
  const found = find();
  if (!found.blocks.length) return;
  places = found.places;
  again = chosen ? null : () => find().places;
  Object.assign(aloud, { on: true, what });
  changed();
  const ask = () => window.meccha.voiceSentences({ blocks: found.blocks, chosen }).catch((err) => ({ error: String((err && err.message) || err) }));
  const [voices, res] = await Promise.all([readyVoices(), ask()]);
  if (mine !== run) return;
  const all = (res && res.sentences) || [];
  if (!res.own && all.some((s) => s.language === own.language)) await offerOnce();
  if (mine !== run) return;
  const sentences = all.map((s) => ({ ...s, own: res.own === s.language, voice: voiceFor(s.language, voices) })).filter((s) => s.own || s.voice);
  if (!sentences.length) {
    stopReading();
    const { text, tone } = trouble(res, all, voices);
    toast(text, { tone });
    return;
  }
  const missing = missingFrom(all, sentences);
  if (missing) toast(`Parts in ${missing} are left out: this computer has no voice for them.`);
  aloud.sentences = sentences;
  inSight = true;
  sayFrom(0);
}

const nameOf = (language) => {
  try {
    return new Intl.DisplayNames(['en'], { type: 'language' }).of(language);
  } catch {
    return language;
  }
};
const missingFrom = (all, said) => {
  const spoken = new Set(said.map((s) => s.language));
  return [...new Set(all.map((s) => s.language))].filter((l) => !spoken.has(l)).map(nameOf).join(' and ');
};

function trouble(res, all, voices) {
  if (res && res.error) return { text: `This cannot be read aloud. ${res.error}`, tone: 'error' };
  if (!all.length) return { text: 'There is nothing to read aloud here.', tone: '' };
  if (!voices.length) return { text: `This computer has no voice of its own. ${own.known && !own.downloaded ? 'Download Meccha’s in Settings, Voice, or add' : 'Add'} one in the settings of the system.`, tone: 'error' };
  return { text: `This computer has no ${missingFrom(all, [])} voice. Add one in the settings of the system, under language or speech.`, tone: 'error' };
}

/** Read what a reply ends with, its answer; the same again stops it. */
export function readReply(msg) {
  if (aloud.on && aloud.what === msg) {
    stopReading();
    return;
  }
  const find = () => {
    const el = shownIn.get(msg)?.deref();
    const answer = answerBlocks(msg);
    const there = pieces(el && answer.length ? [...el.querySelectorAll('.reply-body > .md')].slice(-answer.length) : []);
    // Far off the screen a reply is not built: read it all the same.
    return there.blocks.length ? there : pieces(answer.map((b) => renderMarkdown(b.text)));
  };
  read({ find, what: msg });
}

/** What is marked in a chat, or null. */
function marked() {
  const selection = getSelection();
  if (!selection || !selection.rangeCount || selection.isCollapsed) return null;
  const range = selection.getRangeAt(0);
  const at = range.commonAncestorContainer;
  const el = at.nodeType === 1 ? at : at.parentElement;
  const chat = $('transcript');
  return el && chat.contains(el) && /[\p{L}\p{N}]/u.test(selection.toString()) ? { range: range.cloneRange(), root: el } : null;
}

export function readMarked() {
  const now = marked();
  if (now) read({ find: () => pieces([now.root], now.range), chosen: true });
}

const lastReply = () => ((currentChat() || {}).messages || []).findLast((m) => m.role === 'assistant' && m.done !== false && answerBlocks(m).length);

/** What is marked, else the last reply; while something is read, silence. */
function readOrStop() {
  if (aloud.on) stopReading();
  else if (marked()) readMarked();
  else readReply(lastReply());
}

// ── Buttons ──────────────────────────────────────────────────────────────

function drawButton(button) {
  const reading = aloud.on && !!aloud.what && button.message === aloud.what;
  if (button.dataset.reading === String(reading)) return;
  button.dataset.reading = String(reading);
  button.setAttribute('aria-pressed', String(reading));
  button.dataset.tip = reading ? 'Stop reading' : 'Read aloud';
  button.replaceChildren(icon(reading ? 'circle-stop' : 'volume-2', 14));
}

/** The icon under a reply; `el` is where the reply stands. */
export function aloudButton(msg, el) {
  shownIn.set(msg, new WeakRef(el));
  const button = h('button.icon-btn.sm.aloud-btn', { type: 'button', onclick: () => readReply(msg) });
  button.message = msg;
  drawButton(button);
  return button;
}

/** The small button at the end of marked text. */
function installMarked(mount) {
  const button = h('button.btn.sm.aloud-marked', { type: 'button', hidden: true, onclick: () => { button.hidden = true; readMarked(); } }, icon('volume-2', 14), 'Read aloud');
  button.addEventListener('mousedown', (ev) => ev.preventDefault()); // what is marked stays marked
  mount.append(button);
  let pressed = false;
  const draw = () => {
    const now = !pressed && !aloud.on && marked();
    button.hidden = !now;
    if (!now) return;
    const rects = now.range.getClientRects();
    const last = rects[rects.length - 1] || now.range.getBoundingClientRect();
    const { width, height } = button.getBoundingClientRect();
    button.style.left = `${Math.max(8, Math.min(innerWidth - width - 8, last.right - width / 2))}px`;
    button.style.top = `${last.bottom + 6 + height > innerHeight - 8 ? last.top - height - 6 : last.bottom + 6}px`;
  };
  let timer = null;
  const soon = () => {
    clearTimeout(timer);
    button.hidden = true;
    timer = setTimeout(draw, 180);
  };
  document.addEventListener('pointerdown', (ev) => { pressed = ev.target !== button && !button.contains(ev.target); }, true);
  document.addEventListener('pointerup', () => { pressed = false; soon(); }, true);
  document.addEventListener('selectionchange', soon);
  document.addEventListener('scroll', soon, true);
  on('aloud', soon);
}

/** While something is read: pause, speed, stop. */
function installBar(mount) {
  const pause = h('button.icon-btn.sm', { type: 'button', onclick: pauseReading });
  const where = h('span.aloud-where.tnum');
  const speed = h('button.btn.sm.tnum', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', dataset: { tip: 'How fast it reads', tipSide: 'top' } });
  speed.addEventListener('click', () => showMenu(speed, SPEEDS.map((s) => ({ label: `${s}×`, checked: s === (prefs().aloudSpeed || 1), run: () => setSpeed(s) })), { side: 'top', align: 'end', width: 120 }));
  const stop = h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Stop reading', tipSide: 'top', keys: 'escape' }, onclick: stopReading }, icon('x', 14));
  const bar = h('div.aloud-bar', { role: 'region', 'aria-label': 'Reading aloud', hidden: true }, pause, where, speed, stop);
  mount.append(bar);
  let drawn = null;
  const draw = () => {
    bar.hidden = !aloud.on;
    if (drawn !== aloud.paused) {
      drawn = aloud.paused;
      clear(pause).append(icon(aloud.paused ? 'play' : 'pause', 14));
      Object.assign(pause.dataset, { tip: aloud.paused ? 'Go on reading' : 'Pause', tipSide: 'top' });
    }
    where.textContent = aloud.sentences.length ? `${Math.max(1, aloud.at + 1)} of ${aloud.sentences.length}` : 'One moment';
    speed.textContent = `${prefs().aloudSpeed || 1}×`;
  };
  on('aloud', draw);
  draw();
}

/** Space and Esc stop it, unless the key is meant for something else. */
export function stopsReading(ev) {
  if (!aloud.on || ev.isComposing || ev.ctrlKey || ev.metaKey || ev.altKey || ev.shiftKey) return false;
  if (voice.active || menuIsOpen() || document.querySelector('dialog[open]')) return false;
  if (ev.key === 'Escape') return true;
  if (ev.key !== ' ') return false;
  const at = ev.target instanceof Element ? ev.target.closest('input, textarea, select, button, a, summary, [contenteditable], [role="button"]') : null;
  // An empty message box: nobody begins with a space.
  return !at || (at.matches('textarea') && !at.value);
}

export function installAloud() {
  const mount = h('div', { id: 'aloud' });
  $('composer').before(mount);
  installBar(mount);
  installMarked(mount);
  on('aloud', () => { for (const button of document.querySelectorAll('.aloud-btn')) drawButton(button); });
  window.addEventListener(
    'keydown',
    (ev) => {
      if (!stopsReading(ev)) return;
      ev.preventDefault();
      ev.stopImmediatePropagation();
      stopReading();
    },
    true
  );
  // Whoever begins to speak is not talked over.
  on('voice', () => voice.active && stopReading());
  window.addEventListener('beforeunload', hush);
  action({ id: 'aloud.read', title: 'Read aloud what is marked, or the last answer', group: 'Chat', icon: 'volume-2', keys: 'mod+shift+l', when: () => aloud.on || !!marked() || !!lastReply(), run: readOrStop });
}
