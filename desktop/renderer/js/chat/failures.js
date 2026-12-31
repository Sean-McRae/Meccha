// What went wrong, for a person: a title, a sentence that says what to do,
// and the action that helps. The CLI's own words are kept as `raw` for
// "Details". Used here and, for the connection test, by the main process.

const host = (text) => {
  const hit = /\bfor url \((https?:\/\/[^/)\s]+)/i.exec(text);
  return hit ? hit[1] : '';
};

const isLocal = (address) => /\/\/(localhost|127\.|\[::1\]|0\.0\.0\.0)/i.test(address);

/** The server's own sentence out of `HTTP 404: {"error":{"message":"…"}}`. */
function serverSays(text) {
  const at = text.indexOf('{');
  if (at < 0) return '';
  const hit = /"message"\s*:\s*"((?:[^"\\]|\\.)*)"/.exec(text.slice(at));
  if (!hit) return '';
  try {
    return JSON.parse(`"${hit[1]}"`).trim();
  } catch {
    return hit[1].trim();
  }
}

/** A failed turn repeats what was said before it: `…\n\n[why]`. Only the why is the failure. */
export function reasonOf(text) {
  const all = String(text || '').trim();
  const at = all.lastIndexOf('\n\n[');
  return at >= 0 && all.endsWith(']') ? all.slice(at + 3, -1) : all;
}

/** { title, detail, action?, raw } for an error text of the CLI, a server or the system. */
export function explainFailure(text, { address = '' } = {}) {
  const raw = reasonOf(text).replace(/^✗\s*/, '');
  const at = host(raw) || address;
  const where = at ? ` at ${at}` : '';
  const said = serverSays(raw);
  const status = Number((/\bHTTP (\d{3})\b/.exec(raw) || [])[1]) || 0;
  const result = (title, detail, action) => ({ title, detail, ...(action ? { action } : {}), raw });
  const settings = 'settings.open';

  if (/at work in this conversation in another window/i.test(raw)) {
    return result('This chat is at work elsewhere', 'Another window or a terminal works on it, and two at once would get in each other’s way. Try again when it is done there, stop it there, or go on beside it in a copy.', { id: 'chat.copy', label: 'Go on in a copy' });
  }
  if (/^session .*was not found/i.test(raw)) {
    return result('Meccha no longer remembers this chat', 'Its saved copy was removed from this computer. Send your message again to go on. Meccha will not know what was said before.');
  }
  if (/(folder|working directory) does not exist/i.test(raw)) {
    return result('This folder is no longer there', 'It was moved, renamed or deleted, or its drive is not connected. Open the folder where it is now and start a new chat there.', 'folder.open');
  }
  if (/parsing config|reading config/i.test(raw)) {
    return result("Meccha's configuration file is damaged", 'A change to config.json left it unreadable. Open it from Settings and correct it, or remove it and connect your model again.', settings);
  }
  if (/api-key header is required|no api key|missing api key|key is not set|no key/i.test(raw)) {
    return result('This server needs a key', `The model server${where} answered, but it was given no key. Add your key in Settings, then try again.`, settings);
  }
  if (status === 401 || /authentication|unauthorized|invalid.{0,12}key/i.test(raw)) {
    return result('The key was refused', `The model server${where} does not accept the saved key. Check the key in Settings, then try again.`, settings);
  }
  if (status === 402 || /insufficient.{0,20}(credit|quota|balance|fund)|billing/i.test(raw)) {
    return result('The account has no credit left', `The model server${where} refused because the account has no credit. Add credit there, then try again.`);
  }
  if (status === 403) {
    return result('The server refused access', `The key works, but not for this model or address${said ? `. The server says: ${said}` : ''}. Check the model in Settings, or ask whoever runs the server.`, settings);
  }
  if (/does not fit the model's context|prompt is too long|context (length|window) .{0,30}exceed|maximum context/i.test(raw)) {
    return result('This is too much for the model at once', 'The message and what belongs to it do not fit. Send less text, attach fewer files, or start a new chat.', 'chat.new');
  }
  if (status === 404) {
    const model = /model/i.test(said || raw);
    return model && said
      ? result('The model was not found', `The server${where} does not have this model${said ? `. It says: ${said}` : ''}. Choose another model, then try again.`, 'model.pick')
      : result('The address does not fit', `Something answers${where}, but not as a model server. Check the address and the model in Settings.`, settings);
  }
  if (status === 429) {
    return result('The model server is busy', `Too many requests, or your limit there is used up${said ? `. It says: ${said}` : ''}. Wait a little, then try again.`);
  }
  if (/certificate|\bssl\b|\btls\b|self.signed/i.test(raw)) {
    return result('The connection is not secure', `The server${where} shows a certificate this computer does not trust. Check the address, or ask whoever runs the server.`, settings);
  }
  if (/no such host|dns|name or service not known|nodename nor servname|ENOTFOUND|getaddrinfo|ERR_NAME_NOT_RESOLVED/i.test(raw)) {
    return result('The model server cannot be found', `There is no server${where}. Check your internet connection and the address in Settings.`, settings);
  }
  if (/connection refused|os error (10061|111|61)\b|ECONNREFUSED|ERR_CONNECTION_REFUSED/i.test(raw)) {
    return result('The model server is not answering', isLocal(at) ? `Nothing is running${where}. Start your model server, then try again.` : `Nothing answers${where}. Check that the server is running, then try again.`, settings);
  }
  if (/network error|error sending request|connection|timed? ?out|unreachable|ECONN|ETIMEDOUT|ERR_(INTERNET|NETWORK|CONNECTION|TIMED)/i.test(raw)) {
    return result('The model server cannot be reached', `The connection${where ? ` to the server${where}` : ''} failed. Check your internet connection and that the server is running, then try again.`, settings);
  }
  if (status >= 500) {
    return result('The model server has a problem', `It answered with an error${said ? `: ${said}` : ''}. This is on the server's side. Try again in a while.`);
  }
  if (status >= 400) {
    return result('The model server refused this', said ? `It says: ${said}` : 'It gave no reason. Check the model and the address in Settings.', settings);
  }
  if (/max.?turns|turn limit/i.test(raw)) return result('Meccha stopped at a limit', 'The number of steps set for one reply is used up. Send "go on" to continue.');
  return result('The reply ended early', raw.replace(/^Provider error:\s*/i, '').slice(0, 600) || 'Meccha stopped without saying why. Try again.');
}
