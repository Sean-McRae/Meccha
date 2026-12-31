'use strict';

// Meccha's own configuration, for the settings and the first-run screens.
// The CLI owns the file: changes go through `meccha config set-provider`,
// tests through `meccha doctor`. The key never leaves this process.

const { app, net, shell } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const { pathToFileURL } = require('node:url');

const cli = require('./cli.js');
const { configDir } = require('./paths.js');
const { handle, text, errorText } = require('./ipc.js');

const VENDOR_HOSTS = { anthropic: 'api.anthropic.com', openai: 'api.openai.com' };
const explain = import(pathToFileURL(path.join(__dirname, '..', 'renderer', 'js', 'chat', 'failures.js')).href)
  .then((m) => m.explainFailure)
  .catch(() => (raw) => ({ title: 'It did not work', detail: String(raw) }));

const configFile = () => path.join(configDir(), 'config.json');
const mcpFile = () => path.join(configDir(), 'mcp.json');

function readConfig() {
  let raw;
  try {
    raw = fs.readFileSync(configFile(), 'utf8');
  } catch (err) {
    if (err.code === 'ENOENT') return {};
    throw new Error(`Meccha's configuration file could not be read: ${errorText(err)}`);
  }
  try {
    return JSON.parse(raw.replace(/^\uFEFF/, '')) || {};
  } catch {
    throw new Error("Meccha's configuration file (config.json) is damaged. Open it and correct it, or remove it.");
  }
}

/** Whether Meccha works in programs and the browser without asking, in every chat. */
const autonomy = () => ((readConfig().computer || {}).autonomy === 'full' ? 'full' : 'ask');

const envValue = (name) => (process.env[name] || '').trim();
const hostOf = (url) => {
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return '';
  }
};

/**
 * The model connection in use, as the CLI works it out (src/config.rs,
 * resolve_provider): the saved one, else what the shell exports. With the
 * key: for this process only.
 */
function resolve() {
  const saved = readConfig().provider;
  const forced = envValue('MECCHA_PROTOCOL').toLowerCase();
  let p;
  if (saved && (!forced || forced === (saved.protocol || 'anthropic'))) {
    p = { source: 'config', protocol: saved.protocol || 'anthropic', baseUrl: saved.base_url || '', model: saved.model || '', smallModel: saved.small_model || '', auth: saved.auth || '', keyEnv: saved.api_key_env || '' };
    p.key = (p.keyEnv && envValue(p.keyEnv)) || (saved.api_key || '').trim();
  } else {
    const openai = forced ? forced !== 'anthropic' : !envValue('ANTHROPIC_BASE_URL') && !!envValue('OPENAI_BASE_URL');
    const name = openai ? 'OPENAI' : 'ANTHROPIC';
    const exported = envValue(`${name}_BASE_URL`);
    p = {
      source: exported || forced ? 'env' : 'built-in',
      protocol: openai ? 'openai' : 'anthropic',
      baseUrl: exported || (openai ? 'https://api.openai.com/v1' : 'https://api.anthropic.com'),
      model: envValue(`${name}_MODEL`) || 'default',
      smallModel: '',
      auth: '',
      keyEnv: `${name}_API_KEY`,
      key: envValue(`${name}_API_KEY`),
    };
  }
  withExportedKey(p);
  if (envValue('MECCHA_MODEL')) p.model = envValue('MECCHA_MODEL');
  p.baseUrl = p.baseUrl.trim().replace(/\/+$/, '');
  // Nothing saved, nothing exported: the built-in address without a key is no connection.
  p.configured = !!p.baseUrl && (p.source !== 'built-in' || !!p.key);
  return p;
}

/** A key the shell exports goes to that vendor's own address, or to the one exported beside it. */
function withExportedKey(p) {
  if (p.key || p.auth === 'none') return;
  const name = p.protocol === 'openai' ? 'OPENAI' : 'ANTHROPIC';
  const host = hostOf(p.baseUrl);
  if (!host || (host !== VENDOR_HOSTS[p.protocol] && host !== hostOf(envValue(`${name}_BASE_URL`)))) return;
  const token = name === 'ANTHROPIC' ? envValue('ANTHROPIC_AUTH_TOKEN') : '';
  p.key = token || envValue(`${name}_API_KEY`);
  if (token) p.auth = 'bearer';
}

const FIELDS = ['protocol', 'baseUrl', 'model', 'smallModel', 'auth', 'apiKey', 'apiKeyEnv'];
const isDraft = (fields) => !!fields && FIELDS.some((name) => typeof fields[name] === 'string');

/** What is wrong with fields as they were typed, or null. */
function fieldProblem(fields) {
  if (typeof fields.baseUrl === 'string' && !/^https?:\/\/[^/\s]+/i.test(fields.baseUrl.trim())) return 'The address starts with http:// or https://, like http://localhost:11434/v1.';
  if (fields.apiKeyEnv && !/^[A-Za-z_]\w*$/.test(fields.apiKeyEnv.trim())) return 'The name of the variable may hold letters, digits and _ only. Put the key itself in the key field.';
  return keyProblem(typeof fields.apiKey === 'string' ? fields.apiKey.trim() : '');
}

/**
 * Keys are plain letters, digits and signs. Anything else came along when it
 * was copied, and a request made with it would fail with the key in the error.
 */
function keyProblem(key, from = '') {
  if (!key || /^[\x21-\x7e]+$/.test(key)) return null;
  const what = /\s/.test(key) ? 'a space or a line break' : 'a character that no key has, perhaps one that cannot be seen,';
  return `The key${from ? ` in ${from}` : ''} has ${what} in it. Copy it again.`;
}

/** The same for the key a connection would use, wherever it comes from. */
const usedKeyProblem = (p) => (p.auth === 'none' ? null : keyProblem(p.key, p.source === 'draft' && !p.keyEnv ? '' : p.keyEnv && p.key === envValue(p.keyEnv) ? `the variable ${p.keyEnv}` : "Meccha's configuration file"));

/** Texts for the window: no error of a server, the system or the CLI carries a key out of here. */
function withoutKeys(value, keys) {
  if (typeof value === 'string') {
    return keys.reduce((text, key) => {
      if (key.length > 11) return text.split(key).join('[key]');
      // A short one ("ollama" for a server that wants none) may be part of a word.
      return text.replace(new RegExp(`(?<![\\w-])${key.replace(/[^\w]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`)}(?![\\w-])`, 'g'), '[key]');
    }, value);
  }
  if (Array.isArray(value)) return value.map((item) => withoutKeys(item, keys));
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, ['error', 'detail', 'checks'].includes(name) ? withoutKeys(item, keys) : item]));
  return value;
}

/** Every key in play, in the forms an error may show it. */
function knownKeys(fields) {
  const keys = [fields && fields.apiKey, fields && fields.apiKeyEnv && envValue(String(fields.apiKeyEnv).trim())];
  try {
    const saved = readConfig().provider || {};
    keys.push(saved.api_key, saved.api_key_env && envValue(saved.api_key_env));
  } catch {}
  for (const name of ['ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'OPENAI_API_KEY']) keys.push(envValue(name));
  const forms = keys.filter((key) => typeof key === 'string' && key.trim()).flatMap((key) => [key, key.trim(), JSON.stringify(key.trim()).slice(1, -1), encodeURIComponent(key.trim().toWellFormed())]);
  // The longest first: one may be part of another. "k" is no secret.
  return [...new Set(forms)].filter((key) => key.length > 3).sort((a, b) => b.length - a.length);
}

/** Before and after: writing a new key makes the old one unknown. */
const guarded = (act) => async (fields) => {
  const before = knownKeys(fields);
  let result;
  try {
    result = await act(fields);
  } catch (err) {
    result = { ok: false, error: errorText(err) };
  }
  return withoutKeys(result, [...new Set([...before, ...knownKeys(fields)])]);
};

const originOf = (url) => {
  try {
    return new URL(url).origin;
  } catch {
    return '';
  }
};

/**
 * The connection an unsaved draft would make, with its key. Fields that are
 * left out are the saved ones; the saved key only for the very same origin:
 * it never travels to another server, nor over http when it was given for https.
 */
function resolveDraft(draft) {
  const problem = fieldProblem(draft);
  if (problem) throw new Error(problem);
  let was;
  try {
    was = resolve();
  } catch (err) {
    // A damaged file does not keep a new connection from being tried.
    if (!draft.baseUrl) throw err;
    was = { protocol: 'openai', baseUrl: '', model: '', smallModel: '', auth: '', keyEnv: '', key: '' };
  }
  const given = (name, fallback) => (typeof draft[name] === 'string' ? draft[name].trim() : fallback);
  const p = { source: 'draft', protocol: given('protocol', was.protocol) === 'openai' ? 'openai' : 'anthropic', baseUrl: given('baseUrl', was.baseUrl).replace(/\/+$/, ''), keyEnv: given('apiKeyEnv', '') };
  const same = !!originOf(p.baseUrl) && originOf(p.baseUrl) === originOf(was.baseUrl);
  p.model = given('model', same ? was.model : '') || 'default';
  p.smallModel = given('smallModel', same ? was.smallModel : '');
  p.auth = given('auth', same && p.protocol === was.protocol ? was.auth : '');
  p.key = '';
  if (p.auth !== 'none') {
    if (given('apiKey', '')) p.key = given('apiKey', '');
    else if (p.keyEnv) p.key = envValue(p.keyEnv);
    else if (same && typeof draft.apiKey !== 'string') p.key = was.key;
    if (!p.keyEnv) withExportedKey(p);
  }
  p.configured = !!p.baseUrl;
  return p;
}

const DRAFT_KEY = 'MECCHA_DESKTOP_DRAFT_KEY';
const draftsDir = () => path.join(app.getPath('userData'), 'connection-tests');

/** A configuration of its own for one test: { env, done }. The key goes through the environment, not onto the disk. */
function draftConfig(p) {
  // Saved headers may hold secrets: in the person's own folder, not in one for everybody's temporary files.
  fs.mkdirSync(draftsDir(), { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(path.join(draftsDir(), 'test-'));
  let kept = {};
  try {
    // Extra headers and limits belong to the server they were written for.
    const saved = readConfig().provider || {};
    if (originOf(saved.base_url) === originOf(p.baseUrl)) kept = saved;
  } catch {}
  const provider = { ...kept, protocol: p.protocol, base_url: p.baseUrl, model: p.model, small_model: p.smallModel || null, api_key: null, api_key_env: p.key ? DRAFT_KEY : null };
  if (p.auth) provider.auth = p.auth;
  else delete provider.auth;
  fs.writeFileSync(path.join(dir, 'config.json'), JSON.stringify({ provider }), { mode: 0o600 });
  return {
    dir,
    env: { MECCHA_CONFIG_DIR: dir, [DRAFT_KEY]: p.key, MECCHA_PROTOCOL: '', MECCHA_MODEL: '' },
    done: () => fs.rm(dir, { recursive: true, force: true, maxRetries: 3 }, () => {}),
  };
}

/** False only when it is certain that there is nothing to talk to. */
function isConfigured() {
  try {
    return resolve().configured;
  } catch {
    return true; // a damaged file: the CLI says so itself
  }
}

function get() {
  try {
    const p = resolve();
    return {
      ok: true,
      configured: p.configured,
      protocol: p.protocol,
      baseUrl: p.source === 'built-in' && !p.configured ? '' : p.baseUrl,
      model: p.model === 'default' ? '' : p.model,
      smallModel: p.smallModel,
      auth: p.auth || (p.protocol === 'openai' ? 'bearer' : 'x-api-key'),
      hasKey: !!p.key,
      keyEnv: p.keyEnv,
      source: p.source,
      configPath: configFile(),
    };
  } catch (err) {
    return { ok: false, error: errorText(err), configured: false, configPath: configFile() };
  }
}

/** Put the key into the file itself: on a command line every program could read it. */
function writeKey(key) {
  const file = configFile();
  const config = readConfig();
  config.provider = { ...config.provider };
  if (key) config.provider.api_key = key;
  else delete config.provider.api_key;
  config.provider.api_key_env = null;
  const temp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temp, `${JSON.stringify(config, null, 2)}\n`, { mode: 0o600 });
  fs.renameSync(temp, file);
}

async function set(fields) {
  const problem = fieldProblem(fields);
  if (problem) return { ok: false, error: problem };
  const args = [];
  const given = (name) => typeof fields[name] === 'string';
  if (given('protocol')) args.push(`--protocol=${fields.protocol === 'openai' ? 'openai' : 'anthropic'}`);
  if (given('baseUrl')) {
    args.push(`--base-url=${fields.baseUrl.trim()}`);
  }
  if (given('model')) args.push(`--model=${fields.model.trim() || 'default'}`);
  if (given('smallModel')) args.push(`--small-model=${fields.smallModel.trim()}`);
  if (given('auth')) args.push(`--auth=${fields.auth || (fields.protocol === 'openai' ? 'bearer' : 'x-api-key')}`);
  if (given('apiKeyEnv')) {
    args.push(`--api-key-env=${fields.apiKeyEnv.trim()}`);
  }
  const key = given('apiKey') ? fields.apiKey.trim() : null;
  if (!args.length && key === null) return { ok: true };
  try {
    if (args.length || !fs.existsSync(configFile())) {
      const res = await cli.runCli(['config', 'set-provider', ...args], 15000);
      if (!res.ok) return { ok: false, error: res.error };
    }
    if (key !== null && fields.auth !== 'none') writeKey(key);
    return { ok: true };
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
}

/**
 * Ask the model for real: does the server answer, is the model there, does it
 * write, does it use tools. `draft`: fields as for set(), tried without saving.
 */
async function test(draft) {
  const started = Date.now();
  const say = await explain;
  let p;
  try {
    p = isDraft(draft) ? resolveDraft(draft) : resolve();
  } catch (err) {
    return { ok: false, model: '', ms: 0, checks: [], error: errorText(err) };
  }
  const checks = [];
  const end = (error) => ({ ok: !error, model: p.model === 'default' ? '' : p.model, ms: Date.now() - started, checks, error: error || null });
  const fail = (name, raw) => {
    const { title, detail } = say(raw, { address: hostOf(p.baseUrl) && new URL(p.baseUrl).origin });
    checks.push({ name, ok: false, detail });
    return end(`${title}. ${detail}`);
  };
  if (!p.configured) return end('No model is connected yet. Enter the address of a model server.');
  if (usedKeyProblem(p)) return end(usedKeyProblem(p));
  const own = p.source === 'draft' ? draftConfig(p) : { env: {}, done() {} };
  try {
    return await steps(p, checks, end, fail, own.env);
  } finally {
    own.done();
  }
}

async function steps(p, checks, end, fail, env) {
  const first = await cli.cliJson(['doctor', '--json', '--bare'], 30000, env);
  if (!first.ok) return fail('The server answers', first.timedOut ? 'connection timed out' : first.error);
  const reached = first.data;
  // Some servers have no list of models and still answer: then the reply itself decides.
  const noList = !reached.model_list_ok && /HTTP (404|405|501)/.test(reached.model_error || '');
  if (!reached.model_list_ok && !noList) return fail('The server answers', reached.model_error || 'connection failed');
  checks.push({ name: 'The server answers', ok: true, detail: '' });
  const ids = (reached.models || []).map((m) => m.id);
  if (ids.length && !ids.includes(p.model)) {
    const near = ids.slice(0, 5).join(', ');
    checks.push({ name: 'The model is there', ok: false, detail: `The server does not list ${p.model === 'default' ? 'a model by default' : p.model}. It has ${near}${ids.length > 5 ? ` and ${ids.length - 5} more` : ''}.` });
    return end(`Choose a model: the server does not list ${p.model === 'default' ? 'one by default' : p.model}.`);
  }
  if (ids.length) checks.push({ name: 'The model is there', ok: true, detail: '' });
  if (noList) return askWithoutList(p, checks, end, fail);
  const full = await cli.cliJson(['doctor', '--full', '--json', '--bare'], 120000, env);
  if (!full.ok) {
    if (!full.timedOut) return fail('The model replies', full.error);
    return tooSlow(checks, end);
  }
  // It was asked for one exact word: any answer shows that it writes.
  const wrote = full.data.chat_ok || (full.data.chat_reply && !/HTTP \d{3}|error/i.test(full.data.chat_reply));
  if (!wrote) return fail('The model replies', full.data.chat_reply || 'The model gave an empty answer.');
  checks.push({ name: 'The model replies', ok: true, detail: '' });
  return usesTools(!!full.data.tool_call_ok, checks, end);
}

function usesTools(ok, checks, end) {
  checks.push({ name: 'The model can use tools', ok, detail: ok ? '' : 'It answered without using the tool it was asked to use. Meccha reads files and runs commands through tools.' });
  return end(ok ? null : 'The model replies, but does not use tools. Meccha needs that to work on files. Try another model.');
}

/**
 * `doctor` asks for a reply only where it got a list of models. Elsewhere one
 * short message goes the way of every chat, in an empty folder of its own: only
 * the word in the file proves that the model answered and used a tool.
 */
async function askWithoutList(p, checks, end, fail) {
  const own = draftConfig(p);
  try {
    const cwd = path.join(own.dir, 'folder');
    const word = `harbor-${Math.random().toString(36).slice(2, 8)}`;
    fs.mkdirSync(cwd);
    fs.writeFileSync(path.join(cwd, 'word.txt'), `${word}\n`);
    const args = ['-p', '--output-format', 'json', '--bare', '--no-persist', '--tools', 'Read', '--max-turns', '4', '--max-retry-time', '5s', '--permission-mode', 'dontAsk', '--cwd', cwd];
    const res = await cli.runCli([...args, 'Read the file word.txt in this folder and reply with the word in it.'], 120000, own.env);
    if (res.timedOut) return tooSlow(checks, end);
    let turn = null;
    try {
      turn = JSON.parse(res.stdout);
    } catch {}
    const said = turn && typeof turn.result === 'string' ? turn.result.trim() : '';
    if (!turn || turn.is_error || !said) return fail('The model replies', said || res.error || 'The model gave an empty answer.');
    checks.push({ name: 'The model replies', ok: true, detail: '' });
    return usesTools(said.includes(word), checks, end);
  } finally {
    own.done();
  }
}

function tooSlow(checks, end) {
  checks.push({ name: 'The model replies', ok: false, detail: 'It took longer than two minutes. A large model may still be loading.' });
  return end('The model did not reply within two minutes. If it is still loading, try again in a while.');
}

/** GET /models at the configured address (or a draft's), in both protocols' forms. */
async function models(draft, { fetch = net.fetch, timeout = 8000 } = {}) {
  let p;
  try {
    p = isDraft(draft) ? resolveDraft(draft) : resolve();
  } catch (err) {
    return { ok: false, current: '', models: [], error: errorText(err) };
  }
  const current = p.model === 'default' ? '' : p.model;
  if (!p.configured) return { ok: false, current, models: [], error: 'No model is connected yet.' };
  if (usedKeyProblem(p)) return { ok: false, current, models: [], error: usedKeyProblem(p) };
  const headers = { Accept: 'application/json' };
  if (p.key && p.auth !== 'none') {
    if (p.auth === 'bearer' || (!p.auth && p.protocol === 'openai')) headers.Authorization = `Bearer ${p.key}`;
    else headers['x-api-key'] = p.key;
  }
  if (p.protocol === 'anthropic') headers['anthropic-version'] = '2023-06-01';
  try {
    // Never followed elsewhere: the key belongs to this address.
    const res = await fetch(modelsUrl(p), { headers, redirect: 'error', credentials: 'omit', signal: AbortSignal.timeout(timeout) });
    const body = await res.text();
    if (!res.ok) throw new Error(`HTTP ${res.status}: ${body.slice(0, 2000)}`);
    const data = JSON.parse(body);
    const list = Array.isArray(data) ? data : data.data || data.models || [];
    const ids = [...new Set(list.map((m) => (typeof m === 'string' ? m : m && (m.id || m.name || m.model))).filter((id) => typeof id === 'string' && id))];
    return { ok: true, current, models: ids.map((id) => ({ id })) };
  } catch (err) {
    const raw = err.name === 'TimeoutError' ? 'connection timed out' : err instanceof SyntaxError ? 'HTTP 404' : `${errorText(err)} ${errorText(err.cause || '')}`;
    const { title, detail } = (await explain)(raw, { address: hostOf(p.baseUrl) && new URL(p.baseUrl).origin });
    return { ok: false, current, models: [], error: `${title}. ${detail}` };
  }
}

/** src/config.rs: models_endpoint. */
function modelsUrl({ protocol, baseUrl }) {
  if (protocol === 'openai') {
    if (baseUrl.endsWith('/chat/completions')) return baseUrl.replace(/\/chat\/completions$/, '/models');
    return baseUrl.endsWith('/v1') ? `${baseUrl}/models` : `${baseUrl}/v1/models`;
  }
  return `${baseUrl.replace(/\/v1\/messages$/, '').replace(/\/v1$/, '')}/v1/models`;
}

// ── Skills, agents, connectors ─────────────────────────────────────────────

const inFolder = (cwd) => ['--cwd', cli.existingDir(cwd)];
const byName = (a, b) => a.builtin - b.builtin || a.name.localeCompare(b.name);

async function skills({ cwd }) {
  const res = await cli.cliJson(['skills', '--json', ...inFolder(cwd)], 20000);
  if (!res.ok) return { ok: false, items: [], error: res.error };
  return { ok: true, items: res.data.map((s) => ({ name: s.name, description: s.description || '', builtin: /^<built-in>/.test(s.path || '') })).sort(byName) };
}

async function agents({ cwd }) {
  const res = await cli.cliJson(['agents', '--json', ...inFolder(cwd)], 20000);
  if (!res.ok) return { ok: false, items: [], error: res.error };
  return { ok: true, items: res.data.map((a) => ({ name: a.name, description: a.description || '', builtin: !!a.builtin })).sort(byName) };
}

async function connectors({ cwd }) {
  const configPath = mcpFile();
  const res = await cli.cliJson(['mcp', 'list', '--json', ...inFolder(cwd)], 60000);
  if (!res.ok) return { ok: false, items: [], error: res.timedOut ? 'A connector took longer than a minute to start.' : res.error, configPath };
  const items = (res.data.servers || []).map((s) => ({
    name: s.name,
    status: s.error ? 'error' : /disabled|off|skipped/i.test(s.status || '') ? 'off' : 'connected',
    tools: s.tools || 0,
    detail: s.error || '',
  }));
  for (const warning of res.data.warnings || []) {
    const hit = /^MCP server '(.+?)' (?:unavailable|skipped): ([\s\S]+)$/.exec(warning);
    if (hit && !items.some((i) => i.name === hit[1])) items.push({ name: hit[1], status: 'error', tools: 0, detail: hit[2] });
  }
  return { ok: true, items, configPath };
}

async function openConfig({ which }) {
  const [file, empty] = which === 'mcp' ? [mcpFile(), '{\n  "mcpServers": {}\n}\n'] : [configFile(), '{}\n'];
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (!fs.existsSync(file)) fs.writeFileSync(file, empty, { mode: 0o600 });
    const failed = await shell.openPath(file);
    if (failed) shell.showItemInFolder(file);
    return { ok: true, path: file };
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
}

/** `changed`: another connection was saved. */
function installProvider({ changed = () => {} } = {}) {
  // What a test left behind when the app was ended in the middle of it.
  fs.rm(draftsDir(), { recursive: true, force: true }, () => {});
  handle('provider:get', guarded(get));
  handle('autonomy:get', guarded(() => ({ ok: true, autonomy: autonomy() })));
  handle('provider:set', guarded(async (fields) => {
    const res = await set(fields);
    if (res.ok) changed();
    return res;
  }));
  handle('provider:test', guarded((draft) => test(draft)));
  handle('models:list', guarded((draft) => models(draft)));
  handle('skills:list', skills);
  handle('agents:list', agents);
  handle('connectors:list', connectors);
  handle('config:open', openConfig);
}

/** What a running session holds on to: another text means that it talks to the wrong place. */
function connection() {
  try {
    const { protocol, baseUrl, auth, key } = resolve();
    return JSON.stringify([protocol, baseUrl, auth, key]);
  } catch {
    return '';
  }
}

module.exports = { autonomy, connection, installProvider, configDir, isConfigured, resolve, resolveDraft, guarded, draftConfig, get, set, test, models, modelsUrl, configFile };
