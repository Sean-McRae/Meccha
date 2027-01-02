// Voice mode: the chat's own session listens and speaks (docs/LIVE.md,
// `talk`). Here is what is known of it; talk-view.js draws it. The
// microphone and the voice belong to the program, never to this page.
import { emit, on } from './bus.js';
import { state, currentChat, createChat, prefs } from './state.js';
import { toSession } from './chat/engine.js';
import { voice, cancelVoice, offerModel } from './voice.js';
import { stopReading } from './aloud.js';

const NONE = { on: false, hands: 'free', held: false, id: null, chatId: null, state: '', large: true, live: '', theirs: '', own: '', speaks: false, upTo: 1, heard: '', question: null, notice: '', deaf: '', deafSays: '' };
export const talk = { ...NONE };

const changed = () => emit('talk', talk);
let count = 0;

/** The chat it belongs to. */
export const talkChat = () => (talk.on && state.chats[talk.chatId]) || null;
/** It is that of the chat on the screen. */
export const talksHere = () => talk.on && (currentChat() || {}).id === talk.chatId;

let ended = ''; // the one they ended last

/** Begin a talk in the chat on the screen, or bring back the one that runs. Answers an error text or null. */
export async function startTalk() {
  if (talk.on) {
    talk.large = true;
    changed();
    return null;
  }
  if (voice.active) cancelVoice();
  stopReading();
  const chat = currentChat() || createChat();
  count += 1;
  const id = `talk-${Date.now().toString(36)}-${count}`;
  Object.assign(talk, NONE, { on: true, id, chatId: chat.id, state: 'preparing', hands: prefs().talkHands === 'key' ? 'key' : 'free' });
  changed();
  const res = await toSession('liveTalk', chat, { talk: id, do: 'start', hands: talk.hands });
  // Ended meanwhile, by them: nothing to tell.
  if (!res.error || ended === id) return null;
  if (talk.id === id) over();
  return (res.failure && `${res.failure.title}. ${res.failure.detail}`) || res.error;
}

function over() {
  Object.assign(talk, NONE);
  changed();
}

/** Where it listens only while something is held: that went down, or up. */
export function holdTalk(down) {
  if (!talk.on || talk.hands !== 'key' || talk.held === down) return;
  talk.held = down;
  tellTalk(down ? 'press' : 'release');
}

/** 'stop' | 'mute' | 'unmute' | 'hush' | 'press' | 'release' */
export function tellTalk(word) {
  if (!talk.on) return;
  const { id, chatId } = talk;
  // Their end is the end, at once and whatever the session is at: the main
  // process sees to it that the microphone closes (main/chat.js, `endTalk`).
  if (word === 'stop') {
    ended = id;
    over();
  }
  Promise.resolve(window.meccha.liveTalk({ chat: chatId, talk: id, do: word })).catch(() => {});
}

export function showLarge(large) {
  talk.large = large;
  changed();
}

// What was missing for a yes Meccha says itself.
const HEARD = { allow: 'Allowed this once.', deny: 'Turned down.' };

const heard = {
  state(event) {
    talk.state = event.state;
    if (event.state !== 'speaking') talk.speaks = false;
  },
  levels(event) {
    emit('talk-levels', { levels: Array.isArray(event.levels) ? event.levels : [], voice: Number(event.voice) || 0 });
    return false;
  },
  text(event) {
    talk.live = String(event.text || '');
    if (talk.live && !talk.deaf) talk.deafSays = '';
  },
  said(event) {
    Object.assign(talk, { theirs: String(event.text || ''), live: '', own: '', upTo: 1, heard: '', deafSays: talk.deaf ? talk.deafSays : '' });
  },
  speaks(event) {
    Object.assign(talk, { own: String(event.text || ''), speaks: true, upTo: 1 });
  },
  // Not to its end: it is held there, and goes on when they wanted nothing.
  spoken(event) {
    Object.assign(talk, { speaks: false, upTo: event.heard < 1 ? Math.max(0, Number(event.heard) || 0) : 1 });
  },
  question(event) {
    talk.question = { ask: event.ask, say: String(event.say || ''), aloud: event.aloud === true };
    talk.heard = '';
  },
  heard(event) {
    Object.assign(talk, { theirs: String(event.text || ''), live: '', heard: HEARD[event.means] || '' });
  },
  notice(event) {
    talk.notice = event.message ? String(event.message) : '';
  },
  // Nothing it hears counts now, and why: it speaks itself, or this computer plays something.
  deaf(event) {
    talk.deaf = event.why === 'speaks' || event.why === 'plays' ? event.why : '';
    talk.deafSays = String(event.message || '');
  },
  needs_model(event) {
    over();
    offerModel(event.offer);
    return false;
  },
  error(event) {
    // What was heard and not sent is not lost.
    const lost = String(event.text || '').trim();
    over();
    emit('talk-failed', { message: [event.message, event.fix].filter(Boolean).join('. '), lost });
    return false;
  },
  ended() {
    over();
    return false;
  },
};

export function installTalkEvents() {
  on('talk-event', ({ id, event }) => {
    if (id !== talk.id || !Object.hasOwn(heard, event.type)) return;
    if (heard[event.type](event) !== false) changed();
  });
  // The question was answered, here or on the screen.
  on('ask', (chatId) => {
    if (!talk.question || chatId !== talk.chatId) return;
    const chat = talkChat();
    if (chat && chat.asks.some((a) => String(a.id) === String(talk.question.ask))) return;
    talk.question = null;
    changed();
  });
  // They clicked: "Click the camera" is done, however long the program takes to open it.
  on('camera-click', (chatId) => {
    if (!talk.on || chatId !== talk.chatId) return;
    talk.own = '';
    changed();
  });
  // Its process is gone, or the chat.
  on('live', (chatId) => {
    if (talk.on && chatId === talk.chatId && ((state.chats[chatId] || {}).live || { status: 'closed' }).status === 'closed') over();
  });
}
