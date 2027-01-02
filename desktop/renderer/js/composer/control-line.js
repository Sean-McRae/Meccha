// Meccha works beside the person, in a window of its own choice and with a
// cursor of its own. A calm line above the message box says where, and asks
// there when it needs the mouse they share. Stop is in the message box, once.
import { state, currentChat } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { answer, isRunning, stopListening, stopWatching } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { focusHome, keepFocus } from '../ui/focus.js';
import { worksElsewhere } from '../sessions.js';
import { controlOf, controlWords, isMouseAsk, listeningOf, recordingOf, watchedApart, watchingOf } from '../activity.js';

export function createControlLine() {
  const where = h('strong');
  const what = h('span.control-what.truncate', { dir: 'auto' });
  let ask = null; // the one for the mouse

  const say = async (choice) => {
    const res = await answer(currentChat().id, ask.id, { choice });
    if (res && res.error) toast(res.error, { tone: 'error' });
  };
  const allow = h('button.btn.sm.control-allow', { type: 'button', onclick: () => say('allow') }, 'Yes');
  const later = h('button.btn.quiet.sm', { type: 'button', onclick: () => say('deny') }, 'No');
  const watch = h('button.btn.quiet.sm', { type: 'button', onclick: () => runAction('panel.show', 'screen', { wide: true }) }, 'Watch');
  const el = h('div.control-line.hidden', { role: 'group', 'aria-label': 'What Meccha does on this computer' }, h('span.control-mark', icon('app-window', 16)), h('span.grow', { role: 'status' }, where, what), later, allow, watch);

  const draw = () => {
    const chat = currentChat();
    const now = controlOf(chat);
    ask = ((chat && chat.asks) || []).find((a) => isMouseAsk(a) && !a.answering) || null;
    el.classList.toggle('hidden', !now && !ask);
    el.classList.toggle('asks', !!ask); // what it asks for is there to the last word
    what.classList.toggle('truncate', !ask);
    if (!now && !ask) return;
    const app = (ask && ask.app) || (now && now.app) || '';
    const words = [controlWords({ ...now, app, ask }), ask ? ask.reason || (app && `For ${app}`) || '' : now.wait ? app : now.what];
    // Said again only when it is something else.
    if (where.textContent !== words[0]) where.textContent = words[0];
    if (what.textContent !== words[1]) what.textContent = words[1];
    for (const b of [allow, later]) b.classList.toggle('hidden', !ask);
    watch.classList.toggle('hidden', !!ask);
  };
  for (const name of ['message', 'busy', 'view', 'ask']) on(name, (it) => (it && it.chatId ? it.chatId : it) === (currentChat() || {}).id && draw());
  on('chat', draw);
  draw();
  return { el };
}

/** Says that this chat is at work in a terminal or another window. */
export function createElsewhereLine() {
  const el = h('div.control-line.hidden', { role: 'status' }, h('span.control-mark', icon('square-terminal', 16)), h('span.grow', h('strong', 'At work elsewhere'), h('span.control-what', 'Another window or a terminal works on this chat. What it writes appears here.')));
  const draw = () => el.classList.toggle('hidden', !worksElsewhere(currentChat()));
  for (const name of ['chat', 'sessions', 'busy']) on(name, draw);
  draw();
  return { el };
}

const list = new Intl.ListFormat('en');

/** The chats a line speaks of, with what `of` says of each: { names, what }. The one on the screen, or `everywhere` all in which it goes on. */
export function chatsOf(of, everywhere = false) {
  const here = currentChat();
  const all = everywhere ? [here, ...Object.values(state.chats).filter((c) => c !== here)] : [here];
  return all.flatMap((chat) => {
    const now = of(chat);
    return now ? [{ chat, now: chat === here ? now : { ...now, what: [now.what, chat.title].filter(Boolean).join(' · ') } }] : [];
  });
}

/** What a stop ends in these chats: one ends all that goes on beside the work. */
export function endsWhat(chats) {
  const ends = [['listening', listeningOf], ['watching', (c) => watchingOf(c) || watchingOf(c, true)], ['recording', recordingOf]].filter(([, of]) => chats.some(of)).map(([word]) => word);
  return `Stop ${list.format(ends)}`;
}

/** A line that names what goes on beside the work, for as long as it does, with a Stop. `of` says what of a chat: { names, what } or null; `apart` those of it that can end alone, by `endOne`: [{ id, name }]. */
function createBesideLine({ label, sign, says, of, whole = false, everywhere = false, apart = () => [], endOne = null }) {
  const whose = h('strong', { role: 'status' });
  const what = h(`span.control-what.tnum${whole ? '' : '.truncate'}`, { dir: 'auto' });
  const each = h('span.control-each.hidden');
  const end = h('button.btn.quiet.sm', { type: 'button', onclick: async () => {
    ending(true);
    const all = await Promise.all(chatsOf(of, everywhere).map(({ chat }) => stopListening(chat.id)));
    const failed = all.find((res) => res && res.error);
    if (!failed) return;
    ending(false);
    toast(failed.error, { tone: 'error' });
  } }, 'Stop');
  // The click was seen: a film is finished first, and that takes a moment.
  let timer = null;
  let ends = false;
  let stop = 'Stop';
  const ending = (now) => {
    clearTimeout(timer);
    ends = now;
    end.disabled = now;
    end.textContent = now ? 'Stopping…' : stop;
    if (now) timer = setTimeout(() => ending(false), 8000); // it may be tried again
  };
  const el = h('div.control-line.hidden', { role: 'group', 'aria-label': label }, h('span.control-mark', icon(sign, 16)), h('span.grow', whose, each, what), end);
  let shown = '';
  const drawEach = (all) => {
    const ones = all.flatMap(({ chat }) => apart(chat).map((one) => ({ ...one, chat: chat.id })));
    const now = JSON.stringify(ones);
    if (now === shown) return;
    shown = now;
    each.classList.toggle('hidden', !ones.length);
    stop = ones.length ? 'Stop all' : 'Stop';
    if (!ends) end.textContent = stop;
    whose.classList.toggle('sr-only', ones.length > 0); // the names stand in the buttons then
    const row = ({ id, name, chat }) => h('button.btn.sm.control-one', { type: 'button', 'aria-label': `Stop ${says.toLowerCase()} ${name}`, dataset: { tip: 'Stop only this' }, onclick: async () => {
      const res = await endOne(chat, id);
      if (res && res.error) toast(res.error, { tone: 'error' });
    } }, h('span.truncate', { dir: 'auto' }, name), icon('x', 14));
    keepFocus(each, () => each.replaceChildren(...(ones.length ? [h('span', { 'aria-hidden': 'true' }, says), ...ones.map(row)] : [])), () => (end.getClientRects().length ? end.focus() : focusHome()));
  };
  const draw = () => {
    const all = chatsOf(of, everywhere);
    el.classList.toggle('hidden', !all.length);
    drawEach(all);
    if (!all.length) {
      if (ends) ending(false);
      return;
    }
    const words = `${says} ${list.format([...new Set(all.flatMap(({ now }) => now.names))])}`;
    if (whose.textContent !== words) whose.textContent = words;
    const more = all.map(({ now }) => now.what).filter(Boolean).join(' · ');
    if (what.textContent !== more) what.textContent = more;
    const chats = all.map(({ chat }) => chat);
    end.dataset.tip = `${endsWhat(chats)}${chats.some((c) => isRunning(c.id)) ? ', and the reply that runs' : ''}`;
  };
  for (const name of ['message', 'busy', 'live', 'progress']) on(name, (it) => (everywhere || (it && it.chatId ? it.chatId : it) === (currentChat() || {}).id) && draw());
  on('chat', draw);
  draw();
  return { el };
}

/** Whose sound Meccha hears. */
export const createListenLine = () => createBesideLine({ label: 'What Meccha listens to', sign: 'volume-2', says: 'Listening to', of: listeningOf });
/** What it watches along. */
export const createWatchLine = () => createBesideLine({ label: 'What Meccha watches', sign: 'eye', says: 'Watching', whole: true, of: (chat) => watchingOf(chat), apart: watchedApart, endOne: stopWatching });
/** What it films. In every chat: a film may show whatever the person does meanwhile. */
export const createRecordLine = () => createBesideLine({ label: 'What Meccha records', sign: 'circle-dot', says: 'Recording', everywhere: true, of: recordingOf });
