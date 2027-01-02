// Says that a reply is ready, or that a question waits, while the person is
// elsewhere: once each, and only when it is worth coming back for.
import { state, openChat } from './state.js';
import { on } from './bus.js';
import { isRunning } from './chat/engine.js';
import { describeTool } from './chat/describe.js';
import { toast } from './ui/toast.js';
import { openDialog } from './ui/dialog.js';
import { h } from './ui/dom.js';

/** Plain words out of Markdown, one line, cut at a word. */
export function plain(text, max = 160) {
  const line = String(text || '')
    .replace(/```[\s\S]*?(```|$)/g, ' ')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/^\s*(#{1,6}|[-*+>]|\d+\.)\s+/gm, '')
    .replace(/[*`]+|(?<=^|\W)_+|_+(?=\W|$)/g, '')
    .replace(/\s+/g, ' ')
    .trim();
  if (line.length <= max) return line;
  return `${line.slice(0, max).replace(/\s+\S*$/, '')}…`;
}

/** { title, body } for a reply that ended, or null when there is nothing to say. */
export function noticeFor(chat, msg) {
  if (!chat || !msg || msg.stopped) return null;
  // The system keeps a list of what it was told: nothing of an incognito chat.
  if (chat.incognito) return { title: 'Incognito chat', body: msg.failure ? 'The reply ended with an error.' : 'The reply is ready.' };
  const title = chat.title || 'Meccha';
  if (msg.failure) return { title, body: `${msg.failure.title}. ${plain(msg.failure.detail, 120)}` };
  const denied = (msg.denials || []).filter((d) => !d.decided);
  if (denied.length) return { title, body: denied.length === 1 ? `Needs your yes: ${denied[0].summary || denied[0].tool}` : `Needs your yes for ${denied.length} actions` };
  const texts = (msg.blocks || []).filter((b) => b.type === 'text' && b.text.trim());
  return { title, body: plain(texts.length ? texts[texts.length - 1].text : '') || 'The reply is ready.' };
}

/** { title, body } for a question that waits. */
export function noticeForAsk(chat, ask) {
  if (chat.incognito) return { title: 'Incognito chat', body: 'Has a question for you' };
  const title = chat.title || 'Meccha';
  if (ask.kind === 'question') return { title, body: plain((ask.questions[0] || {}).question) || 'Has a question for you' };
  if (ask.kind === 'plan') return { title, body: 'Has a plan for you to read' };
  if (ask.kind === 'input') return { title, body: plain(ask.prompt) || 'Has a question for you' };
  return { title, body: `Needs your yes: ${plain(describeTool(ask.tool, ask.input) || ask.said || ask.title || ask.tool, 120)}` };
}

let installed = false;

export function installNotify() {
  if (installed) return;
  installed = true;
  on('finished', ({ chatId, msg }) => {
    if (!state.prefs.notifications) return;
    // More of it is already on its way (a waiting message was sent).
    setTimeout(() => {
      if (isRunning(chatId)) return;
      const notice = noticeFor(state.chats[chatId], msg);
      // The main process drops it when the window is in front.
      if (notice) window.meccha.notify({ ...notice, chatId }).catch(() => {});
    }, 0);
  });
  // Questions the person was told of, by process and id. One that came while
  // the window was in front is told when the person goes away without an answer.
  const told = new Set();
  const tell = async (chat) => {
    if (!chat || !state.prefs.notifications) return;
    for (const ask of chat.asks) {
      const key = `${ask.run} ${ask.id}`;
      if (told.has(key) || ask.answering) continue;
      told.add(key);
      const res = await window.meccha.notify({ ...noticeForAsk(chat, ask), chatId: chat.id }).catch(() => null);
      if (!res || !res.shown) told.delete(key);
    }
  };
  on('ask', (chatId) => tell(state.chats[chatId]));
  window.meccha.onWindowState(({ focused }) => {
    if (focused === false) for (const chat of Object.values(state.chats)) tell(chat);
  });
  window.meccha.onNotifyClick(({ chatId }) => openChat(chatId));
  Promise.resolve(window.meccha.storeAside?.()).then((path) => {
    if (!path) return;
    openDialog({
      title: 'Your saved chats could not be read',
      body: h('p.selectable', { style: { overflowWrap: 'anywhere' } }, `They were set aside in ${path}. Meccha starts without them.`),
      actions: [{ label: 'Close', kind: 'primary', autofocus: true }],
    });
  }).catch(() => {});
  on('saveFailed', (why) => toast(`Your chats could not be saved. ${why}`, { tone: 'error', ms: 12000 }));
  on('saveWorks', () => toast('Your chats are saved again.', { tone: 'ok' }));
}
