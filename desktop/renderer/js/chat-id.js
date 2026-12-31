// The id of a chat, as the program names it when a session ends
// (`meccha -r 0507ce4a`): read from what is typed or pasted, and written for
// a terminal. No page here.

const HEX = /^[0-9a-f]{8}(-[0-9a-f-]*)?$/i;

/**
 * The id in a text that says nothing else: `meccha -r ID`, `/resume ID` or the
 * id alone. { id, sure }: sure when the words around it say that it is one.
 */
export function chatIdIn(text) {
  const line = String(text || '').trim();
  if (!line || line.length > 1000 || line.includes('\n')) return null;
  const [, command] = /^(?:[>$%❯]\s*|PS [^>]*>\s*)?(?:"[^"]*meccha(?:\.exe)?"|(?:\S*[\\/])?meccha(?:\.exe)?)\s(?:.*\s)?(?:-r|--resume)(?:\s+|=)["']?([\w-]+)/i.exec(line) || [];
  if (command) return { id: command, sure: true };
  const [, name] = /^\/resume\s+(\S+)$/i.exec(line) || [];
  if (name && HEX.test(name)) return { id: name, sure: true };
  return HEX.test(line) ? { id: line, sure: false } : null;
}

/** The one of these ids that is meant: whole, or its beginning when no other begins so. */
export function idMeant(id, ids) {
  const wanted = String(id || '').toLowerCase();
  const exact = ids.find((one) => one.toLowerCase() === wanted);
  if (exact || wanted.length < 4) return exact || null;
  const found = ids.filter((one) => one.toLowerCase().startsWith(wanted));
  return found.length === 1 ? found[0] : null;
}

/** What goes on with the chat in a terminal, in any folder. */
export function terminalCommand(id, folder, { platform = '', ids = [] } = {}) {
  const short = id.slice(0, 8);
  const name = idMeant(short, [...new Set([...ids, id])]) === id ? short : id;
  const quoted = platform === 'win32' ? `"${folder}"` : `'${String(folder).replaceAll("'", "'\\''")}'`;
  return `meccha -r ${name}${folder ? ` --cwd ${quoted}` : ''}`;
}
