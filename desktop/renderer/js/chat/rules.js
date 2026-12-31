// "Allow and continue": the rule that lets one refused action through, and
// nothing else. The CLI takes such rules as text (`Bash(npm test)`), where
// `*`, `?`, `:*`, commas, spaces and parentheses mean something. Whatever
// cannot be written so that it stands for exactly that one call gets no
// rule: null, and the person answers it in the terminal instead.

const MAX_LENGTH = 8000;

// What a denial says when nothing but a yes was missing. Any other reason (a
// deny rule, a hook, plan mode, a dangerous command) is not lifted by a rule.
const PLAIN = /^\S+ (requires approval|needs approval, but permission mode is dontAsk)$/;

// `*` and `?` match other text, `$` and backticks stand for something that is
// only known when the command runs.
const OPEN_ENDED = /[*?$`%]/;
// Control characters, and those that show nothing or turn the text around: a
// person could not see what they agree to. Tab and line break are fine.
// eslint-disable-next-line no-control-regex
const UNSEEN = /[\u0000-\u0008\u000b-\u001f\u007f-\u00a0\u00ad\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u2000-\u200f\u2028-\u202f\u205f-\u206f\u3000\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\uffff]|[\u{e0000}-\u{e0fff}]/u;

// The CLI also accepts an allowed command after a `cd` to another folder.
// What deletes, or runs with more rights, must not be reusable like that.
const NOT_ELSEWHERE = /(^|[\s;&|()'"/\\])(rm|rmdir|rd|del|erase|unlink|shred|dd|mkfs\S*|truncate|format|remove-item|ri|sudo|su|doas|runas|pkexec)(\.exe)?(?=$|[\s;&|()'"])/i;

/** src/app.rs, split_tool_patterns: one text can hold several rules. */
export function splitRules(raw) {
  const out = [];
  let current = '';
  let depth = 0;
  const end = () => {
    if (current.trim()) out.push(current.trim());
    current = '';
  };
  for (const ch of raw) {
    if (ch === '(') depth += 1;
    else if (ch === ')') depth -= 1;
    if (depth <= 0 && (ch === ',' || ch === ' ' || ch === '\t' || ch === '\n')) end();
    else current += ch;
  }
  end();
  return out;
}

/** src/permissions.rs, Rule::parse. */
export function parseRule(raw) {
  const text = raw.trim();
  const open = text.indexOf('(');
  if (open < 0 || !text.endsWith(')')) return { tool: text, spec: null, prefix: false };
  const spec = text.slice(open + 1, -1).trim();
  return { tool: text.slice(0, open).trim(), spec: spec || null, prefix: spec.endsWith(':*') };
}

/** Every parenthesis closed, none closed that was not open: else the list could be read apart. */
function balanced(text) {
  let depth = 0;
  for (const ch of text) {
    if (ch === '(') depth += 1;
    else if (ch === ')') depth -= 1;
    if (depth < 0) return false;
  }
  return depth === 0;
}

/** `Tool(spec)` if the CLI reads it back as that tool and that text, else null. */
function exact(tool, spec) {
  if (!spec || spec !== spec.trim() || spec.length > MAX_LENGTH || OPEN_ENDED.test(spec) || UNSEEN.test(spec) || !balanced(spec)) return null;
  const rule = `${tool}(${spec})`;
  const parts = splitRules(rule);
  if (parts.length !== 1 || parts[0] !== rule) return null;
  const read = parseRule(rule);
  return read.tool === tool && read.spec === spec && !read.prefix ? rule : null;
}

/**
 * The allow rule for exactly the call in `denial` ({ tool, input, reason }),
 * or null. Only commands and connector tools can be named in full: a rule for
 * an edit names the file but not the change, one for a page not the question.
 */
export function ruleFor(denial) {
  const { tool, input, reason } = denial || {};
  if (typeof tool !== 'string' || !input || typeof input !== 'object' || Array.isArray(input)) return null;
  if (!PLAIN.test(String(reason || '').trim())) return null;
  if (tool === 'Bash') {
    // Anything besides the command changes how it runs, and a rule cannot say so.
    if (Object.keys(input).some((k) => !['command', 'description', 'timeout'].includes(k))) return null;
    const command = typeof input.command === 'string' ? input.command.trim() : '';
    if (NOT_ELSEWHERE.test(command)) return null;
    return exact(tool, command);
  }
  if (/^mcp__[A-Za-z0-9_-]+$/.test(tool)) {
    // Matched against the input written as JSON, keys in the order they came.
    const json = JSON.stringify(input);
    return /[^\x20-\x7e]/.test(json) || /\d[.eE]|\d{16}/.test(json) ? null : exact(tool, json);
  }
  return null;
}

/** Rules for all of `denials`, or null when one of them has none. */
export function rulesFor(denials) {
  const rules = (denials || []).map(ruleFor);
  return rules.length && rules.every(Boolean) ? [...new Set(rules)] : null;
}
