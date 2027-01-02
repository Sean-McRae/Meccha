// One line that says what a tool call is about: the command, the file, the
// address. Used in the transcript, the activity panel and notifications.

export function describeTool(name, input) {
  if (!input || typeof input !== 'object') return '';
  const pick = (...keys) => {
    for (const k of keys) {
      if (typeof input[k] === 'string' && input[k].trim()) return input[k];
    }
    return '';
  };
  let text = '';
  if (/^(Bash|Terminal|Shell)$/i.test(name)) text = input.command || input.text || '';
  else if (/^(Read|Edit|Write|MultiEdit|NotebookEdit)$/i.test(name)) text = pick('file_path', 'notebook_path', 'path');
  else if (/^(Grep|Glob)$/i.test(name)) text = [input.pattern, input.path].filter(Boolean).join(' · ');
  else if (name === 'Agent') text = input.description || pick('prompt');
  else if (/^(WebFetch|WebSearch)$/i.test(name)) text = input.url || input.query || '';
  else if (name === 'Skill') text = input.skill || '';
  else if (name === 'AskUserQuestion') text = pick('question');
  else if (/^mcp__/.test(name)) text = pick('description', 'query', 'title', 'name', 'url', 'path', 'text') || Object.values(input).find((v) => typeof v === 'string' && v.trim()) || '';
  else text = pick('description', 'query', 'url', 'path', 'file_path', 'command', 'pattern', 'prompt', 'text', 'title');
  text = String(text || '').replace(/\s+/g, ' ').trim();
  return text.length > 140 ? `${text.slice(0, 140)}…` : text;
}

/** Short and without a term in it: nobody needs it simpler. */
export const isPlain = (text) => text.length <= 240 && !/[`|]|https?:/.test(text);

/** What goes to the model when the person wants an answer in simpler words. `begins`: of an answer that is not the last one. */
export function simplerWords(begins = '') {
  const start = begins.replace(/[#*_`>|]+/g, '').replace(/\s+/g, ' ').trim();
  const which = start ? `your answer that begins with “${start.length > 70 ? `${start.slice(0, 70).replace(/\s+\S*$/, '')}…` : start}”` : 'that';
  return `Say ${which} again in simpler words: shorter, and without terms I would have to look up. Leave out nothing I have to decide or do. Stay in the language we speak here.`;
}

/**
 * A text that adds nothing to the one before it. Meccha has the model look
 * back at its work once more, and it says only "OK", or the same again.
 */
export function isEcho(blocks, index) {
  const { type, text, live } = blocks[index];
  if (type !== 'text') return false;
  let at = index - 1;
  while (at >= 0 && blocks[at].type === 'thinking') at -= 1;
  // What came of a step, or was asked in between, is answered anew.
  if (at < 0 || blocks[at].type !== 'text') return false;
  const said = text.trim();
  const before = blocks[at].text.trim();
  if (!said || !before) return false;
  return said === before || /^\W*ok\W*$/i.test(said) || (!!live && (before.startsWith(said) || 'ok'.startsWith(said.toLowerCase())));
}

/**
 * What a reply ends with: its texts after the last step, or before it where
 * nothing was written after. What it said on the way there is not the answer.
 */
export function answerBlocks(msg) {
  const blocks = (msg && msg.blocks) || [];
  const out = [];
  for (let i = blocks.length - 1; i >= 0; i -= 1) {
    const { type, text } = blocks[i];
    if (type === 'text') {
      if (text && text.trim() && !isEcho(blocks, i)) out.unshift(blocks[i]);
    } else if (out.length && type !== 'thinking') break;
  }
  return out;
}

export const answerText = (msg) => answerBlocks(msg).map((b) => b.text.trim()).join('\n\n');
