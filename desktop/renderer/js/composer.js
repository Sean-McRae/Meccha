// The message box. One element for the home screen and for a chat: it keeps a
// draft for each of them, and everything that can go with a message.
import { send, stop, isRunning } from './chat/engine.js';
import { state, currentChat, prefs } from './state.js';
import { on } from './bus.js';
import { action, runAction } from './actions.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { IS_MAC, keyParts } from './ui/keys.js';
import { menuIsOpen } from './ui/menu.js';
import { toast } from './ui/toast.js';
import { voice, startVoice, stopVoice, cancelVoice, setVoiceBox } from './voice.js';
import { draftKey, homeKey, moveDraft, readDraft, writeDraft } from './composer/drafts.js';
import { createFiles, installDrop } from './composer/files.js';
import { createMention } from './composer/mention.js';
import { withSkill } from './composer/skills.js';
import { createQueue } from './composer/queue.js';
import { filesGiven, missingMarks, withMarks, withoutMarks } from './composer/words.js';
import { modeChip, modelChip } from './composer/pickers.js';
import { createListening, createMic, createVoiceCard } from './composer/voice-view.js';

let key = ''; // the draft on screen
let input = null;
let files = null;
let redraw = () => {};

/** The cursor at the end of the text, and the end in sight. */
function toEnd() {
  input.setSelectionRange(input.value.length, input.value.length);
  input.scrollTop = input.scrollHeight;
  requestAnimationFrame(() => {
    if (input.selectionStart === input.value.length) input.scrollTop = input.scrollHeight;
  });
}

export function focusComposer() {
  if (input) input.focus();
}

/** Change a piece of the text the way typing does, so Ctrl+Z takes it back. */
function replaceText(start, end, text) {
  input.focus();
  input.setSelectionRange(start, end);
  const want = input.value.slice(0, start) + text + input.value.slice(end);
  if (document.activeElement === input && want !== input.value) document.execCommand(text ? 'insertText' : 'delete', false, text);
  if (input.value === want) return;
  input.value = want;
  input.setSelectionRange(start + text.length, start + text.length);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

let filled = null; // what was put in the box last, and what it took the place of

const paths = () => files.list().map((f) => f.path).join('\n');

/** Say that a draft gave way, with the way back; then the one before it. */
function offerBack(before) {
  toast('Your draft was replaced', {
    action: {
      label: 'Undo',
      run: () => {
        writeDraft(before.key, { text: before.text, files: before.files });
        if (before.key === key) show();
        if (before.earlier) offerBack(before.earlier);
      },
    },
  });
}

/**
 * Put words in the message box (suggestions, "send again", a waiting message
 * to edit), and files if given: a list, or { attachments: list }. A draft that
 * was there can be had back.
 */
export function fillComposer(text, given = null) {
  const attachments = filesGiven(given);
  if (voice.active) {
    // Let the last spoken words land first, then take turns.
    const off = on('voice', () => {
      if (voice.active) return;
      off();
      fillComposer(text, attachments);
    });
    stopVoice();
    return;
  }
  const untouched = filled && filled.key === key && filled.text === input.value && filled.paths === paths();
  const before = { key, text: input.value, files: files.list(), earlier: untouched ? filled.before : null };
  replaceText(0, input.value.length, withMarks(String(text || '')));
  if (attachments) {
    files.set(attachments);
    writeDraft(key, { files: files.list() });
  }
  toEnd();
  redraw();
  const lost = (before.text.trim() && before.text !== input.value) || (attachments && before.files.length);
  filled = { key, text: input.value, paths: paths(), before: lost ? before : before.earlier };
  if (lost) offerBack(before);
}

/** Another folder was chosen on the home screen: what is written comes along. */
export function carryDraft(toPath, fromPath = state.activeWorkspace) {
  const from = homeKey(fromPath);
  const to = homeKey(toPath);
  if (moveDraft(from, to) && voice.active && voice.key === from) voice.key = to;
}

/** Show the draft that belongs to `key`. */
function show() {
  const draft = readDraft(key);
  input.value = draft.text;
  files.set(draft.files);
  toEnd();
  redraw();
}

const hasContent = () => !!input.value.trim() || files.list().length > 0;
const runningHere = () => isRunning((currentChat() || {}).id);

async function submit() {
  if (voice.active) {
    stopVoice();
    return;
  }
  const at = key;
  await files.saved(); // a pasted picture may still be on its way to the disk
  if (key !== at || !hasContent()) return;
  const typed = input.value;
  const text = await withSkill(withoutMarks(typed), (currentChat() || {}).workspace || state.activeWorkspace);
  // Sent already by a second Enter, or changed or left meanwhile: not this one.
  if (key !== at || input.value !== typed || !hasContent()) return;
  const attachments = files.list().map(({ path, name, kind }) => ({ path, name, kind }));
  const box = $('composer').querySelector('.composer-box');
  const from = currentChat() ? null : box.getBoundingClientRect();
  input.value = '';
  files.set([]);
  writeDraft(key, { text: '', files: [] });
  redraw();
  send(text, { attachments });
  if (from) glide(box, from);
  focusComposer();
}

/** The box moves from the middle of the home screen to its place in the chat. */
function glide(box, from) {
  const to = box.getBoundingClientRect();
  const tokens = getComputedStyle(document.documentElement);
  const ms = parseFloat(tokens.getPropertyValue('--t-slow')) || 0;
  if (!ms || !to.width || Math.abs(from.top - to.top) < 2) return;
  box.animate([{ transform: `translateY(${from.top - to.top}px)` }, { transform: 'none' }], { duration: ms * 1.4, easing: tokens.getPropertyValue('--ease').trim() });
}

// ── Building it ──────────────────────────────────────────────────────────

function sendButtons() {
  const main = h('button.btn.primary.send', { type: 'button', dataset: { tipSide: 'top' } });
  const halt = h('button.icon-btn.halt', { type: 'button', dataset: { tip: 'Stop the reply', keys: 'escape', tipSide: 'top' }, onclick: () => stop() }, icon('square', 13, 0));
  main.addEventListener('click', () => (runningHere() && !hasContent() ? stop() : submit()));
  let drawn = '';
  const draw = () => {
    const running = runningHere();
    const full = hasContent();
    const now = running ? (full ? 'next' : 'stop') : full ? 'send' : 'empty';
    if (now === drawn) return;
    drawn = now;
    main.className = `btn send ${now === 'stop' ? 'stop' : now === 'empty' ? 'empty' : 'primary'}`;
    main.replaceChildren(now === 'stop' ? icon('square', 13, 0) : icon('arrow-up', 17, 2.25));
    main.setAttribute('aria-disabled', String(now === 'empty'));
    main.dataset.tip = { next: 'Send when this reply is done', stop: 'Stop the reply', send: 'Send', empty: 'Write something to send' }[now];
    main.setAttribute('aria-label', main.dataset.tip);
    if (now === 'stop') main.dataset.keys = 'escape';
    else if (now === 'empty') delete main.dataset.keys;
    else main.dataset.keys = prefs().sendKey;
    halt.classList.toggle('hidden', now !== 'next');
  };
  on('prefs', ({ key: changed }) => {
    if (changed !== 'sendKey') return;
    drawn = '';
    draw();
  });
  return { nodes: [halt, main], draw };
}

function placeholder() {
  if (voice.active) return voice.phase === 'preparing' ? 'One moment' : 'Speak. Your words appear here.';
  if (!currentChat()) return 'Describe a task. Type @ for files, / for skills.';
  return runningHere() ? 'Write the next message' : 'Reply to Meccha';
}

function hintText() {
  if (voice.active) return '';
  const full = hasContent();
  const sendKeys = keyParts(prefs().sendKey).join(IS_MAC ? '' : '+');
  if (voice.tone === 'info' && full) return `${voice.text}. ${sendKeys} sends.`;
  if (full && runningHere()) return 'Goes out when this reply is done';
  if (input.value.trim() && prefs().sendKey === 'mod+enter') return `${sendKeys} sends`;
  return '';
}

/** ArrowUp in an empty box: the last message, then the ones before it. */
function createRecall() {
  let at = -1;
  let text = null;
  const sent = () => {
    const out = [];
    for (const m of (currentChat() || { messages: [] }).messages) if (m.role === 'user' && m.text && m.text !== out[out.length - 1]) out.push(m.text);
    return out.reverse();
  };
  return (ev) => {
    if (ev.key !== 'ArrowUp' && ev.key !== 'ArrowDown') return false;
    if (ev.shiftKey || ev.altKey || ev.ctrlKey || ev.metaKey) return false;
    const caret = input.selectionStart;
    if (caret !== input.selectionEnd) return false;
    const recalled = text !== null && input.value === text && input.value !== '';
    if (!recalled) at = -1;
    if (input.value !== '' && !recalled) return false;
    if (ev.key === 'ArrowUp' && input.value.slice(0, caret).includes('\n')) return false;
    if (ev.key === 'ArrowDown' && (!recalled || input.value.slice(caret).includes('\n'))) return false;
    const list = sent();
    const next = at + (ev.key === 'ArrowUp' ? 1 : -1);
    if (next >= list.length) return recalled;
    at = Math.max(-1, next);
    text = at < 0 ? '' : withMarks(list[at]);
    replaceText(0, input.value.length, text);
    return true;
  };
}

export function installComposer() {
  const say = (text) => toast(text, { tone: 'error' });
  key = draftKey();

  input = h('textarea', {
    id: 'input',
    rows: '1',
    dir: 'auto',
    spellcheck: 'true',
    autocomplete: 'off',
    'aria-label': 'Message',
    'aria-autocomplete': 'list',
  });
  files = createFiles({
    say,
    changed: () => {
      writeDraft(key, { files: files.list() });
      redraw();
    },
  });
  const mode = modeChip(focusComposer);
  const model = modelChip(focusComposer);
  const mic = createMic(focusComposer);
  const listening = createListening();
  const card = createVoiceCard((what) => (what === 'microphone' ? mic.open() : focusComposer()));
  const queue = createQueue({ edit: (text, attachments) => fillComposer(text, attachments.length || files.list().length ? attachments : null) });
  const buttons = sendButtons();
  const attach = h('button.icon-btn', { type: 'button', dataset: { tip: 'Attach files or pictures', tipSide: 'top' }, onclick: () => runAction('composer.attach') }, icon('paperclip'));
  const tools = h('div.composer-tools', attach, mode.el, h('span.grow'), model.el, mic.el, ...buttons.nodes);
  const box = h('div.composer-box', files.el, input, tools, listening.el);
  const hint = h('div.composer-hint', { role: 'status' });
  $('composer').append(h('div.composer-above', card.el, queue.el), box, hint);

  const mention = createMention(input, box, replaceText);
  const recall = createRecall();

  redraw = () => {
    buttons.draw();
    const home = !currentChat();
    $('composer').classList.toggle('at-home', home);
    box.classList.toggle('listening', voice.active);
    tools.classList.toggle('hidden', voice.active);
    input.readOnly = voice.active;
    const wish = placeholder();
    if (input.placeholder !== wish) input.placeholder = wish;
    const text = hintText();
    if (hint.textContent !== text) hint.textContent = text;
  };

  // ── Typing ──
  let marking = false;
  input.addEventListener('input', (ev) => {
    // A file named in a line that reads from right to left keeps its order.
    if (!marking && !voice.active && !ev.isComposing && /^insert/.test(ev.inputType || '')) {
      marking = true;
      for (const at of missingMarks(input.value).reverse()) {
        const caret = input.selectionStart;
        replaceText(at, at, '\u200e');
        const now = caret > at ? caret + 1 : caret;
        input.setSelectionRange(now, now);
      }
      marking = false;
    }
    writeDraft(key, { text: input.value });
    if (voice.tone === 'info') voice.tone = ''; // the hint has done its work
    redraw();
    if (!voice.active) mention.update();
  });
  input.addEventListener('keyup', (ev) => ['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(ev.key) && mention.update());
  input.addEventListener('click', () => mention.update());
  input.addEventListener('blur', () => mention.close());
  input.addEventListener('keydown', (ev) => {
    if (ev.isComposing || ev.keyCode === 229) return;
    if (voice.active) return; // Enter and Esc are handled for the whole window
    if (mention.onKey(ev) || recall(ev)) {
      ev.preventDefault();
      ev.stopPropagation();
      return;
    }
    if (ev.key === 'Escape' && runningHere()) {
      ev.preventDefault();
      stop();
      return;
    }
    if (ev.key !== 'Enter' || ev.shiftKey || ev.altKey) return;
    const mod = IS_MAC ? ev.metaKey : ev.ctrlKey;
    if (prefs().sendKey === 'mod+enter' && !mod) return;
    ev.preventDefault();
    submit();
  });
  // Esc closes the microphone wherever the keyboard is, before anything else
  // on the page takes the key. Only a menu or a dialog comes first.
  document.addEventListener(
    'keydown',
    (ev) => {
      if (ev.key !== 'Escape' || ev.isComposing || !(voice.active || voice.busy)) return;
      if (menuIsOpen() || mention.isOpen() || document.querySelector('dialog[open]')) return;
      ev.preventDefault();
      ev.stopPropagation();
      cancelVoice();
    },
    true
  );
  document.addEventListener('keydown', (ev) => {
    if (ev.defaultPrevented || ev.isComposing || state.view !== 'chat' || menuIsOpen() || document.querySelector('dialog[open]')) return;
    const free = document.activeElement === document.body;
    if (voice.active || voice.busy) {
      if (!voice.active || ev.key !== 'Enter' || ev.shiftKey || document.activeElement.tagName === 'BUTTON') return;
      if (!free && !$('composer').contains(document.activeElement)) return;
      stopVoice();
      ev.preventDefault();
      return;
    }
    // Start typing anywhere: the words go into the box.
    if (free && ev.key.length === 1 && ev.key !== ' ' && !ev.ctrlKey && !ev.metaKey && !ev.altKey) focusComposer();
  });
  box.addEventListener('pointerdown', (ev) => {
    // The whole surface is the box, also beside the text.
    if (ev.target !== box && ev.target !== tools && !ev.target.classList.contains('grow')) return;
    ev.preventDefault();
    focusComposer();
  });

  // ── Files ──
  document.addEventListener('paste', (ev) => {
    if (state.view !== 'chat' || voice.active || document.querySelector('dialog[open]')) return;
    const target = ev.target instanceof Element ? ev.target : null;
    if (target && target !== input && target.closest('input, textarea, [contenteditable="true"], .xterm')) return;
    const data = ev.clipboardData;
    if (!data) return;
    const text = data.getData('text/plain');
    const real = [...data.files].some((f) => {
      try {
        return !!window.meccha.pathForFile(f);
      } catch {
        return false;
      }
    });
    // A table from a spreadsheet comes as text and as a picture of itself:
    // the text is what was meant.
    if (data.files.length && (real || !text.trim())) {
      ev.preventDefault();
      files.addTransfer(data);
      focusComposer();
    } else if (target !== input && text) {
      ev.preventDefault();
      replaceText(input.selectionStart, input.selectionEnd, text);
    }
  });
  installDrop($('chat-view'), (data) => {
    files.addTransfer(data);
    focusComposer();
  });

  // ── Voice ──
  setVoiceBox({
    read: () => ({ key, value: input.value, start: input.selectionStart, end: input.selectionEnd }),
    write(where, value, start, end) {
      writeDraft(where, { text: value });
      if (where !== key) return;
      input.value = value;
      input.setSelectionRange(start, end);
      if (value.length - end < 80) input.scrollTop = input.scrollHeight;
      redraw();
    },
    focus: (where) => where === key && state.view === 'chat' && focusComposer(),
    discarded: ({ key: where, value, end }) =>
      toast('Your spoken words were removed', {
        action: {
          label: 'Put them back',
          run: () => {
            if (where === key) {
              replaceText(0, input.value.length, value);
              input.setSelectionRange(end, end);
            } else writeDraft(where, { text: value });
          },
        },
      }),
  });

  // ── Following the rest of the window ──
  on('chat', () => {
    const next = draftKey();
    if (next === key) return void redraw();
    // Someone who switches while speaking: the words belong to the chat they
    // were spoken in, and end up in its draft.
    if (voice.active && voice.key !== next) {
      stopVoice();
      const { title } = currentChat() && voice.key.startsWith('chat:') ? state.chats[voice.key.slice(5)] || {} : {};
      toast(title ? `Your spoken words are in the draft of “${title}”` : 'Your spoken words are in the draft where you started');
    }
    key = next;
    mention.close();
    show();
    if (document.activeElement === document.body && state.view === 'chat') focusComposer();
  });
  on('view', (view) => {
    if (view === 'chat') focusComposer();
    else stopVoice(); // the microphone never stays open out of sight
  });
  on('busy', redraw);
  on('voice', redraw);
  on('prefs', redraw);

  const inChat = () => state.view === 'chat';
  action({ id: 'composer.focus', title: 'Write a message', group: 'Chat', icon: 'pencil', when: inChat, run: focusComposer });
  action({
    id: 'composer.attach',
    title: 'Attach files or pictures',
    group: 'Chat',
    icon: 'paperclip',
    when: inChat,
    run: async () => {
      files.addPaths(await window.meccha.pickFiles().catch(() => []));
      focusComposer();
    },
  });
  action({ id: 'composer.voice', title: 'Speak a message', group: 'Chat', icon: 'mic', keys: 'mod+shift+m', when: inChat, run: () => startVoice() });
  action({ id: 'mode.pick', title: 'Choose what Meccha may do', group: 'Chat', icon: 'hand', when: () => inChat() && !voice.active, run: () => mode.open() });
  action({ id: 'model.pick', title: 'Choose the model', group: 'Chat', icon: 'cpu', when: () => inChat() && !voice.active, run: () => model.open() });

  show();
}
