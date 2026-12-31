// The line under a reply that is not finished: what goes on, and what the
// person can do about it. What Meccha does after its answer is never called
// thinking.

const SILENT = 60000; // nothing came for so long: say since when
const AFTER = 1000; // an answer's end follows it at once, else something still goes on

/** What a check looks at, in few words. */
export function checkWords(message) {
  const said = String(message || '').trim();
  const again = /^Re-running (.+) before the audit/.exec(said);
  if (again) return `Checking the result: ${again[1]} runs again`;
  if (/critic|the result/i.test(said)) return 'Checking the result: a helper looks at it';
  if (/goal|audit|criteria/i.test(said)) return 'Checking that the goal is met: a helper looks at it';
  return said.split(' · ')[0] || 'Checking the result';
}

/** The answer is there, and something is still done with it. */
export const afterAnswer = (msg, now = Date.now()) => !!msg && !msg.done && !!msg.answeredAt && (!!msg.checking || now - msg.answeredAt > AFTER);

/**
 * { words, act }: act is 'force' (a step does not stop), 'skip' (the check),
 * 'stop' (nothing has come for long) or ''. inLine: a step shows itself that it
 * runs. quiet: nothing was written for a moment. waits: the person is asked.
 */
export function workLine(msg, { now = Date.now(), empty = false, inLine = false, quiet = false, waits = false, agents = [], time = String } = {}) {
  if (msg.slow) return { words: 'This step has not stopped yet', act: 'force' };
  const helper = agents.find((a) => a.running);
  let words = msg.status || '';
  let act = '';
  if (msg.checking && !words) {
    words = msg.checking.what;
    act = msg.answeredAt ? 'skip' : '';
  } else if (!words && msg.answeredAt) {
    if (quiet) words = helper ? `The answer is there. A helper goes on${helper.description ? `: ${helper.description}` : ''}` : 'Finishing';
  } else if (!words && waits && !inLine) words = 'Waiting for you';
  else if (!words && (empty || (quiet && !inLine))) words = 'Thinking';
  if (waits || !msg.heardAt || now - msg.heardAt < SILENT || act) {
    // A check that hangs is seen by its clock.
    if (act === 'skip' && now - msg.checking.at >= SILENT) words += `, since ${time(msg.checking.at)}`;
    return { words, act };
  }
  const since = `since ${time(msg.heardAt)}`;
  if (inLine && !words) return { words: `Nothing new ${since}`, act: 'stop' };
  return { words: `${words && words !== 'Thinking' ? words : 'Waiting for the model'}, nothing new ${since}`, act: 'stop' };
}

/** What the fox beside the line does (fox.js). It looks at the person when something is up to them. */
export const foxDoes = ({ words, act }, { waits = false, thinks = false } = {}) => (waits || act === 'stop' ? 'wait' : thinks || words === 'Thinking' ? 'think' : 'use');
