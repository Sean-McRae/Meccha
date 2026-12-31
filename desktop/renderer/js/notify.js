// Says that a reply is ready while the person is elsewhere: once per reply,
// and only when it is worth coming back for.
import { state, openChat } from './state.js';
import { on } from './bus.js';
import { isRunning } from './chat/engine.js';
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
  const title = chat.title || 'Meccha';
  if (msg.failure) return { title, body: `${msg.failure.title}. ${plain(msg.failure.detail, 120)}` };
  const denied = (msg.denials || []).length;
  if (denied) return { title, body: denied === 1 ? `Needs your yes: ${msg.denials[0].summary || msg.denials[0].tool}` : `Needs your yes for ${denied} actions` };
  const texts = (msg.blocks || []).filter((b) => b.type === 'text' && b.text.trim());
  return { title, body: plain(texts.length ? texts[texts.length - 1].text : '') || 'The reply is ready.' };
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
