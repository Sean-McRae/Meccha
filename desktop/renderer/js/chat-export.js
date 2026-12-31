// A chat as a Markdown file someone can read, search and share: what was
// asked, what was answered, and what was done, without the raw output.
import { accountOf } from './chat/account.js';
import { describeTool, isEcho } from './chat/describe.js';
import { nameWords, wordLine } from './chat/words.js';
import { fullTime } from './chat-list.js';
import { duration } from './activity.js';

const VERBS = {
  Read: 'Read',
  Edit: 'Edited',
  MultiEdit: 'Edited',
  NotebookEdit: 'Edited',
  Write: 'Wrote',
  Bash: 'Ran',
  Terminal: 'Ran',
  Shell: 'Ran',
  Grep: 'Searched for',
  Glob: 'Looked for files',
  WebFetch: 'Read the page',
  WebSearch: 'Searched the web for',
  Agent: 'Gave a helper the task',
  Skill: 'Used the skill',
};

const OUTCOME = { error: 'failed', denied: 'not allowed', stopped: 'stopped' };

/** Inline code that survives backticks inside it. */
export function codeSpan(text) {
  const longest = Math.max(0, ...(String(text).match(/`+/g) || []).map((run) => run.length));
  if (!longest) return `\`${text}\``;
  const ticks = '`'.repeat(longest + 1);
  return `${ticks} ${text} ${ticks}`;
}

const oneLine = (text) => String(text || '').replace(/\s+/g, ' ').trim();

function toolLine(block) {
  const about = oneLine(block.summary || describeTool(block.name, block.input));
  const did = VERBS[block.name] || `Used ${block.name}`;
  const outcome = OUTCOME[block.status];
  return `- ${did}${about ? ` ${codeSpan(about)}` : ''}${outcome ? ` (${outcome})` : ''}`;
}

/** Headings in a reply go under the export's own headings. */
function lowerHeadings(text) {
  let fence = null;
  return String(text)
    .split('\n')
    .map((line) => {
      const mark = line.match(/^\s*(```+|~~~+)/);
      if (mark) {
        if (!fence) fence = mark[1];
        else if (mark[1].startsWith(fence)) fence = null;
        return line;
      }
      if (fence) return line;
      return line.replace(/^(#{1,6})(\s)/, (_, marks, space) => `${'#'.repeat(Math.min(6, marks.length + 2))}${space}`);
    })
    .join('\n');
}

function replyText(msg) {
  const parts = [];
  let steps = [];
  const flush = () => {
    if (steps.length) parts.push(steps.join('\n'));
    steps = [];
  };
  for (const [i, block] of (msg.blocks || []).entries()) {
    const word = wordLine(block);
    if (word) {
      flush();
      parts.push([`**${oneLine(word.who)}**`, '', ...word.text.split('\n')].map((line) => `> ${line}`.trimEnd()).join('\n'));
    } else if (block.type === 'tool') steps.push(toolLine(block));
    else if (block.type === 'text' && block.text.trim() && !isEcho(msg.blocks, i)) {
      flush();
      parts.push(lowerHeadings(block.text.trim()));
    }
  }
  flush();
  for (const { title, rows } of accountOf(msg.account)) parts.push(`**${title}**\n\n${rows.map((r) => `- ${oneLine([r.did, r.what].filter(Boolean).join(' '))}${r.more ? ` (${oneLine(r.more)})` : ''}`).join('\n')}`);
  if (msg.failure) parts.push(`> ${oneLine(msg.failure.title)}: ${oneLine(msg.failure.detail)}`);
  else if (msg.stopped) parts.push('> Stopped here.');
  else if (!msg.done) parts.push('> Still being written when this was saved.');
  return parts.join('\n\n');
}

/** The whole chat as Markdown. Thinking and tool output stay out. */
export function chatToMarkdown(chat, { now = Date.now() } = {}) {
  const out = [`# ${oneLine(chat.title) || 'Chat'}`];
  const facts = [
    chat.workspace && `- Folder: ${codeSpan(chat.workspace)}`,
    chat.createdAt && `- Started: ${fullTime(chat.createdAt)}`,
    chat.model && `- Model: ${chat.model}`,
    `- Saved from Meccha: ${fullTime(now)}`,
  ];
  out.push(facts.filter(Boolean).join('\n'));
  for (const msg of chat.messages || []) {
    if (msg.role === 'user') {
      out.push('## You');
      const said = lowerHeadings(String(msg.text || '').trim());
      if (said) out.push(said);
      if ((msg.attachments || []).length) out.push(msg.attachments.map((a) => `- Attached: ${codeSpan(a.path || a.name)}`).join('\n'));
    } else {
      const took = msg.meta && msg.meta.durationMs;
      out.push('## Meccha');
      nameWords(chat, msg);
      const body = replyText(msg);
      out.push(body || '> No answer.');
      if (took >= 1000) out.push(`*Took ${duration(took)}*`);
    }
  }
  return `${out.join('\n\n')}\n`;
}

/** A file name every system accepts, from the chat's title. */
export function exportName(title) {
  const name = oneLine(title)
    .replace(/[<>:"/\\|?*\x00-\x1f]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 80)
    .replace(/[. ]+$/, '');
  const reserved = /^(con|prn|aux|nul|com\d|lpt\d)$/i.test(name);
  return `${!name || reserved ? `Chat${name ? ` ${name}` : ''}` : name}.md`;
}
