// What the program keeps of a conversation, as messages of the window.
import { resultText, toolBlock } from './engine.js';
import { withoutCost } from '../activity.js';
import { takeWords } from './words.js';

// How the program ends what was not finished (src/sessions.rs, src/agent.rs).
const CUT = /\s*\[(?:The reply stops here: the session ended while it was being written\.|The user stopped this reply here\.)\]\s*$/;
const NOT_FINISHED = /^(?:This tool call did not finish: the session ended|Interrupted by user before this tool finished)/;

/** What a helper did, as its session keeps it: one list of steps. */
function messagesOfHelper({ entries, prompt, report }) {
  const blocks = [];
  for (const [i, e] of entries.entries()) {
    if (!e) continue;
    if (e.kind === 'text' || e.kind === 'thinking') blocks.push({ type: e.kind, text: String(e.text || '') });
    else if (e.kind === 'tool') blocks.push({ ...toolBlock({ id: `h${i}`, name: e.name || '', input: e.input || {} }, 'running'), summary: String(e.text || ''), startedAt: null });
    else if (e.kind === 'tool_result') {
      const tool = blocks.find((b) => b.type === 'tool' && b.status === 'running' && b.name === e.name) || blocks.find((b) => b.type === 'tool' && b.status === 'running');
      if (tool) Object.assign(tool, { status: e.is_error ? 'error' : 'ok', result: String(e.text || '') });
    }
  }
  if (report && !blocks.some((b) => b.type === 'text' && b.text.trim() === String(report).trim())) blocks.push({ type: 'text', text: String(report) });
  return [
    ...(prompt ? [{ role: 'user', text: String(prompt), attachments: [] }] : []),
    ...(blocks.length ? [{ role: 'assistant', blocks, done: true, error: false, notes: [], meta: null }] : []),
  ];
}

const SOURCE = { Computer: 'computer', Browser: 'browser' };
const viewOf = ({ path, width, height }, tool, at) => ({ source: SOURCE[tool.name] || 'step', path, width: width || 0, height: height || 0, pointer: null, click: false, what: SOURCE[tool.name] ? String((tool.input || {}).action || '').replace(/_/g, ' ') : '', app: '', window: null, wait: '', at: at || 0 });

/** The person's words in a message of the program; '' when they are not in it. */
function wordsOf(raw, content) {
  if (typeof raw.said === 'string') return raw.said.trim();
  // A program from before `said` was always there.
  return content
    .filter((c) => c && c.type === 'text' && typeof c.text === 'string' && !/^\s*<\w+>/.test(c.text))
    .map((c) => c.text)
    .join('\n\n')
    .trim();
}

/**
 * Messages of the window from a session, or a helper's record, of the CLI.
 * The program keeps one message for each model call; one reply here is all of
 * them up to the next thing the person said. One that did not end is
 * `stopped`, also when nothing of it was written yet. `runs`: it goes on, and
 * a step without its result is still at it.
 */
export function messagesFromCli(detail, { runs = false } = {}) {
  if (detail && !detail.messages && Array.isArray(detail.entries)) return messagesOfHelper(detail);
  const out = [];
  const model = (detail && detail.meta && detail.meta.model) || null;
  const tools = new Map();
  let open = false; // the model has not answered yet to what came last
  const reply = (at) => {
    const last = out[out.length - 1];
    if (last && last.role === 'assistant') return last;
    const next = { role: 'assistant', saved: true, blocks: [], done: true, error: false, stopped: false, notes: [], meta: null, model, ...(at ? { startedAt: at, endedAt: at } : {}) };
    out.push(next);
    return next;
  };
  for (const raw of (detail && detail.messages) || []) {
    if (!raw) continue;
    const at = Date.parse(raw.at || '') || undefined;
    if (raw.type === 'summary') {
      reply(at).blocks.push({ type: 'summary', text: String(raw.text || ''), at });
      continue;
    }
    const content = Array.isArray(raw.content) ? raw.content : typeof raw.content === 'string' ? [{ type: 'text', text: raw.content }] : [];
    if (raw.role === 'user') {
      let brought = null; // the step whose result came last: a picture after it is of that step
      for (const r of content) {
        if (r && r.type === 'image' && r.path && brought) brought.views = [...(brought.views || []), viewOf(r, brought, at)];
        if (!r || r.type !== 'tool_result') continue;
        const tool = tools.get(r.tool_use_id);
        brought = tool || null;
        if (!tool) continue;
        tool.result = withoutCost(resultText(r.content));
        tool.status = r.is_error ? (NOT_FINISHED.test(tool.result) ? 'stopped' : 'error') : 'ok';
        open = true;
        if (tool.name === 'Tell') {
          const { words, rest } = takeWords(tool.result, at);
          tool.result = rest;
          reply(at).blocks.push(...words);
        }
      }
      const said = wordsOf(raw, content);
      if (!said) {
        // Meccha wrote it: the reply goes on.
        const words = content.flatMap((c) => (c && c.type === 'text' ? takeWords(c.text, at).words : []));
        if (words.length) reply(at).blocks.push(...words);
        if (raw.said === '') open = true;
        continue;
      }
      const last = out[out.length - 1];
      if (raw.steer && last && last.role === 'assistant') last.blocks.push({ type: 'user', text: said, attachments: [], at });
      else {
        if (open && last && last.role === 'assistant') last.stopped = true;
        out.push({ role: 'user', text: said, attachments: [], ...(at ? { at } : {}) });
      }
      open = true;
    } else if (raw.role === 'assistant') {
      const blocks = [];
      let cut = false;
      for (const c of content) {
        if (!c) continue;
        if (c.type === 'text' && c.text) {
          const text = c.text.replace(CUT, '');
          cut = cut || text !== c.text;
          if (text) blocks.push({ type: 'text', text });
        } else if (c.type === 'thinking' && c.thinking) blocks.push({ type: 'thinking', text: c.thinking });
        else if (c.type === 'tool_use') {
          const tool = { ...toolBlock(c, runs ? 'running' : 'ok'), startedAt: null };
          tools.set(tool.id, tool);
          blocks.push(tool);
        }
      }
      if (!blocks.length && !cut) continue;
      const msg = reply(at);
      msg.blocks.push(...blocks);
      msg.stopped = cut;
      if (Array.isArray(raw.rests_on) && raw.rests_on.length) msg.restsOn = raw.rests_on;
      if (at) msg.endedAt = at;
      open = cut;
    }
  }
  if (!runs) {
    if (open) reply().stopped = true;
    return out;
  }
  const last = out[out.length - 1];
  for (const tool of tools.values()) if (tool.status === 'running' && !(last.blocks || []).includes(tool)) tool.status = 'stopped';
  return out;
}

const saysWhen = (msg) => msg.at || msg.startedAt || 0;

/** The last moment these messages know of. */
function lastMoment(messages) {
  let at = 0;
  for (const msg of messages.slice(-2)) {
    at = Math.max(at, saysWhen(msg), msg.endedAt || 0);
    for (const b of msg.blocks || []) if (b.type === 'user' || b.type === 'summary' || b.type === 'word') at = Math.max(at, b.at || 0);
  }
  return at;
}

const size = (msg) => (msg.blocks || []).reduce((sum, b) => sum + 1 + String(b.text || b.result || '').length, 0);

const squeeze = (text) => String(text || '').replace(/\s+/g, '');

/**
 * Whether what was last written into the session is the window's own reply:
 * nobody else is at work there or was cut off, nothing was written after it,
 * and it ends on the same words. Seen a second time it must not have more
 * messages either. In doubt it is not: that costs one reading, while a turn
 * taken for the window's own would never be shown.
 */
export function isOwn(chat, session) {
  if (session.elsewhere || session.unfinished || (Date.parse(session.updated_at || '') || 0) > (chat.updatedAt || 0)) return false;
  if (chat.seenCount != null && chat.seenFor === chat.updatedAt) return session.message_count === chat.seenCount;
  const last = chat.messages[chat.messages.length - 1];
  const words = squeeze(((last && last.blocks) || []).filter((b) => b.type === 'text').map((b) => b.text).join(''));
  return !!session.last_reply && words.includes(squeeze(session.last_reply));
}

/**
 * The messages of a chat with what only the program has of it: said before
 * the window knew the chat, in a terminal since, or while the window was
 * gone. What the window has stays as it is, since it knows more (files, times,
 * costs). `before`: how many came in front. Null when nothing is new.
 */
export function joinWhole(own, whole) {
  // Without times it came from the program, and is read again.
  const from = own.findIndex((m) => saysWhen(m));
  const mine = from < 0 ? [] : own.slice(from);
  if (!mine.length) return whole.length ? { messages: whole, before: Math.max(0, whole.length - own.length) } : null;
  const first = mine.find((m) => m.role === 'user') || mine[0];
  // The program writes a message down a moment after it was sent.
  const start = whole.findIndex((m) => m.role === 'user' && m.at >= saysWhen(first) - 1000);
  const before = start < 0 ? whole.filter((m) => m.at || m.startedAt ? saysWhen(m) < saysWhen(first) - 1000 : false) : whole.slice(0, start);
  const last = mine[mine.length - 1];
  const lastAsked = mine.findLast((m) => m.role === 'user');
  const end = lastMoment(mine);
  // Without an end the window went before the program had written down what was asked last.
  const isIt = (m) => !last.endedAt && lastAsked && m.text === lastAsked.text && m.at < end + 600e3;
  const after = whole.findIndex((m) => m.role === 'user' && m.at > end && !isIt(m));
  const messages = [...before, ...mine];
  let grew = false;
  // It was read while it was still being written, or the window went in the middle of it.
  const same = after < 0 ? whole[whole.length - 1] : whole[after - 1];
  if (last.role === 'assistant' && (last.saved || (last.stopped && !last.endedAt)) && same && same.role === 'assistant' && (size(same) > size(last) || (last.saved && last.stopped !== same.stopped))) {
    messages[messages.length - 1] = { ...same, startedAt: last.startedAt || same.startedAt };
    grew = true;
  }
  if (after >= 0) messages.push(...whole.slice(after));
  if (!before.length && !grew && after < 0 && from <= 0) return null;
  return { messages, before: before.length - Math.max(from, 0) };
}
