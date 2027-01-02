// A command run for a form of this window: what it says comes back to the form
// and does not stand in the conversation. The session is the chat's own, so it
// knows the mission and the messages; what it asks is asked above the message
// box, as always.
import { state, currentChat, newId, settingsOf } from '../state.js';

const running = new Map(); // id → { chat, run, markdown, data, tell, done }
let listening = false;

function listen() {
  if (listening) return;
  listening = true;
  window.meccha.onLiveEvent(({ events }) => {
    for (const event of events || []) {
      const mine = event && event.type === 'output' && running.get(event.id);
      if (!mine) continue;
      mine.markdown += event.markdown || '';
      if (event.data) mine.data.push(event.data);
      if (event.done) finish(event.id, event.ok !== false);
      else mine.tell(mine);
    }
  });
  window.meccha.onLiveClosed(({ chat, run }) => {
    for (const [id, mine] of running) {
      if (mine.chat !== chat || (mine.run && mine.run !== run)) continue;
      mine.markdown = mine.markdown || 'Meccha ended before it could answer.';
      finish(id, false);
    }
  });
}

function finish(id, ok) {
  const mine = running.get(id);
  running.delete(id);
  mine.done({ ok, markdown: mine.markdown.trim(), data: mine.data });
}

// Without a chat a command still has its folder: a session of its own, that no
// chat shows and that ends by itself when nothing is asked of it.
const aside = (folder) => `aside-${[...String(folder)].reduce((n, c) => (Math.imul(n, 31) + c.charCodeAt(0)) >>> 0, 7).toString(36)}`;

/**
 * runQuietly('/memory') → { ok, markdown, data: [facts…] }. `tell` hears what
 * comes in before the end. `alone`: not in the chat, only in its folder; it
 * then need not wait for the reply that runs.
 */
export async function runQuietly(line, { chat = currentChat(), alone = false, tell = () => {} } = {}) {
  listen();
  const folder = (chat && chat.workspace) || state.activeWorkspace;
  const own = chat && !alone;
  const secret = !!chat && chat.incognito === true;
  const id = newId('f');
  const answer = new Promise((done) => running.set(id, { chat: own ? chat.id : secret ? `${chat.id}-aside` : aside(folder), run: null, markdown: '', data: [], tell, done }));
  const { mode, model, effort } = settingsOf(chat) || {};
  let res;
  try {
    res = await window.meccha.liveCommand({ chat: running.get(id).chat, cwd: folder, sessionId: own ? chat.sessionId || chat.ownSession || null : null, incognito: secret, mode, model, effort, id, line });
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  if (res && !res.error) {
    if (running.has(id)) running.get(id).run = res.run;
  } else if (running.has(id)) {
    running.get(id).markdown = res && res.failure ? `${res.failure.title}. ${res.failure.detail}` : (res && res.error) || 'Meccha gave no answer.';
    finish(id, false);
  }
  return answer;
}
