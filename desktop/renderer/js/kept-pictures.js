// The pictures of programs and pages that Meccha keeps with a chat: what they
// take, in words, and the one time it is said that they take a lot. Nothing
// here deletes anything.
import { state, setPref } from './state.js';
import { runAction } from './actions.js';
import { on } from './bus.js';
import { toast } from './ui/toast.js';

const [KB, MB, GB] = [2 ** 10, 2 ** 20, 2 ** 30];
const MUCH = 2 * GB;
// A disk is nearly full with less than a twentieth of it free, and less than this.
const FREE = 10 * GB;
const HELPS = 100 * MB; // less would not make room

export function sizeText(bytes) {
  if (bytes >= GB) return `${(bytes / GB).toFixed(1)} GB`;
  if (bytes >= MB) return `${Math.round(bytes / MB)} MB`;
  return `${Math.max(1, Math.round(bytes / KB))} KB`;
}
export const countText = (n) => (n === 1 ? '1 picture' : `${n.toLocaleString('en-US')} pictures`);

/** After a deletion: what went, and what stays and why. */
export function goneText({ pictures, bytes, in_use: used = 0, working = 0 }) {
  return [
    pictures ? `${countText(pictures)} deleted, ${sizeText(bytes)}.` : 'Nothing was deleted.',
    used === 1 && '1 stays because a report shows it.',
    used > 1 && `${used.toLocaleString('en-US')} stay because a report shows them.`,
    working === 1 && 'One chat was left out: Meccha works in it now.',
    working > 1 && `${working} chats were left out: Meccha works in them now.`,
  ].filter(Boolean).join(' ');
}

/** Before a chat is deleted for good: the sentences that say what goes with it, and what stays. */
export function chatGoes(title, { pictures, in_use: used, session_bytes: bytes, open }, pasted) {
  const more = [pictures && `${countText(pictures)} Meccha kept of programs and pages`, pasted && `${countText(pasted)} you pasted`].filter(Boolean);
  return [
    `“\u2068${title}\u2069” is deleted from this computer, with all that was said in it${more.length ? ` and ${more.join(' and ')}` : ''}. That is ${sizeText(bytes)} in all, and it cannot be undone.`,
    used ? `A report in it shows ${used} of the pictures. They go too.` : '',
    open === 'unknown' ? 'Meccha cannot tell whether this chat is open in another window, in a terminal for example. Close it there first.' : '',
    'Files in your folders stay, and so does what Meccha noted in its memory.',
  ].filter(Boolean);
}

/** The pasted files of a chat that no other chat has too. */
export function pastedOnlyIn(chat, chats) {
  const of = (one) => (one.messages || []).flatMap((m) => m.attachments || []).map((a) => a && a.path).filter(Boolean);
  const others = new Set(Object.values(chats).filter((one) => one.id !== chat.id).flatMap(of));
  return [...new Set(of(chat))].filter((path) => !others.has(path));
}

/** 'disk', 'size' or nothing to say. */
export function tooMuch({ bytes, free, size }) {
  if (size > 0 && free < size / 20 && free < FREE && bytes >= HELPS) return 'disk';
  return bytes > MUCH ? 'size' : '';
}

/** Whether it is said, after `said` was. */
export const toSay = (now, said) => !!now && now !== said && said !== 'disk';

/** Whether a chat waits for an answer: in a small window a notice would lie over the question. */
export const asksNow = (chats) => Object.values(chats).some((chat) => (chat.asks || []).length > 0);

/** The moment at which somebody sees a notice and it is in nobody's way. */
const goodMoment = () =>
  new Promise((done) => {
    const look = () => {
      if (!document.hasFocus() || asksNow(state.chats)) return;
      window.removeEventListener('focus', look);
      off();
      done();
    };
    const off = on('ask', look);
    window.addEventListener('focus', look);
    look();
  });

/** Look once, some time after the start, and say it if they take a lot. */
export async function lookAtRoom() {
  const res = await window.meccha.keptRoom().catch(() => null);
  if (!res || !res.ok) return;
  const now = tooMuch(res);
  const said = state.prefs.picturesSaid;
  if (!now && said) setPref('picturesSaid', '');
  if (!toSay(now, said)) return;
  await goodMoment();
  setPref('picturesSaid', now);
  toast(`${now === 'disk' ? `Your disk is nearly full: ${sizeText(res.free)} free. ` : ''}The pictures Meccha keeps with your chats take ${sizeText(res.bytes)}. You choose in Settings what stays.`, {
    ms: 12000,
    action: { label: 'Settings', run: () => runAction('settings.open', 'computer', 'kept-pictures') },
  });
}
