// Unsent messages. Every chat has one, and so has the home screen of every
// folder; they are part of the saved state, so a restart loses none.
import { state, currentChat, persist } from '../state.js';

/** Which draft is on screen: "chat:ID" or "home:FOLDER". */
export function draftKey() {
  const chat = currentChat();
  return chat ? `chat:${chat.id}` : `home:${state.activeWorkspace}`;
}

export const homeKey = (path) => `home:${path}`;

export function readDraft(key) {
  if (key.startsWith('chat:')) {
    const chat = state.chats[key.slice(5)] || {};
    return { text: chat.draft || '', files: chat.draftFiles || [] };
  }
  const saved = (state.homeDrafts || {})[key.slice(5)] || {};
  return { text: saved.text || '', files: saved.files || [] };
}

export function writeDraft(key, { text, files }) {
  const now = readDraft(key);
  const next = { text: text === undefined ? now.text : text, files: (files === undefined ? now.files : files).filter((f) => f.path || f.text) };
  if (key.startsWith('chat:')) {
    const chat = state.chats[key.slice(5)];
    if (!chat) return;
    chat.draft = next.text;
    if (next.files.length) chat.draftFiles = next.files;
    else delete chat.draftFiles;
  } else {
    state.homeDrafts = state.homeDrafts || {};
    if (next.text || next.files.length) state.homeDrafts[key.slice(5)] = next;
    else delete state.homeDrafts[key.slice(5)];
  }
  persist();
}

/** Take a draft along to another place, unless something is written there already. */
export function moveDraft(from, to) {
  if (from === to) return false;
  const there = readDraft(to);
  const here = readDraft(from);
  if (there.text.trim() || there.files.length || (!here.text && !here.files.length)) return false;
  writeDraft(to, here);
  writeDraft(from, { text: '', files: [] });
  return true;
}
