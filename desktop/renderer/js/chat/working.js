// The line under a reply that is not finished: what goes on, and what the
// person can do about it.

/** { words, act }: act is 'force' when a step does not stop, or ''. inLine: a step shows itself that it runs. quiet: nothing was written for a moment. */
export function workLine(msg, { empty = false, inLine = false, quiet = false } = {}) {
  if (msg.slow) return { words: 'This step has not stopped yet', act: 'force' };
  return { words: msg.status || (empty || (quiet && !inLine) ? 'Thinking' : ''), act: '' };
}
