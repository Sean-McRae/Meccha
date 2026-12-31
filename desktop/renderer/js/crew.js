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

/** What a helper does this second, or how it ended: { lead, target, mono, path }. */
export function nowOf(helper, root = '') {
  const say = (lead, target = '', mono = false, path = false) => ({ lead, target, mono, path });
  if (helper.asks) return say('Waiting for you');
  if (helper.status === 'queued') return say('Waiting for its turn');
  if (helper.status === 'running') {
    if (helper.waits === 'waiting') return say('Waiting for its own helpers');
    if (!helper.step) return say(helper.doing || 'Thinking');
    const step = describeStep({ type: 'tool', name: helper.step.name, input: {}, summary: helper.step.target, status: 'running' }, root);
    return say(step.live, step.target, step.mono, ['read', 'edit', 'create'].includes(step.kind));
  }
  const said = firstLine(helper.report);
  if (helper.status === 'error') return say('Failed', said);
  if (helper.status === 'stopped') return say('Stopped before it was done');
  if (helper.status === 'denied') return say('Not allowed');
  return say(said || 'Done');
}

/** The target of `nowOf`. The end of a path says more than its beginning. */
export const targetEl = ({ target, mono, path }) => (target ? h('span.does-target', { class: `${mono ? 'mono' : ''}${path ? ' path' : ''}` }, h('bdi', { dir: mono ? 'ltr' : 'auto' }, target)) : null);

/** "38 running, 11 done, 1 failed" */
export function sumWords(list) {
  const of = (...states) => list.filter((one) => states.includes(one.status)).length;
  const failed = of('error', 'denied');
  return { words: [[of('running', 'queued'), 'running'], [of('ok'), 'done'], [of('stopped'), 'stopped']].filter(([n]) => n).map(([n, word]) => `${n} ${word}`).join(', '), failed: failed ? `${failed} failed` : '' };
}

/** What is known of a helper beside its work, as short words. */
export const factsOf = (helper) => [helper.tokens ? `${tokens(helper.tokens)} tokens` : '', helper.model, helper.type && helper.type !== 'general-purpose' ? helper.type : '', helper.steps ? `${helper.steps} ${helper.steps === 1 ? 'step' : 'steps'}` : ''].filter(Boolean);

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
      if (text && words.textContent !== text) {
        words.textContent = text;
        el.setAttribute('aria-label', `${text} at work`);
      }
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

/** How many work for a chat that may not be the one on screen: { count, words, icon }. */
export function crewOfChat(chatId) {
  const now = atWork((state.chats[chatId] || {}).live);
  return { count: now.helpers + now.jobs, words: crewWords(now), icon: now.helpers ? 'users' : 'square-terminal' };
}
