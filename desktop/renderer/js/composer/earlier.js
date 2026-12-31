// What the person wrote before, in every chat, to find and to use again.
import { state } from '../state.js';
import { showMenu } from '../ui/menu.js';
import { toast } from '../ui/toast.js';
import { shortTime } from '../chat-list.js';

/** The latest first, each text once: [{ text, at, title }]. */
export function earlierMessages(chats) {
  const all = Object.values(chats).flatMap((chat) => (chat.messages || []).filter((m) => (m.role === 'user' && m.text) || (m.role === 'command' && m.line)).map((m) => ({ text: m.text || m.line, at: m.at || chat.updatedAt || 0, title: chat.title })));
  const seen = new Set();
  return all.sort((a, b) => b.at - a.at).filter((m) => !seen.has(m.text) && seen.add(m.text));
}

export function openEarlier(anchor, take) {
  const list = earlierMessages(state.chats);
  if (!list.length) return void toast('You have not written anything yet.');
  const line = (text) => {
    const flat = text.replace(/\s+/g, ' ').trim();
    return flat.length > 100 ? `${flat.slice(0, 99).trimEnd()}…` : flat;
  };
  showMenu(anchor, list.map((m) => ({ label: line(m.text), words: m.text, detail: [m.text.startsWith(m.title) ? '' : m.title, shortTime(m.at)].filter(Boolean).join(' · '), run: () => take(m.text) })), { search: 'Search what you wrote before', width: Math.round(anchor.getBoundingClientRect().width) });
}
