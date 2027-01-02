// How a talk looks: the button that begins it, the one calm view with the fox
// that listens, thinks and speaks, and the small sign while the person reads
// or writes in the chat meanwhile. talk.js knows what happens.
import { talk, talksHere, talkChat, startTalk, tellTalk, holdTalk, showLarge, installTalkEvents } from './talk.js';
import { currentChat, openChat } from './state.js';
import { on } from './bus.js';
import { offerOnce } from './aloud/own.js';
import { action } from './actions.js';
import { isRunning, isStopping, stop } from './chat/engine.js';
import { liveWords } from './chat/tools.js';
import { viewEl } from './chat/view.js';
import { screenOf } from './activity.js';
import { talkingFox } from './fox.js';
import { fillComposer } from './composer.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { toast } from './ui/toast.js';
import { createWave } from './composer/wave.js';
import { cameraButton, cameraSign } from './camera.js';
import { createListenLine, createRecordLine, createWatchLine } from './composer/control-line.js';

const STATES = { preparing: 'Getting ready', listening: 'Listening', hearing: 'Listening to you', thinking: 'Working', speaking: 'Speaking', muted: 'Your microphone is off' };
/** What is going on, in words. */
const stateWords = () => (talk.hands === 'key' && talk.state === 'muted' ? 'Hold Space and speak' : talk.deaf === 'plays' && talk.state === 'listening' ? 'Not listening' : STATES[talk.state] || 'Voice mode');
/** The same where there is no room for more. */
const signWords = () => (talk.deaf && talk.state === 'speaking' ? 'Speaking, not listening' : stateWords());
/** While it speaks they can cut in, unless it says that it does not listen. */
const cutsIn = () => talk.state === 'speaking' && talk.hands === 'free' && !talk.deaf;
/** Its sentence as far as it was said, and the rest. */
const said = () => {
  const at = talk.upTo < 1 ? talk.own.lastIndexOf(' ', Math.round(talk.own.length * talk.upTo)) : talk.own.length;
  return [talk.own.slice(0, Math.max(0, at)), talk.own.slice(Math.max(0, at))];
};
const FOX = { preparing: 'listen', listening: 'listen', hearing: 'hear', thinking: 'think', speaking: 'speak', muted: 'muted' };

async function begin() {
  if (!talk.on) await offerOnce();
  const error = await startTalk();
  if (error) toast(error, { tone: 'error' });
}

/** Beside the microphone in the message box. */
export function talkButton() {
  return h('button.icon-btn', { type: 'button', id: 'talk-start', 'aria-label': 'Talk with Meccha', dataset: { tip: 'Talk with Meccha: speak and listen, with everything it can do', tipSide: 'top', keys: 'mod+shift+j' }, onclick: begin }, icon('audio-lines'));
}

/** What the fox does. */
const stance = (work) => (talk.state === 'thinking' && work ? 'work' : FOX[talk.state] || 'listen');

const set = (el, text) => {
  if (el.textContent !== text) el.textContent = text;
};

/** The reply being written in the chat of the talk. */
const reply = () => {
  const chat = talkChat();
  const msg = chat && isRunning(chat.id) ? chat.messages.findLast((m) => m.role === 'assistant') : null;
  return msg && !msg.done ? msg : null;
};

/** What Meccha is at right now, '' when nothing but its words. */
function doing() {
  const msg = reply();
  if (!msg) return '';
  const { lead, target } = liveWords(msg.blocks, (talkChat() || {}).workspace || '');
  return lead === 'Thinking' ? '' : [lead, target].filter(Boolean).join(' ');
}

const muteButton = () => {
  const holds = () => talk.hands === 'key';
  const button = h('button.btn.quiet.talk-mute', {
    type: 'button',
    onclick: () => holds() || tellTalk(talk.state === 'muted' ? 'unmute' : 'mute'),
    onpointerdown: (ev) => {
      if (!holds()) return;
      button.setPointerCapture(ev.pointerId);
      holdTalk(true);
    },
    onpointerup: () => holdTalk(false),
    onpointercancel: () => holdTalk(false),
  });
  let muted = null;
  return {
    button,
    draw() {
      const now = holds() ? 'key' : talk.state === 'muted';
      if (muted === now) return;
      muted = now;
      if (now === 'key') {
        button.removeAttribute('aria-pressed');
        button.replaceChildren(icon('mic'), h('span', 'Hold to talk'));
        return;
      }
      button.setAttribute('aria-pressed', String(muted));
      button.replaceChildren(icon(muted ? 'mic-off' : 'mic'), h('span', muted ? 'Turn the microphone on' : 'Mute'));
    },
  };
};

// ── The small sign ───────────────────────────────────────────────────────

/** Above the message box, in every chat, as long as the microphone may be open. */
export function talkSign() {
  const wave = createWave();
  const words = h('strong');
  const what = h('span.control-what.truncate', { dir: 'auto' });
  const mute = muteButton();
  const open = h('button.btn.quiet.sm', { type: 'button', onclick: () => { if (!talksHere()) openChat(talk.chatId); showLarge(true); } }, 'Show');
  const quiet = h('button.btn.quiet.sm.hidden', { type: 'button', onclick: () => tellTalk('hush') }, 'Be quiet');
  const end = h('button.btn.sm', { type: 'button', onclick: () => tellTalk('stop') }, 'End');
  mute.button.classList.add('sm');
  const el = h('div.control-line.talk-sign.hidden', { role: 'group', 'aria-label': 'Voice mode' }, h('span.control-mark', icon('audio-lines', 16)), h('span.grow', h('span', { role: 'status' }, words), what), wave.el, quiet, mute.button, open, end);
  let shown = false;
  const draw = () => {
    const now = talk.on && !(talksHere() && talk.large);
    if (now !== shown) {
      shown = now;
      el.classList.toggle('hidden', !now);
      wave.reset();
      wave.run(now);
    }
    if (!now) return;
    set(words, signWords());
    quiet.classList.toggle('hidden', !talk.speaks);
    set(what, talk.live || (talk.speaks && talk.own) || talk.deafSays || doing() || (talksHere() ? '' : (talkChat() || {}).title || ''));
    wave.speaking(talk.state === 'hearing');
    mute.draw();
  };
  for (const name of ['talk', 'chat', 'message']) on(name, draw);
  on('talk-levels', ({ levels }) => shown && wave.loud(levels));
  on('theme', () => shown && wave.repaint());
  return el;
}

// ── The sign beside other programs (main/sign.js) ────────────────────────

function installSign() {
  let shown = false;
  let last = '';
  let loud = { levels: [], voice: 0 };
  const tell = () => {
    if (!talk.on) {
      if (shown) window.meccha.talkSign({ on: false });
      shown = false;
      last = '';
      return;
    }
    const work = doing();
    const look = document.documentElement.dataset; // theme.js sets it
    const { levels, voice } = loud;
    const now = {
      on: true, state: stance(work), title: talk.hands === 'key' && talk.state === 'muted' ? 'Hold the microphone and speak' : signWords(), holds: talk.hands === 'key',
      words: (talk.question && talk.question.say) || talk.live || (talk.speaks && talk.own) || talk.deafSays || work || talk.notice || talk.theirs,
      muted: talk.state === 'muted', speaks: talk.speaks, dark: look.theme === 'dark', calm: look.motion === 'reduced',
    };
    const key = JSON.stringify(now);
    if (key === last && !levels.length && !voice) return;
    [shown, last, loud] = [true, key, { levels: [], voice: 0 }];
    window.meccha.talkSign({ ...now, levels, voice });
  };
  for (const name of ['talk', 'message', 'theme', 'motion']) on(name, tell);
  on('talk-levels', (now) => {
    loud = now;
    tell();
  });
  window.meccha.onTalkAct((word) => {
    if (word === 'press' || word === 'release') return holdTalk(word === 'press');
    if (word !== 'show') return tellTalk(word);
    if (!talksHere()) openChat(talk.chatId);
    return showLarge(true);
  });
}

// ── The view ─────────────────────────────────────────────────────────────

// What is heard, watched along or filmed has its line here too, each with its Stop:
// a spoken "stop" is not heard while a film plays.
let along = [];

function build() {
  if (!along.length) along = [createListenLine().el, createWatchLine().el, createRecordLine().el];
  const fox = h('button.talk-fox', { type: 'button', onclick: () => tellTalk('hush') });
  const status = h('p.talk-state', { role: 'status' });
  const theirs = h('p.talk-theirs.selectable', { dir: 'auto' });
  const own = h('p.talk-own.selectable', { dir: 'auto' }, h('span'), h('span.talk-unsaid'));
  const work = h('p.talk-doing.truncate', { dir: 'auto' });
  const ask = h('div.talk-ask.hidden', { role: 'group', 'aria-label': 'A question to you' });
  const notice = h('p.talk-notice', { role: 'status' });
  const screen = h('div.talk-screen.hidden');
  const mute = muteButton();
  const camera = cameraButton(talkChat);
  const sees = cameraSign(talkChat);
  const halt = h('button.btn.quiet', { type: 'button', onclick: () => stop(talk.chatId) }, icon('square'), h('span', 'Stop the work'));
  halt.words = halt.lastChild;
  const small = h('button.btn.quiet', { type: 'button', dataset: { keys: 'escape', tip: 'Read and write in the chat; the talk goes on', tipSide: 'top' }, onclick: () => showLarge(false) }, icon('minimize-2'), h('span', 'Show the chat'));
  const end = h('button.btn', { type: 'button', onclick: () => tellTalk('stop') }, icon('x'), h('span', 'End'));
  return {
    fox, status, theirs, own, work, ask, notice, screen, mute, camera, sees, halt, end,
    page: [h('div.talk-main', h('div.talk-stage', fox, status, sees.el, notice, h('div.talk-words', theirs, own, ask), work, along), screen), h('div.talk-bar', { role: 'group', 'aria-label': 'Voice mode' }, mute.button, camera.button, halt, small, end)],
  };
}

export function installTalk() {
  installTalkEvents();
  installSign();
  const root = $('talk');
  Object.assign(root, { ariaLabel: 'Voice mode' });
  root.setAttribute('role', 'region');
  root.tabIndex = -1;
  let ui = null;
  let fox = null;
  let does = '';
  let question = null;
  let view = null;

  const leave = () => {
    if (!ui) return;
    // First of all out of their way, whatever goes wrong in tidying up.
    root.classList.add('hidden');
    $('chat-view').classList.remove('talks');
    root.replaceChildren();
    const gone = fox;
    ui = fox = question = view = null;
    does = '';
    gone.leaves();
  };

  const enter = () => {
    ui = build();
    root.append(...ui.page);
    root.classList.remove('hidden');
    // What lies under it is not reached by the keyboard meanwhile.
    $('chat-view').classList.add('talks');
    fox = talkingFox(200);
    ui.fox.append(fox.el);
    // Not on a button: Space or Enter would end the talk by chance.
    root.focus({ preventScroll: true });
  };

  const drawQuestion = () => {
    if (question === talk.question) return;
    question = talk.question;
    ui.ask.classList.toggle('hidden', !question);
    if (!question) return;
    const answer = question.aloud ? h('span.talk-hint', 'Say your answer') : h('button.btn', { type: 'button', onclick: () => showLarge(false) }, 'Answer in the chat');
    ui.ask.replaceChildren(h('p', { dir: 'auto' }, question.say), answer);
  };

  const drawScreen = () => {
    const screen = reply() ? screenOf(talkChat()) : null;
    const now = screen && screen.live ? screen.view : null;
    ui.screen.classList.toggle('hidden', !now);
    root.classList.toggle('sees', !!now);
    if (!now) {
      view = null;
      ui.screen.replaceChildren();
    } else if (!view) {
      view = viewEl(now, { follow: true });
      ui.screen.replaceChildren(view);
    } else view.update(now);
  };

  const draw = () => {
    if (!talksHere() || !talk.large) return leave();
    if (!ui) enter();
    const work = doing();
    const now = stance(work);
    if (now !== does) {
      does = now;
      fox.does(now);
    }
    root.dataset.state = talk.state;
    set(ui.status, stateWords());
    set(ui.theirs, talk.live || talk.theirs);
    ui.theirs.classList.toggle('live', !!talk.live);
    // A question stands in its own frame, once.
    const [first, rest] = talk.live || talk.question ? ['', ''] : said();
    set(ui.own.firstChild, first);
    set(ui.own.lastChild, rest);
    ui.own.classList.toggle('hidden', !first && !rest);
    set(ui.work, work);
    const hint = !talk.deafSays && !talk.heard && !talk.notice && cutsIn();
    set(ui.notice, hint ? 'Just speak to interrupt' : talk.deafSays || talk.heard || talk.notice);
    ui.notice.classList.toggle('hint', hint);
    ui.mute.draw();
    ui.camera.draw();
    ui.sees.draw();
    ui.halt.classList.toggle('hidden', !reply());
    const stops = isStopping(talk.chatId);
    ui.halt.disabled = stops;
    set(ui.halt.words, stops ? 'Stopping…' : 'Stop the work');
    const quiet = talk.speaks;
    ui.fox.disabled = !quiet;
    ui.fox.setAttribute('aria-label', quiet ? 'Be quiet' : 'Meccha');
    drawQuestion();
    drawScreen();
  };

  on('talk', draw);
  on('chat', draw);
  for (const name of ['message', 'view', 'busy', 'live']) on(name, () => ui && draw());
  on('talk-levels', ({ levels, voice }) => {
    if (!fox) return;
    fox.loud(talk.state === 'speaking' ? voice : levels.length ? Math.max(...levels) : 0);
  });
  on('talk-failed', ({ message, lost }) => {
    toast(message || 'Voice mode stopped.', { tone: 'error' });
    if (lost) fillComposer(lost);
  });
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || ev.isComposing || !ui || document.querySelector('dialog[open], .menu')) return;
    ev.preventDefault();
    ev.stopPropagation();
    // First silence, then the chat.
    if (talk.speaks) tellTalk('hush');
    else showLarge(false);
  }, true);

  // Space held anywhere but where it types.
  const types = (el) => !!el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
  document.addEventListener('keydown', (ev) => {
    if (ev.code !== 'Space' || talk.hands !== 'key' || !ui || types(ev.target) || document.querySelector('dialog[open], .menu')) return;
    ev.preventDefault();
    ev.stopPropagation();
    holdTalk(true);
  }, true);
  document.addEventListener('keyup', (ev) => {
    if (ev.code !== 'Space' || !talk.held) return;
    ev.preventDefault();
    holdTalk(false);
  }, true);
  window.addEventListener('blur', () => holdTalk(false));

  action({ id: 'talk.start', title: 'Talk with Meccha', group: 'Chat', icon: 'audio-lines', keys: 'mod+shift+j', run: () => (talksHere() && talk.large ? showLarge(false) : begin()) });
  action({ id: 'talk.mute', title: 'Turn the microphone off or on in voice mode', group: 'Chat', icon: 'mic-off', when: () => talk.on, run: () => tellTalk(talk.state === 'muted' ? 'unmute' : 'mute') });
  action({ id: 'talk.end', title: 'End voice mode', group: 'Chat', icon: 'x', when: () => talk.on, run: () => tellTalk('stop') });
}
