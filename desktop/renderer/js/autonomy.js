// Full autonomy: Meccha works in programs and in the browser without asking.
// It is on for one chat, or for every chat (then it stands in Meccha's own
// configuration). Files and commands keep the mode the person chose. Whether
// it is on is what the session says (`state.autonomy`), never what was wished.
import { state, currentChat, chatAutonomy, setChatAutonomy, modeInfo, prefs, setPref } from './state.js';
import { emit, on } from './bus.js';
import { pushAutonomy } from './chat/engine.js';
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

let everywhere = false;

/** { on, chat: only here, everywhere } for the chat on screen, or the new one. */
export function autonomyHere(chat = currentChat()) {
  const own = chatAutonomy(chat);
  const live = chat && chat.live.status === 'ready' ? chat.live.autonomy : null;
  const full = live ? live === 'full' : own ? own === 'full' : everywhere;
  return { on: full, chat: full && !everywhere, everywhere: full && everywhere };
}

/** Plan only and Refuse hold everything back: full autonomy does nothing there. */
export const autonomyRests = () => ['plan', 'dontAsk'].includes(state.permissionMode);

export async function readAutonomy() {
  let res;
  try {
    res = await window.meccha.autonomyGet();
  } catch {}
  if (!res || res.ok === false || everywhere === (res.autonomy === 'full')) return;
  everywhere = res.autonomy === 'full';
  emit('autonomy');
}

/** It was saved for every chat: those at work take it up at once. */
export function everywhereIs(full) {
  everywhere = full;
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
  ['app-window', 'It uses your programs and the browser, and your own mouse where a program follows nothing else.'],
  ['send', 'It sends, buys, shares and deletes without asking first. Much of that cannot be taken back.'],
  ['list-checks', 'At the end it lists what it sent, bought, shared and deleted, and what it left for you, such as a password.'],
];
export const coversEl = () => h('ul.covers', COVERS.map(([name, text]) => h('li', icon(name, 16), h('span', text))));

/** What still asks: files and commands, in the words of the mode in use. */
export function stillAsks() {
  if (autonomyRests()) return `It rests while “${modeInfo(state.permissionMode).label}” is chosen, which holds everything back.`;
  if (state.permissionMode === 'bypassPermissions') return 'Files and commands do not ask either, because Full access is on.';
  return `Files and commands keep your choice under Permissions, now “${modeInfo(state.permissionMode).label}”, and may still ask.`;
}

/** Explained once, before it is first on. Answers whether to go on. */
export function agreeToAutonomy() {
  if (prefs().autonomyExplained) return Promise.resolve(true);
  return new Promise((resolve) =>
    openDialog({
      title: 'Turn on full autonomy?',
      className: 'autonomy-dialog',
      body: ['In your programs and in the browser, Meccha then works from start to finish without asking you.', coversEl(), h('p', stillAsks()), h('p', 'The message box shows that it is on. One click there turns it off, and Stop always stops the work.')],
      actions: [
        { label: 'Cancel', autofocus: true },
        { label: 'Turn on full autonomy', kind: 'danger', value: true },
      ],
      onClose: (yes) => {
        if (yes) setPref('autonomyExplained', true);
        resolve(!!yes);
      },
    })
  );
}

export async function turnOn({ every = false } = {}) {
  const chat = currentChat();
  if (!(await agreeToAutonomy())) return;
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
  const every = everywhere;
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
    { label: 'Full autonomy in this chat', detail: 'Works from start to finish without asking.', node: h('span.warn-ink', icon('zap')), checked: now.chat, run: go(() => (now.chat ? null : now.everywhere ? null : turnOn())), disabled: now.everywhere },
    { label: 'Full autonomy in every chat', detail: 'The same, also in new chats.', node: h('span.warn-ink', icon('zap')), checked: now.everywhere, run: go(() => (now.everywhere ? null : turnOn({ every: true }))) },
  ];
}

/** The sign at the message box. A click turns it off. */
export function autonomyChip(done = () => {}) {
  const chip = h('button.chip.autonomy-chip.hidden', { type: 'button', onclick: () => { done(); turnOff(); } }, icon('zap', 14), h('span', 'Full autonomy'), icon('x', 12));
  const draw = () => {
    const now = autonomyHere();
    chip.classList.toggle('hidden', !now.on);
    const rests = autonomyRests();
    chip.classList.toggle('warn', !rests);
    chip.dataset.tip = `${rests ? stillAsks() : 'Meccha works in programs and in the browser without asking.'} Click to turn it off${now.everywhere ? ' in every chat' : ''}.`;
    chip.dataset.tipSide = 'top';
    chip.setAttribute('aria-label', `Full autonomy is on in ${now.everywhere ? 'every chat' : 'this chat'}. Turn it off`);
  };
  for (const name of ['autonomy', 'mode', 'live']) on(name, draw);
  draw();
  return { el: chip };
}
