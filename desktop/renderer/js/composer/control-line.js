// Meccha works beside the person, in a window of its own choice and with a
// cursor of its own. A calm line above the message box says where, and asks
// there when it needs the mouse they share. Stop is in the message box, once.
import { currentChat } from '../state.js';
import { on } from '../bus.js';
import { runAction } from '../actions.js';
import { answer, isRunning, stopListening } from '../chat/engine.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { worksElsewhere } from '../sessions.js';
import { controlOf, controlWords, isMouseAsk, listeningOf, watchingOf } from '../activity.js';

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

/** A line that names what goes on beside the work in this chat, for as long as it does, with a Stop. `of` says what: { names, what } or null. */
function createBesideLine({ label, sign, says, ends, of, whole = false }) {
  const whose = h('strong', { role: 'status' });
  const what = h(`span.control-what.tnum${whole ? '' : '.truncate'}`, { dir: 'auto' });
  const end = h('button.btn.quiet.sm', { type: 'button', onclick: () => stopListening(currentChat().id) }, 'Stop');
  const el = h('div.control-line.hidden', { role: 'group', 'aria-label': label }, h('span.control-mark', icon(sign, 16)), h('span.grow', whose, what), end);
  const draw = () => {
    const chat = currentChat();
    const now = of(chat);
    el.classList.toggle('hidden', !now);
    if (!now) return;
    const words = `${says} ${list.format(now.names)}`;
    if (whose.textContent !== words) whose.textContent = words;
    if (what.textContent !== now.what) what.textContent = now.what;
    end.dataset.tip = isRunning(chat.id) ? `${ends}, and this reply` : ends;
  };
  for (const name of ['message', 'busy', 'live', 'progress']) on(name, (it) => (it && it.chatId ? it.chatId : it) === (currentChat() || {}).id && draw());
  on('chat', draw);
  draw();
  return { el };
}

/** Whose sound Meccha hears. */
export const createListenLine = () => createBesideLine({ label: 'What Meccha listens to', sign: 'volume-2', says: 'Listening to', ends: 'Stop listening and watching', of: listeningOf });
/** What it watches along. */
export const createWatchLine = () => createBesideLine({ label: 'What Meccha watches', sign: 'eye', says: 'Watching', ends: 'Stop watching and listening', whole: true, of: (chat) => watchingOf(chat) });
