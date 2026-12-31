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
