// Full autonomy: Meccha asks nothing, neither for files and commands nor in
// programs and in the browser. It is on for one chat, or for every chat (then it
// stands in Meccha's own configuration). While it is on the window shows Full
// access, and the mode that was chosen stays as it is and counts again after it.
// Whether it is on is what the session says (`state.autonomy`), never what was
// wished.
import { state, currentChat, chatAutonomy, setChatAutonomy, autonomyFull, autonomyEverywhere, setAutonomyEverywhere, settingsOf, holdsBack, modeInfo, prefs, setPref } from './state.js';
import { emit, on } from './bus.js';
import { pushAutonomy } from './chat/engine.js';
import { SEEN_MS, askLine, openAsks } from './composer/ask-rules.js';
import { runQuietly } from './forms/run.js';
import { h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { openDialog } from './ui/dialog.js';
import { toast } from './ui/toast.js';
import { say } from './ui/say.js';

export const SETTING = 'autonomy'; // its name in /config
const isFull = (option) => /\bfull\b/i.test(option.label);

/** The setting as `/config` tells it: { on, full, ask } with the lines that change it, or null. */
export function autonomySetting(one) {
  const options = ((one && (one.options || one.actions)) || []).filter((o) => /^\/config set /.test(o.line));
  const full = options.find(isFull);
  const ask = options.find((o) => !isFull(o));
  return full && ask ? { on: one.value === full.label, full, ask } : null;
}

/** { on, chat: only here, everywhere } for the chat on screen, or the new one. */
export function autonomyHere(chat = currentChat()) {
  const full = autonomyFull(chat);
  const everywhere = autonomyEverywhere();
  return { on: full, chat: full && !everywhere, everywhere: full && everywhere };
}

/** Plan only and Refuse hold everything back: full autonomy does nothing there. */
export const autonomyRests = () => holdsBack(state.permissionMode);

export async function readAutonomy() {
  let res;
  try {
    res = await window.meccha.autonomyGet();
  } catch {}
  if (!res || res.ok === false || autonomyEverywhere() === (res.autonomy === 'full')) return;
  setAutonomyEverywhere(res.autonomy === 'full');
  emit('autonomy');
}

/** It was saved for every chat: those at work take it up at once. */
export function everywhereIs(full) {
  setAutonomyEverywhere(full);
  setChatAutonomy(currentChat(), null);
  pushAutonomy({ again: true, now: full ? 'full' : 'ask' });
  emit('autonomy');
}

async function saveEverywhere(full) {
  const res = await runQuietly('/config', { alone: true });
  const facts = res.data.find((d) => d && d.kind === 'config');
  const setting = autonomySetting(((facts && facts.settings) || []).find((s) => s.name === SETTING));
  const done = setting ? await runQuietly((full ? setting.full : setting.ask).line, { alone: true }) : { ok: false, markdown: res.ok ? 'This version of the Meccha program does not have it.' : res.markdown };
  if (!done.ok) {
    toast(`Full autonomy was not turned ${full ? 'on' : 'off'} for every chat. ${done.markdown}`, { tone: 'error' });
    return false;
  }
  everywhereIs(full);
  window.meccha.liveRefresh({}).catch(() => {});
  return true;
}

export const COVERS = [
  ['square-terminal', 'It changes files and runs commands, also outside this folder.'],
  ['app-window', 'It uses your programs and the browser, and your own mouse where a program follows nothing else.'],
  ['send', 'It sends, buys, shares and deletes without asking first. Much of that cannot be taken back.'],
  ['list-checks', 'At the end it lists what it sent, bought, shared and deleted, and what it left for you, such as a password.'],
];
export const coversEl = () => h('ul.covers', COVERS.map(([name, text]) => h('li', icon(name, 16), h('span', text))));

/** What holds it back all the same. */
export function stillAsks() {
  if (autonomyRests()) return `It rests while “${modeInfo(state.permissionMode).label}” is chosen, which holds everything back.`;
  return 'Your own rules still hold, Meccha’s own settings stay as they are, and a few commands are always refused, such as wiping a disk.';
}

// What becomes of an open ask when it is switched on, as the program says it in
// `ask.autonomy`. `waits`, or nothing from an older program: it stays open.
// `held`: asked in a mode that holds everything back, and that is over now.
const BECOMES = {
  runs: ['play', (where, line) => `The open question${where} goes ahead too: ${line}`],
  held: ['play', (where, line) => `The open question${where} may go ahead too: ${line}`],
  left: ['shield', (where, line) => `The open question${where} is not done, one of your rules or a safety check holds it: ${line}`],
  decided: ['circle-help', (where, line) => `Meccha answers its open question${where} itself: ${line}`],
};
const NAMED = 3;

/** What is settled with the switch: [{ icon, text }], what goes ahead first. */
export function settledWith({ every = false, chat = currentChat() } = {}) {
  const chats = every ? Object.values(state.chats).filter((c) => c === chat || !chatAutonomy(c)) : [chat];
  const all = chats.filter((c) => c && c.asks && c.asks.length && !holdsBack(settingsOf(c).mode)).flatMap((c) =>
    openAsks(c.asks).filter((ask) => !ask.answering).map((ask) => ({ ask, becomes: ask.autonomy === 'waits' && ask.held ? 'held' : ask.autonomy, where: c === chat ? '' : ` in “${c.title}”` })));
  return Object.entries(BECOMES).flatMap(([name, [sign, words]]) => all.filter((one) => one.becomes === name).map(({ ask, where }) => ({ icon: sign, text: words(where, askLine(ask)) })));
}

/** Explained once, before it is first on, and asked again when something open is settled with it. Answers whether to go on. */
export function agreeToAutonomy({ every = false, chat = currentChat() } = {}) {
  const explained = !!prefs().autonomyExplained;
  const settled = () => settledWith({ every, chat });
  if (explained && !settled().length) return Promise.resolve(true);
  const open = h('ul.covers', { id: 'autonomy-open', 'aria-live': 'polite' });
  let shown = '';
  let since = -Infinity; // when the lines last changed under the person's eyes
  const draw = () => {
    const lines = settled();
    const now = JSON.stringify(lines);
    if (now === shown) return;
    if (open.isConnected) since = performance.now();
    shown = now;
    const more = lines.length - NAMED;
    open.classList.toggle('hidden', !lines.length);
    open.replaceChildren(...lines.slice(0, NAMED).map((l) => h('li', icon(l.icon, 16), h('span.selectable', { dir: 'auto' }, l.text))), ...(more > 0 ? [h('li', icon('ellipsis', 16), h('span', `And ${more} more.`))] : []));
  };
  draw();
  const offs = ['ask', 'live', 'mode', 'autonomy'].map((name) => on(name, draw));
  return new Promise((resolve) => {
    const el = openDialog({
      title: 'Turn on full autonomy?',
      className: 'autonomy-dialog',
      body: ['Meccha then works from start to finish and asks you nothing.', open, ...(explained ? [] : [coversEl(), h('p', stillAsks()), h('p', 'The top of the window and the message box show that it is on. One click there turns it off, and Stop always stops the work.')])],
      actions: [
        { label: 'Cancel', autofocus: true },
        // A yes is for what could be read: not for a line that has just come.
        { label: 'Turn on full autonomy', kind: 'danger', value: true, run: () => performance.now() - since >= SEEN_MS },
      ],
      onClose: (yes) => {
        for (const off of offs) off();
        if (yes) setPref('autonomyExplained', true);
        resolve(!!yes);
      },
    });
    el.setAttribute('aria-describedby', `${el.getAttribute('aria-describedby')} autonomy-open`);
  });
}

export async function turnOn({ every = false } = {}) {
  const chat = currentChat();
  if (!(await agreeToAutonomy({ every, chat }))) return;
  if (every) {
    if (!(await saveEverywhere(true))) return;
  } else {
    setChatAutonomy(chat, 'full');
    pushAutonomy();
    emit('autonomy');
  }
  say(`Full autonomy is on in ${every ? 'every chat' : 'this chat'}.`);
}

/** Off at once in this chat, and wherever else it was turned on from here. */
export async function turnOff() {
  const chat = currentChat();
  const every = autonomyEverywhere();
  if (!every && !autonomyHere(chat).on) return;
  // Said to this session first: saving takes a moment.
  setChatAutonomy(chat, !every && chatAutonomy(chat) === 'full' ? null : 'ask');
  pushAutonomy();
  emit('autonomy');
  if (every && !(await saveEverywhere(false))) return;
  toast(`Full autonomy is off${every ? ' in every chat' : ''}. Meccha asks before important steps.`);
}

export function installAutonomy() {
  readAutonomy();
  window.addEventListener('focus', readAutonomy); // the terminal may have changed it
  on('chat', () => emit('autonomy'));
  on('autonomy-ends', () => {
    pushAutonomy();
    emit('autonomy');
    toast(`Full autonomy is off in this chat. ${modeInfo(state.permissionMode).detail}`);
  });
  // The session ended it by itself, as by a mode chosen in the chat's own words.
  on('autonomy-ended', async (id) => {
    emit('autonomy');
    await readAutonomy();
    const chat = state.chats[id];
    if (chat && !autonomyEverywhere() && chatAutonomy(chat) === 'ask') setChatAutonomy(chat, null);
  });
  on('autonomy-refused', () => toast('Full autonomy did not come on here: the Meccha program of this chat does not allow it. It goes on asking.', { tone: 'error' }));
}

const quiet = 'Sending, buying, sharing and deleting need your yes';
/** The three rows of the mode menu. */
export function autonomyItems(done = () => {}) {
  const now = autonomyHere();
  const go = (work) => () => {
    done();
    work();
  };
  return [
    { label: 'Ask before important steps', detail: `${quiet}.`, icon: 'hand', words: 'autonomy', checked: !now.on, run: go(turnOff) },
    { label: 'Full autonomy in this chat', detail: 'Works from start to finish and asks nothing.', node: h('span.warn-ink', icon('zap')), checked: now.chat, run: go(() => (now.chat ? null : now.everywhere ? null : turnOn())), disabled: now.everywhere },
    { label: 'Full autonomy in every chat', detail: 'The same, also in new chats.', node: h('span.warn-ink', icon('zap')), checked: now.everywhere, run: go(() => (now.everywhere ? null : turnOn({ every: true }))) },
  ];
}

/** The sign at the message box, and at the top of the window. A click turns it off. */
export function autonomyChip(done = () => {}, side = 'top') {
  const chip = h('button.chip.autonomy-chip.hidden', { type: 'button', onclick: () => { done(); turnOff(); } }, icon('zap', 14), h('span', 'Full autonomy'), icon('x', 12));
  const draw = () => {
    const now = autonomyHere();
    chip.classList.toggle('hidden', !now.on);
    const rests = autonomyRests();
    chip.classList.toggle('warn', !rests);
    chip.dataset.tip = `${rests ? stillAsks() : 'Meccha works without asking you anything.'} Click to turn it off${now.everywhere ? ' in every chat' : ''}.`;
    chip.dataset.tipSide = side;
    chip.setAttribute('aria-label', `Full autonomy is on in ${now.everywhere ? 'every chat' : 'this chat'}. Turn it off`);
  };
  for (const name of ['autonomy', 'mode', 'live']) on(name, draw);
  draw();
  return { el: chip };
}
