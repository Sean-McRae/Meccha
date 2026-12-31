// The message box. One element for the home screen and for a chat: it keeps a
// draft for each of them, and everything that can go with a message.
import * as engine from './chat/engine.js';
import { afterAnswer } from './chat/working.js';
import { state, currentChat, prefs, setPref, baseName } from './state.js';
import { on, emit } from './bus.js';
import { action, runAction } from './actions.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { IS_MAC, keyParts } from './ui/keys.js';
import { menuIsOpen } from './ui/menu.js';
import { dialogIsOpen } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import { voice, startVoice, stopVoice, cancelVoice, setVoiceBox } from './voice.js';
import { draftKey, homeKey, moveDraft, readDraft, writeDraft } from './composer/drafts.js';
import { createFiles, installDrop } from './composer/files.js';
import { createMention } from './composer/mention.js';
import { createAsks } from './composer/ask-view.js';
import { createControlLine, createElsewhereLine, createListenLine, createRecordLine, createWatchLine } from './composer/control-line.js';
import { controlOf, isAlong } from './activity.js';
import { countUse, knownCommands, loadCommands } from './composer/commands.js';
import { installHelp } from './composer/help.js';
import { lineKind, lineWords, placeOf } from './composer/lines.js';
import { createEditor } from './composer/editor.js';
import { createQueue } from './composer/queue.js';
import { filesGiven, isLongPaste, missingMarks, withMarks, withoutMarks, withPastes } from './composer/words.js';
import { openInTerminal } from './chat/own-terminal.js';
import { chatIdIn } from './chat-id.js';
import { findById } from './sessions.js';
import { goToId } from './chat-actions.js';
import { createContextRing } from './composer/context-ring.js';
import { modeChip, modelChip, nextMode } from './composer/pickers.js';
import { autonomyChip } from './autonomy.js';
import { crewChip } from './crew.js';
import { looking } from './look.js';
import { openEarlier } from './composer/earlier.js';
import { createListening, createMic, createVoiceCard } from './composer/voice-view.js';
import { talkButton, talkSign } from './talk-view.js';
import { createCameraLine } from './camera.js';

let key = ''; // the draft on screen
let input = null;
let files = null;
let editor = null;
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
  if (looking()) emit('look', 'focus'); // the box is not there: what is looked at has a line of its own
  else if (input) input.focus();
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
  if (hasContent()) engine.startAhead(); // another one was started for another draft
}

const hasContent = () => !!input.value.trim() || files.list().length > 0;
const begun = new Set(); // the drafts whose beginning was told
const runningHere = () => engine.isRunning((currentChat() || {}).id);
/** A reply is being written; not only a command that runs. */
const replying = () => runningHere() && ((currentChat() || {}).messages || []).some((m) => m.role === 'assistant' && !m.done);
const stop = () => engine.stop();
/** What Esc ends: the reply, and what is heard, watched along or filmed here, also when no reply runs. */
const stopsHere = () => runningHere() || isAlong(currentChat());
const stopAll = () => engine.stopListening(currentChat().id);

let runHere = false; // the person said: here, although it wants a terminal
let asWritten = false; // the person said: this is a message, whatever its first sign
/** What Enter will make of what is written. With files it is always a message. */
const lineNow = () => (asWritten || files.list().length ? { kind: 'message' } : lineKind(withoutMarks(input.value), knownCommands()));

/** The box holds only the id of a chat, or the command that goes on with it in a terminal. */
function chatNamed() {
  if (asWritten || files.list().length) return null;
  const named = chatIdIn(withoutMarks(input.value));
  const found = named && findById(named.id);
  return found || (named && named.sure ? named : null);
}

/** when: 'now' goes into the work that is running, 'next' waits for its end. */
async function submit(when = 'now') {
  if (voice.active) {
    stopVoice();
    return;
  }
  const at = key;
  await editor.done(key); // what was saved in the person's editor last goes along
  await files.saved(); // a pasted picture may still be on its way to the disk
  if (key !== at || !hasContent()) return;
  const text = withoutMarks(input.value);
  const line = lineNow();
  const chat = chatNamed();
  if (chat) {
    if (await goToId(chat.id)) writeDraft(at, { text: '' });
    if (key === at) show();
    return;
  }
  if (line.kind === 'shell' && line.terminal && !runHere) {
    if (await openInTerminal(line.args, (currentChat() || {}).workspace || state.activeWorkspace) && key === at) replaceText(0, input.value.length, '');
    return;
  }
  runHere = false;
  const place = placeOf(line);
  const attachments = files.list().filter((f) => f.path).map(({ path, name, kind }) => ({ path, name, kind }));
  const whole = withPastes(text, files.list());
  const box = $('composer').querySelector('.composer-box');
  const from = currentChat() ? null : box.getBoundingClientRect();
  input.value = '';
  files.set([]);
  asWritten = false;
  writeDraft(key, { text: '', files: [] });
  redraw();
  if (line.kind === 'message' && replying()) setPref('hintsSeen', { ...prefs().hintsSeen, steer: ((prefs().hintsSeen || {}).steer || 0) + 1 });
  if (line.kind === 'command' && line.command) countUse(line.name);
  if (place) {
    runAction(place.action, ...place.args);
    return;
  }
  if (line.kind === 'lesson') engine.command(text.trim());
  else engine.send(whole, { attachments, when, plain: line.kind === 'message' || line.known === false });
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
  const after = h('button.btn.quiet.after', { type: 'button', dataset: { tip: 'Send when this reply is done', keys: 'alt+enter', tipSide: 'top' }, onclick: () => submit('next') }, icon('clock', 14), h('span', 'Send after this'));
  main.addEventListener('click', () => (runningHere() && !hasContent() ? stop() : submit()));
  let drawn = '';
  const draw = () => {
    const running = runningHere();
    const full = hasContent();
    const now = full ? (replying() ? 'now' : 'send') : running ? 'stop' : 'empty';
    halt.classList.toggle('hidden', !(running && full));
    after.classList.toggle('hidden', now !== 'now' || lineNow().kind !== 'message'); // a command runs at once
    if (now === drawn) return;
    drawn = now;
    main.className = `btn send ${now === 'stop' ? 'stop' : now === 'empty' ? 'empty' : 'primary'}`;
    main.replaceChildren(now === 'stop' ? icon('square', 13, 0) : icon('arrow-up', 17, 2.25));
    main.setAttribute('aria-disabled', String(now === 'empty'));
    main.dataset.tip = { now: 'Send into the running work', stop: 'Stop the reply', send: 'Send', empty: 'Write something to send' }[now];
    main.setAttribute('aria-label', main.dataset.tip);
    if (now === 'stop') main.dataset.keys = 'escape';
    else if (now === 'empty') delete main.dataset.keys;
    else main.dataset.keys = prefs().sendKey;
  };
  on('prefs', ({ key: changed }) => {
    if (changed !== 'sendKey') return;
    drawn = '';
    draw();
  });
  return { nodes: [after, halt, main], draw };
}

function placeholder() {
  if (voice.active) return voice.phase === 'preparing' ? 'One moment' : 'Speak. Your words appear here.';
  if (!currentChat()) return 'Describe a task. Type @ for files, / for commands.';
  if ((currentChat().asks || []).length) return 'Answer above, or write to Meccha';
  return replying() ? 'Add something while Meccha works' : 'Reply to Meccha';
}

function hintText() {
  if (voice.active) return '';
  const full = hasContent();
  const sendKeys = keyParts(prefs().sendKey).join(IS_MAC ? '' : '+');
  if (voice.tone === 'info' && full) return `${voice.text}. ${sendKeys} sends.`;
  if (full && replying() && lineNow().kind === 'message' && !afterAnswer(currentChat().messages.at(-1)) && ((prefs().hintsSeen || {}).steer || 0) < 4) return `Goes into the running work. ${keyParts('alt+enter').join(IS_MAC ? '' : '+')} sends it after this.`;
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
    intoMessage: (text) => (focusComposer(), replaceText(input.selectionStart, input.selectionEnd, text)),
    changed: () => {
      writeDraft(key, { files: files.list() });
      redraw();
    },
  });
  editor = createEditor({
    read: (where) => withoutMarks(where === key ? input.value : readDraft(where).text),
    write: (where, text, before) => {
      if (where !== key) writeDraft(where, { text });
      else if (withoutMarks(input.value).replace(/\n+$/, '') === before) replaceText(0, input.value.length, withMarks(text));
      else fillComposer(text); // written in both places: this one can be had back
    },
    focus: focusComposer,
    changed: () => redraw(),
  });
  const mode = modeChip(focusComposer);
  const autonomy = autonomyChip(focusComposer);
  const model = modelChip(focusComposer);
  const mic = createMic(focusComposer);
  const listening = createListening();
  const card = createVoiceCard((what) => (what === 'microphone' ? mic.open() : focusComposer()));
  const asks = createAsks({ input, type: (text) => replaceText(input.selectionStart, input.selectionEnd, text) });
  const control = createControlLine();
  const listen = createListenLine();
  const elsewhere = createElsewhereLine();
  const queue = createQueue({ edit: (text, attachments) => fillComposer(text, attachments.length || files.list().length ? attachments : null) });
  const buttons = sendButtons();
  const attach = h('button.icon-btn', { type: 'button', dataset: { tip: 'Attach files or pictures', tipSide: 'top' }, onclick: () => runAction('composer.attach') }, icon('paperclip'));
  const tools = h('div.composer-tools', attach, mode.el, autonomy.el, crewChip(currentChat).el, h('span.grow'), editor.button, createContextRing().el, model.el, mic.el, talkButton(), ...buttons.nodes);
  // What the first sign makes of the line: a command, the shell, a lesson.
  const lineMark = h('span.line-mark');
  const lineText = h('span.line-text.truncate');
  const lineUsage = h('span.line-usage');
  const here = h('button.btn.quiet.sm.hidden', { type: 'button', onclick: () => { runHere = true; submit(); } }, 'Run it here');
  const line = h('div.composer-line.hidden', lineMark, lineUsage, lineText, h('span.grow'), here, h('button.btn.quiet.sm', { type: 'button', onclick: () => { asWritten = true; redraw(); focusComposer(); } }, 'Send as a message'));
  const box = h('div.composer-box', line, editor.el, files.el, input, tools, listening.el);
  const hint = h('div.composer-hint', { role: 'status' });
  $('composer').append(h('div.composer-above', talkSign(), createCameraLine().el, card.el, elsewhere.el, control.el, listen.el, createWatchLine().el, createRecordLine().el, asks.el, queue.el), box, hint);

  installHelp((text) => fillComposer(text));

  const mention = createMention(input, box, replaceText, () => submit());
  const recall = createRecall();

  let drawnLine = '';
  const drawLine = () => {
    if (!input.value.trim()) asWritten = false;
    const now = lineNow();
    // Its list is read when the first "/" is there, wherever that came from.
    if (now.kind === 'command' && now.known === null) loadCommands();
    const chat = chatNamed();
    const words = chat ? { icon: 'history', text: chat.title ? `Opens “\u2068${chat.title}\u2069”, in ${baseName(chat.cwd)}` : 'Opens the chat with this id' } : lineWords(now, baseName((currentChat() || {}).workspace || state.activeWorkspace));
    const show = !!words && !voice.active;
    const next = show ? JSON.stringify([words, now.kind]) : '';
    if (next === drawnLine) return;
    drawnLine = next;
    line.classList.toggle('hidden', !show);
    box.dataset.line = show ? now.kind : '';
    here.classList.toggle('hidden', !now.terminal);
    if (!show) return;
    lineMark.replaceChildren(icon(words.icon, 14));
    lineText.textContent = words.text;
    lineUsage.textContent = words.usage || '';
  };

  redraw = () => {
    // Everything that fills or empties the box ends here, whoever wrote.
    if (!hasContent()) begun.delete(key);
    else if (!begun.has(key)) {
      begun.add(key);
      engine.startAhead(true);
    }
    buttons.draw();
    drawLine();
    editor.draw(key, { quiet: voice.active });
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
    if (input.value.trim() && begun.has(key)) engine.startAhead(); // the beginning is told below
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
    if (ev.key === 'Tab' && ev.shiftKey && !ev.ctrlKey && !ev.altKey && !ev.metaKey) {
      ev.preventDefault();
      nextMode();
      return;
    }
    if (ev.key === 'Escape' && stopsHere()) {
      ev.preventDefault();
      stopAll();
      return;
    }
    const mod = IS_MAC ? ev.metaKey : ev.ctrlKey;
    if (ev.key === 'Enter' && ev.shiftKey && mod) {
      ev.preventDefault();
      if (hasContent()) submit('first');
      else queue.first();
      return;
    }
    if (ev.key !== 'Enter' || ev.shiftKey) return;
    if (prefs().sendKey === 'mod+enter' && !mod && !ev.altKey) return;
    ev.preventDefault();
    submit(ev.altKey ? 'next' : 'now');
  });
  // Esc closes the microphone wherever the keyboard is, before anything else
  // on the page takes the key. Only a menu or a dialog comes first.
  document.addEventListener(
    'keydown',
    (ev) => {
      if (ev.key !== 'Escape' || ev.isComposing || !voice.active) return;
      if (menuIsOpen() || mention.isOpen() || dialogIsOpen()) return;
      ev.preventDefault();
      ev.stopPropagation();
      cancelVoice();
    },
    true
  );
  document.addEventListener('keydown', (ev) => {
    if (ev.defaultPrevented || ev.isComposing || menuIsOpen() || dialogIsOpen()) return;
    // While it works on this computer, hears it, watches along or films, Esc anywhere in this window ends it.
    // Only what lies open above the page, or a field that is typed in, closes first.
    if (ev.key === 'Escape' && (controlOf(currentChat()) || isAlong(currentChat())) && !document.documentElement.hasAttribute('data-sidebar-over') && !(ev.target instanceof Element && ev.target.closest('input, textarea'))) {
      ev.preventDefault();
      stopAll();
      return;
    }
    const free = document.activeElement === document.body;
    if (voice.active) {
      if (ev.key !== 'Enter' || ev.shiftKey || document.activeElement.tagName === 'BUTTON') return;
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
  // Shift with the keys for pasting puts a long text into the line itself.
  let pasteAsIs = false;
  document.addEventListener('keydown', (ev) => (pasteAsIs = ev.shiftKey), true);
  document.addEventListener('pointerdown', () => (pasteAsIs = false), true);
  document.addEventListener('paste', (ev) => {
    if (voice.active || looking() || dialogIsOpen()) return;
    const target = ev.target instanceof Element ? ev.target : null;
    if (target && target !== input && target.closest('input, textarea, [contenteditable="true"]')) return;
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
    if (!data.files.length && isLongPaste(text) && !pasteAsIs) {
      ev.preventDefault();
      files.addText(text);
      focusComposer();
    } else if (data.files.length && (real || !text.trim())) {
      ev.preventDefault();
      files.addTransfer(data);
      focusComposer();
    } else if (target !== input && text) {
      ev.preventDefault();
      replaceText(input.selectionStart, input.selectionEnd, text);
    }
  });
  installDrop($('chat-view'), (data) => {
    if (looking()) return;
    files.addTransfer(data);
    focusComposer();
  });

  // ── Voice ──
  setVoiceBox({
    read: () => ({ key, value: input.value, start: input.selectionStart, end: input.selectionEnd, session: engine.sessionHere() }),
    write(where, value, start, end) {
      writeDraft(where, { text: value });
      if (where !== key) return;
      input.value = value;
      input.setSelectionRange(start, end);
      if (value.length - end < 80) input.scrollTop = input.scrollHeight;
      redraw();
    },
    focus: (where) => where === key && focusComposer(),
    // Only what the person sees goes out, and never a command.
    send: (where) => where === key && lineNow().kind === 'message' && submit(),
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
    if (document.activeElement === document.body) (asks.waiting() ? asks.focus : focusComposer)();
  });
  for (const name of ['busy', 'ask', 'live', 'commands']) on(name, redraw);
  on('draft', ({ chatId, text, files: own = [] }) => {
    const given = own.length ? filesGiven(own) : null;
    if (chatId === (currentChat() || {}).id) fillComposer(text, given);
    else writeDraft(`chat:${chatId}`, { text, ...(given ? { files: given } : {}) });
  });
  on('voice', redraw);
  on('prefs', redraw);

  action({ id: 'composer.focus', title: 'Write a message', group: 'Chat', icon: 'pencil', run: focusComposer });
  action({
    id: 'composer.attach',
    title: 'Attach files or pictures',
    group: 'Chat',
    icon: 'paperclip',
    run: async () => {
      files.addPaths(await window.meccha.pickFiles().catch(() => []));
      focusComposer();
    },
  });
  action({ id: 'composer.editor', title: 'Write in your editor', group: 'Chat', icon: 'external-link', keys: 'mod+shift+e', when: () => !voice.active, run: () => editor.open(key) });
  action({ id: 'composer.earlier', title: 'Search what you wrote before', group: 'Chat', icon: 'history', keys: 'mod+r', when: () => !voice.active, run: () => openEarlier(box, (text) => fillComposer(text)) });
  action({ id: 'composer.voice', title: 'Speak a message', group: 'Chat', icon: 'mic', keys: 'mod+shift+m', run: () => startVoice() });
  action({ id: 'mode.pick', title: 'Choose what Meccha may do', group: 'Chat', icon: 'hand', when: () => !voice.active, run: () => mode.open() });
  action({ id: 'model.pick', title: 'Choose the model', group: 'Chat', icon: 'cpu', when: () => !voice.active, run: () => model.open() });

  show();
}
