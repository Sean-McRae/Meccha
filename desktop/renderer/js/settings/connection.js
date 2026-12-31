// What the connection form knows about addresses, keys and answers. No DOM
// here, so scripts/connection.test.js can check it.

// Presets only fill in fields. `key` says what the server usually wants,
// `about` tells somebody who knows none of them apart, and `getPage` and
// `ready` are for whoever does not have the program yet.
export const PRESETS = [
  { id: 'ollama', name: 'Ollama', local: true, protocol: 'openai', about: 'Free, quick to set up', address: 'http://localhost:11434/v1', key: 'none', getPage: 'https://ollama.com/download', ready: 'installed and running, with a model downloaded in it' },
  { id: 'lmstudio', name: 'LM Studio', local: true, protocol: 'openai', about: 'Free, models to browse', address: 'http://localhost:1234/v1', key: 'none', getPage: 'https://lmstudio.ai/download', ready: 'installed, with a model loaded and its server switched on' },
  { id: 'llamacpp', name: 'llama.cpp', local: true, protocol: 'openai', about: 'Free, for experts', address: 'http://localhost:8080/v1', key: 'none', getPage: 'https://github.com/ggml-org/llama.cpp', ready: 'installed, and its server started with a model' },
  { id: 'anthropic', name: 'Anthropic', about: 'The Claude models', protocol: 'anthropic', address: 'https://api.anthropic.com', key: 'paste', env: 'ANTHROPIC_API_KEY', keyPage: 'https://console.anthropic.com/settings/keys' },
  { id: 'openai', name: 'OpenAI', about: 'The GPT models', protocol: 'openai', address: 'https://api.openai.com/v1', key: 'paste', env: 'OPENAI_API_KEY', keyPage: 'https://platform.openai.com/api-keys' },
  { id: 'openrouter', name: 'OpenRouter', about: 'Models of many makers', protocol: 'openai', address: 'https://openrouter.ai/api/v1', key: 'paste', env: 'OPENROUTER_API_KEY', keyPage: 'https://openrouter.ai/settings/keys' },
];

const LOOPBACK = /^(localhost|127(\.\d+){3}|\[::1\]|0\.0\.0\.0|.+\.localhost)$/i;
const NEARBY = /^(10(\.\d+){3}|192\.168(\.\d+){2}|172\.(1[6-9]|2\d|3[01])(\.\d+){2}|169\.254(\.\d+){2}|.+\.(local|lan|home|internal)|[^.]+)$/i;

/** An address as typed, made whole: { url } or { error } for the person. */
export function readAddress(raw) {
  const typed = String(raw == null ? '' : raw).trim();
  if (!typed) return { error: 'Enter the address of the server.' };
  if (/\s/.test(typed)) return { error: 'An address has no spaces in it.' };
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(typed);
  if (scheme && !/^https?$/i.test(scheme[1])) return { error: `An address starts with http:// or https://, not ${scheme[1]}://` };
  const rest = scheme ? typed.slice(scheme[0].length) : typed;
  if (!rest || rest.startsWith('/') || rest.startsWith(':')) return { error: 'The name of the server is missing.' };
  const authority = rest.split(/[/?#]/)[0];
  if (authority.includes('@')) return { error: 'Leave the name and password out of the address. A key goes in the field below.' };
  const port = /:(\d*)$/.exec(authority);
  if (port && (port[1] === '' || +port[1] < 1 || +port[1] > 65535)) return { error: 'The number after the colon is a port from 1 to 65535.' };
  if (/[?#]/.test(rest)) return { error: 'Leave out everything from the ? or # on.' };
  const host = authority.replace(/:\d*$/, '');
  const near = LOOPBACK.test(host) || NEARBY.test(host) || !!port;
  try {
    const url = new URL(scheme ? typed : `${near ? 'http' : 'https'}://${rest}`);
    if (!url.hostname) throw new Error('no host');
    return { url: `${url.protocol}//${url.host}${url.pathname}`.replace(/\/+$/, '') };
  } catch {
    return { error: `“${authority}” cannot be the name of a server.` };
  }
}

export function hostOf(address) {
  try {
    return new URL(address).host;
  } catch {
    return '';
  }
}

/** Scheme, host and port: a saved key goes nowhere else, and not from https to http. */
export function originOf(address) {
  try {
    return new URL(address).origin;
  } catch {
    return '';
  }
}

export const isThisComputer = (address) => LOOPBACK.test(hostOf(address).replace(/:\d+$/, ''));

/** A key sent over plain http can be read on the way, except on this computer. */
export const keyIsExposed = (address) => /^http:/i.test(address) && !isThisComputer(address);

/** Where a message goes, as the CLI builds it. */
export function requestUrl(address, protocol) {
  const base = String(address || '').replace(/\/+$/, '');
  const [end, whole] = protocol === 'anthropic' ? ['/messages', '/v1/messages'] : ['/chat/completions', '/chat/completions'];
  if (base.endsWith(whole)) return base;
  return base.endsWith('/v1') ? base + end : `${base}/v1${end}`;
}

export const presetOf = (address) => PRESETS.find((p) => p.address === String(address || '').replace(/\/+$/, '')) || null;

/** The CLI calls a model that was never chosen "default". */
export const shownModel = (model) => (model && model !== 'default' ? model : '');

export const EMPTY_FORM = { address: '', protocol: 'openai', keyMode: 'none', key: '', env: '', model: '', small: '' };

/** The form for what providerGet() answered. */
export function formFrom(saved) {
  if (!saved || !saved.ok || !saved.configured) return { ...EMPTY_FORM };
  return {
    address: saved.baseUrl || '',
    protocol: saved.protocol === 'anthropic' ? 'anthropic' : 'openai',
    keyMode: saved.auth === 'none' ? 'none' : saved.keyEnv ? 'env' : saved.hasKey ? 'keep' : 'none',
    key: '',
    env: saved.keyEnv || '',
    model: shownModel(saved.model),
    small: saved.smallModel || '',
  };
}

/** { address, env, key } → a sentence for each field that cannot be used. */
export function formErrors(form, saved) {
  const errors = {};
  const { url, error } = readAddress(form.address);
  if (error) errors.address = error;
  if (form.keyMode === 'paste') {
    if (!form.key.trim()) errors.key = (presetOf(url) || {}).keyPage ? 'Paste the key first.' : 'Paste the key, or choose “No key”.';
    else if (/\s/.test(form.key.trim())) errors.key = 'A key has no spaces or line breaks in it.';
  }
  if (form.keyMode === 'keep' && url && saved && originOf(url) !== originOf(saved.baseUrl)) errors.key = `The saved key belongs to ${hostOf(url) === hostOf(saved.baseUrl) ? originOf(saved.baseUrl) : hostOf(saved.baseUrl)}. Add the key for this server.`;
  if (form.keyMode === 'env') {
    const name = form.env.trim().replace(/^\$/, '');
    if (!name) errors.env = 'Enter the name of the variable.';
    else if (/^sk-/.test(name) || (name.length > 40 && /\d/.test(name) && /[a-z]/.test(name))) errors.env = 'This looks like a key itself. Choose “Paste a key” for it.';
    else if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) errors.env = 'A variable name has only letters, digits and underscores.';
  }
  return errors;
}

/**
 * What providerSet() must be told to go from `saved` to `form`: only what
 * changed, or null. providerTest() and modelsList() try the same unsaved. Call it with a form that has no errors.
 */
export function formChange(form, saved) {
  const was = formFrom(saved);
  const known = !!(saved && saved.ok && saved.configured);
  const change = {};
  const { url } = readAddress(form.address);
  const moved = !known || originOf(url) !== originOf(was.address);
  if (!known || url !== was.address) change.baseUrl = url;
  if (!known || form.protocol !== was.protocol) change.protocol = form.protocol;
  const usual = form.protocol === 'anthropic' ? 'x-api-key' : 'bearer';
  // The way a key is sent is kept when someone set it by hand for this server.
  const auth = !moved && !change.protocol && saved.auth && saved.auth !== 'none' ? saved.auth : usual;
  if (form.keyMode === 'none') {
    if (!known || saved.auth !== 'none') change.auth = 'none';
  } else {
    if (form.keyMode === 'paste') change.apiKey = form.key.trim();
    const env = form.env.trim().replace(/^\$/, '');
    if (form.keyMode === 'env' && (moved || was.keyMode !== 'env' || env !== was.env)) change.apiKeyEnv = env;
    if (!known || (saved.auth && saved.auth !== auth) || change.protocol) change.auth = auth;
  }
  const model = form.model.trim();
  // Another server does not have the old one's model.
  if (model !== was.model) change.model = model || 'default';
  if (form.small.trim() !== was.small) change.smallModel = form.small.trim();
  return Object.keys(change).length ? change : null;
}

/** What is saved after `change` went through. The key itself is not kept. */
export function savedAfter(saved, change) {
  const { apiKey, apiKeyEnv, ...rest } = change;
  const next = { ...(saved || {}), ok: true, configured: true, ...rest };
  if (rest.baseUrl && originOf(rest.baseUrl) !== originOf((saved || {}).baseUrl)) Object.assign(next, { hasKey: false, keyEnv: null });
  if (apiKey) Object.assign(next, { hasKey: true, keyEnv: null });
  if (apiKeyEnv) Object.assign(next, { hasKey: true, keyEnv: apiKeyEnv });
  if (next.auth === 'none') Object.assign(next, { hasKey: false, keyEnv: null });
  return next;
}

/**
 * An error → { title, hint, field? } a person can act on beside the form. It
 * may be a server's own words or a sentence the main process already made.
 */
export function explainProblem(text, { address = '', model = '', env = '' } = {}) {
  const raw = String(text == null ? '' : text);
  const t = raw.toLowerCase();
  const host = hostOf(address) || 'the server';
  const preset = presetOf(address);
  const status = (code) => new RegExp(`\\b${code}\\b`).test(t);
  if (/(key|variable)\b.{0,60}(not set|is missing|no value|is empty)|no api key|needs a key|given no key/.test(t) || (env && t.includes(env.toLowerCase()) && /not set|missing|empty/.test(t))) {
    return env
      ? { title: `The variable ${env} has no value here.`, hint: 'Set it for your whole account, then restart Meccha.', field: 'env' }
      : { title: `${host} wants a key.`, hint: 'Add the key above, then try again.', field: 'key' };
  }
  if (/refused access|key works, but not/.test(t)) return { title: `${host} does not let this key use ${model || 'this model'}.`, hint: 'Choose another model, or ask whoever runs the server.', field: 'model' };
  if (status(401) || status(403) || /unauthori[sz]ed|authentication|forbidden|invalid.{0,12}key|incorrect.{0,12}key|key was refused|accept the saved key/.test(t)) {
    return { title: `${host} did not accept the key.`, hint: 'Check that it is complete, still valid and made for this server.', field: 'key' };
  }
  if (/not use tools|tool.?call/.test(t)) return { title: `${model || 'This model'} answers, but does not use tools.`, hint: 'Meccha needs tools to read files and run commands. Choose another model.', field: 'model' };
  if (/does not list|model.{0,80}(not found|not exist|unknown|not available|no longer)|(unknown|invalid|no such) model/.test(t)) {
    return { title: model ? `${host} has no model named ${model}.` : `${host} does not know this model.`, hint: 'Pick one from the list beside the field. Names must match exactly.', field: 'model' };
  }
  if (/dns|resolve|enotfound|no such host|name or service|unknown host|cannot be found|there is no server/.test(t)) return { title: `No server named ${host} was found.`, hint: 'Check the spelling, and that this computer is online.', field: 'address' };
  if (/certificate|\btls\b|\bssl\b/.test(t)) return { title: `The secure connection to ${host} failed.`, hint: 'If the server is your own, its address may start with http:// instead of https://.', field: 'address' };
  if (/refused|not answering|nothing (is running|answers)|be reached|can't reach|cannot reach|could not connect|connect error|unreachable|timed? ?out|econn|error sending request/.test(t)) {
    if (isThisComputer(address)) return { title: `Nothing answers at ${host}.`, hint: `${preset ? `Start ${preset.name}` : 'Start the server'} on this computer, then try again.`, field: 'address' };
    return { title: `${host} is not answering.`, hint: 'Check the address, and that the server is running and can be reached from here.', field: 'address' };
  }
  if (status(402) || /quota|billing|credit|insufficient/.test(t)) return { title: `${host} refused: the account has no credit left.`, hint: 'Check the account on the website of the server.' };
  if (status(429) || /rate.?limit|server is busy/.test(t)) return { title: `${host} is receiving too many requests.`, hint: 'The connection works. Wait a minute, then try again.' };
  if (status(404) || status(405) || /not found|address does not fit|not as a model server/.test(t)) return { title: `${host} answers, but not at this address.`, hint: 'Many addresses end in /v1. If yours already does, try the other API style.', field: 'address' };
  if (/\b5\d\d\b|overloaded|internal server|has a problem/.test(t)) return { title: `${host} has a problem of its own.`, hint: 'The connection is right. Try again in a moment.' };
  // Anything else that reads like words for a person is said as it is.
  const words = /^([A-Z][^{}<>]{8,160}?[.])\s+([A-Z][^{}<>]{4,300})$/s.exec(raw.trim());
  if (words && !/HTTP \d|exit code/.test(raw)) return { title: words[1], hint: words[2] };
  return { title: 'The test did not pass.', hint: 'The details say what the server answered.' };
}

/** 412 → "0.4 s", 12 → "under 0.1 s" */
export function seconds(ms) {
  if (!(ms > 0)) return '';
  return ms < 100 ? 'under 0.1 s' : `${(ms / 1000).toFixed(ms < 9950 ? 1 : 0)} s`;
}
