// Who works for a chat: its helpers, and the commands in its background. How
// many, who started whom, and what each does now, in the same words everywhere.
import { state } from './state.js';
import { on } from './bus.js';
import { runAction } from './actions.js';
import { h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { activityOf, atWork, crewWords, duration, helpersOf, tasksOf, tokens } from './activity.js';
import { plainText } from './chat/markdown.js';
import { describeStep } from './chat/tools.js';

export const helpersIn = (chat) => (chat ? helpersOf(chat.live, activityOf(chat.messages, { cwd: chat.workspace }).agents, chat.asks || []) : []);
export const jobsIn = (chat) => (chat ? tasksOf(chat.live) : []);
export const isGoing = (one) => one.status === 'running' || one.status === 'queued';

const firstLine = (text) => plainText(String(text || '').slice(0, 600)).split('\n').map((l) => l.trim()).find(Boolean) || '';

/** What a helper does this second, or how it ended: { lead, target, mono }. */
export function nowOf(helper, root = '') {
  const say = (lead, target = '', mono = false) => ({ lead, target, mono });
  if (helper.asks) return say('Waiting for you');
  if (helper.status === 'queued') return say('Waiting for its turn');
  if (helper.status === 'running') {
    if (helper.waits === 'waiting') return say('Waiting for its own helpers');
    if (!helper.step) return say(helper.doing || 'Thinking');
    const step = describeStep({ type: 'tool', name: helper.step.name, input: {}, summary: helper.step.target, status: 'running' }, root);
    return say(step.live, step.target, step.mono);
  }
  const said = firstLine(helper.report);
  if (helper.status === 'error') return say('Failed', said);
  if (helper.status === 'stopped') return say('Stopped before it was done');
  if (helper.status === 'denied') return say('Not allowed');
  return say(said || 'Done');
}

/** What is known of a helper beside its work, as short words. */
export const factsOf = (helper) => [helper.type && helper.type !== 'general-purpose' ? helper.type : '', helper.model, helper.tokens ? `${tokens(helper.tokens)} tokens` : '', helper.steps ? `${helper.steps} ${helper.steps === 1 ? 'step' : 'steps'}` : ''].filter(Boolean);

/** How long it has worked, or worked. */
export const tookOf = (one, now = Date.now()) => (isGoing(one) ? (one.startedAt ? duration(Math.max(0, now - one.startedAt)) : '') : one.ms >= 100 ? duration(one.ms) : '');

/** How a background command stands, in words. */
export const jobWords = (job) => ({ running: 'Running', stopped: 'Stopped', ok: 'Done', error: job.exit ? `Ended with exit code ${job.exit}` : 'Failed' })[job.status] || '';

/** How many are at work, as a button that shows them. Not there when nobody is. */
export function crewButton(cls, { tipSide = 'top' } = {}) {
  const words = h('span');
  const el = h('button.crew-count.tnum', { type: 'button', class: cls, dataset: { tip: 'Show who works', tipSide } }, icon('users', 14), words);
  let now = { helpers: 0, jobs: 0 };
  el.addEventListener('click', () => runAction('panel.show', now.helpers ? 'agents' : 'background'));
  return {
    el,
    /** Returns whether there is anybody. */
    draw(live) {
      now = atWork(live);
      const text = crewWords(now);
      el.classList.toggle('hidden', !text);
      if (text && words.textContent !== text) words.textContent = text;
      return !!text;
    },
  };
}

/** Beside the controls of the message box. */
export function crewChip(current) {
  const button = crewButton('chip');
  const draw = () => button.draw((current() || {}).live);
  on('live', (chatId) => chatId === (current() || {}).id && draw());
  on('chat', draw);
  draw();
  return button;
}

/** How many work for a chat that may not be the one on screen, as words. */
export const crewOfChat = (chatId) => crewWords(atWork((state.chats[chatId] || {}).live));
