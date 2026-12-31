// What the view asks of the program and has it do. In the session of the chat
// on screen, so that this chat goes by the change at once; without a chat, in
// the one the settings use.
import { currentChat } from '../state.js';
import { runLine, facts, endSession } from '../settings/session.js';
import { toast } from '../ui/toast.js';

const inChat = () => ({ inChat: !!currentChat() });

/** What went wrong, in one sentence. */
export function why(res) {
  const said = String(res.error || res.markdown || '').replace(/[*`#✗✓]/g, '').trim().split('\n')[0];
  return said || 'The Meccha program gave no answer. Try again.';
}

/** → { answer } or { error } */
async function ask(line, kind) {
  const res = await runLine(line, inChat());
  const answer = res.ok ? facts(res, kind) : null;
  return answer ? { answer } : { error: why(res) };
}

export const read = (scope, brain) => ask(scope === 'brain' ? `/memory brain ${brain}` : scope === 'chat' ? '/memory graph chat' : scope === 'all' ? '/memory graph all' : '/memory graph', 'memory_graph');
export const brains = () => ask('/memory brain', 'memory_brains');
export const whole = (line) => ask(line, 'memory_entry');

/** Look through what the person said: → { answer: { ids, actions } | null, said } */
export async function sort() {
  const res = await runLine('/memory sort', inChat());
  return res.ok ? { answer: facts(res, 'memory_sort'), said: why(res) } : { error: why(res) };
}

/** Do it, say what was done, offer the way back. → { ok, ids } */
export async function act(line, { after = () => {} } = {}) {
  const res = await runLine(line, inChat());
  const done = facts(res, 'memory_changed');
  if (!res.ok) {
    toast(why(res), { tone: 'error' });
    return { ok: false, ids: [] };
  }
  const undo = done && done.undo ? { label: 'Undo', run: () => act(done.undo, { after }) } : null;
  toast((done && done.said) || why(res), { tone: 'ok', action: undo });
  after(done || {});
  return { ok: true, ids: (done && done.ids) || [] };
}

export const leave = () => { if (!currentChat()) endSession(); };
