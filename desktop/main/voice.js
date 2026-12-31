'use strict';

// Voice: the CLI's microphone and speech model, for Chat.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const cli = require('./cli.js');
const chat = require('./chat.js');
const { handle, send, errorText } = require('./ipc.js');
const { configFile } = require('./provider.js');

const voices = new Map(); // voice request id -> { say(word), stop() }
const downloads = new Map(); // running download process -> { what, cancelled }

function lastJsonLine(text) {
  const lines = String(text || '')
    .trim()
    .split(/\r?\n/)
    .filter(Boolean);
  try {
    return JSON.parse(lines[lines.length - 1] || 'null');
  } catch {
    return null;
  }
}

const startCli = (args, stdin) => spawn(cli.binaryToStart(), args, { env: cli.childEnv(), stdio: [stdin, 'pipe', 'pipe'], windowsHide: true });

/** The host that turns speech into text when the configuration file names one (crates/voice/src/settings.rs), else ''. */
function soundGoesTo() {
  try {
    const { voice } = JSON.parse(fs.readFileSync(configFile(), 'utf8').replace(/^\uFEFF/, ''));
    if (!voice || !voice.server) return '';
    const url = String(voice.server.url || '');
    return URL.canParse(url) ? new URL(url).host : url || 'unknown';
  } catch {
    return '';
  }
}

async function status() {
  const res = await cli.runCli(['voice', '--status', '--json'], 15000);
  const parsed = lastJsonLine(res.stdout);
  const server = soundGoesTo();
  if (parsed && typeof parsed === 'object') return server ? { ...parsed, server } : parsed;
  return {
    ready: false,
    state: 'unavailable',
    on: false,
    error: { message: res.error || (res.stderr || '').trim() || 'Voice is not available.', fix: '' },
  };
}

/** `what`: 'voice' for the one that speaks, else the model that hears. */
async function download({ what } = {}) {
  return new Promise((resolve) => {
    let proc;
    try {
      proc = startCli(what === 'voice' ? ['voice', '--download-voice', '--json'] : ['voice', '--download', '--json', '--enable'], 'ignore');
    } catch (err) {
      resolve({ ok: false, error: errorText(err) });
      return;
    }
    downloads.set(proc, { what, cancelled: false });
    let settled = false;
    let failure = null;
    let errOut = '';
    const finish = (result) => {
      if (settled) return;
      settled = true;
      const { cancelled } = downloads.get(proc);
      downloads.delete(proc);
      resolve(cancelled ? { ok: false, cancelled: true, error: 'The download was stopped.' } : result);
    };
    cli.eachLine(proc.stdout, (line) => {
      if (!line.trim()) return;
      let ev;
      try {
        ev = JSON.parse(line);
      } catch {
        return;
      }
      if (ev.type === 'error') failure = [ev.message, ev.fix].filter(Boolean).join(' · ') || 'The download failed.';
      send('voice:progress', { ...ev, what });
    });
    cli.eachLine(proc.stderr, (line) => { errOut += `${line}\n`; });
    proc.on('error', (err) => finish({ ok: false, error: errorText(err) }));
    proc.on('close', (code) => {
      if (code === 0 && !failure) finish({ ok: true });
      else finish({ ok: false, error: failure || errOut.trim() || `The download stopped unexpectedly (code ${code}).` });
    });
  });
}

/** What has arrived is kept: the next download goes on from there. */
function cancelDownload({ what } = {}) {
  for (const [proc, one] of downloads) {
    if (one.what !== what) continue;
    one.cancelled = true;
    try { proc.kill(); } catch {}
  }
  return { ok: true };
}

/**
 * Speak into the message box of a chat: { id, chat, cwd, sessionId, mode,
 * model, effort }. The chat's session listens; where there is none yet (no
 * folder, no model, an older program) the program listens by itself. Both say
 * the same events.
 */
async function listen({ id, ...opts }) {
  if (!id || typeof id !== 'string') return { error: 'No voice request id.' };
  const one = { said: '', say: (word) => { one.said = word; }, stop() {} };
  voices.set(id, one);
  const over = (code = 0, signal = null) => {
    if (!voices.delete(id)) return;
    send('voice:done', { id, code, signal });
  };
  const tell = (event) => voices.has(id) && send('voice:event', { id, event });
  let there = null;
  try {
    there = await chat.dictate(opts, id, { tell, over });
  } catch {}
  if (!there && one.said) {
    // Taken back before anything listened.
    tell({ type: 'cancelled', text: '' });
    over();
    return { ok: true, id };
  }
  try {
    there = there || alone(tell, over);
  } catch (err) {
    voices.delete(id);
    return { error: errorText(err) };
  }
  const { said } = one;
  Object.assign(one, there);
  if (said) one.say(said);
  return { ok: true, id, levels: !there.stop };
}

/** The program listens by itself, without a session. */
function alone(tell, over) {
  const proc = startCli(['voice', '--json', '--enable', '--silence', '0'], 'pipe');
  cli.eachLine(proc.stdout, (line) => {
    if (!line.trim()) return;
    try {
      const ev = JSON.parse(line);
      if (ev && ev.type) tell(ev);
    } catch {}
  });
  cli.eachLine(proc.stderr, (line) => {
    if (line.trim()) tell({ type: 'stderr', message: line });
  });
  proc.stdin.on('error', () => {});
  proc.on('error', (err) => tell({ type: 'error', message: errorText(err), fix: '', text: '' }));
  proc.on('close', over);
  return { say: (word) => proc.stdin.write(`${word}\n`), stop: () => proc.kill() };
}

function say(word) {
  return ({ id }) => {
    try { voices.get(id)?.say(word); } catch {}
    return true;
  };
}

async function setMicrophone({ id }) {
  const value = id == null || id === '' ? 'default' : String(id);
  const res = await cli.runCli(['voice', '--set-microphone', value, '--json'], 30000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && parsed.type === 'error') {
    return { ok: false, error: [parsed.message, parsed.fix].filter(Boolean).join(' · ') || 'The microphone could not be saved.' };
  }
  if (res.ok || (parsed && parsed.ok === true)) return { ok: true };
  return { ok: false, error: res.error || 'The microphone could not be saved.' };
}

/** { voice } or { speed }: who speaks, and how fast. */
async function set({ voice, speed }) {
  const res = await cli.runCli(['voice', '--json', ...(voice === undefined ? ['--set-speed', String(speed)] : ['--set-voice', String(voice)])], 15000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && parsed.ok === true) return { ok: true };
  return { ok: false, error: parsed && parsed.message ? [parsed.message, parsed.fix].filter(Boolean).join('. ') : res.error || 'This could not be saved.' };
}

// ── Reading aloud ────────────────────────────────────────────────────────

// One process answers all questions of how a text is spoken; it goes when
// nothing has been read for a while.
const REST = 5 * 60e3;
let reader = null; // { proc, asked: request id -> answer function, says: ids of sentences, timer }
let asks = 0;

function endReader() {
  const one = reader;
  reader = null;
  if (!one) return;
  clearTimeout(one.timer);
  try { one.proc.kill(); } catch {}
}

function startReader() {
  const one = { proc: startCli(['voice', '--aloud'], 'pipe'), asked: new Map(), says: new Set(), timer: null };
  const over = (error) => {
    if (reader === one) reader = null;
    clearTimeout(one.timer);
    for (const answer of one.asked.values()) answer({ error });
    one.asked.clear();
    for (const id of one.says) send('voice:sound', { type: 'error', id, message: error });
    one.says.clear();
  };
  cli.eachLine(one.proc.stdout, (line) => {
    let said;
    try {
      said = JSON.parse(line);
    } catch {
      return;
    }
    if (one.says.has(said.id)) {
      if (said.type !== 'sound') one.says.delete(said.id);
      send('voice:sound', said);
      return;
    }
    const answer = one.asked.get(said.id);
    one.asked.delete(said.id);
    if (answer) answer(said);
  });
  let errOut = '';
  cli.eachLine(one.proc.stderr, (line) => { errOut = line || errOut; });
  one.proc.stdin.on('error', () => {});
  one.proc.on('error', (err) => over(errorText(err)));
  one.proc.on('close', () => over(errOut || 'The program that reads ended.'));
  return one;
}

function theReader() {
  reader = reader || startReader();
  const one = reader;
  clearTimeout(one.timer);
  one.timer = setTimeout(() => reader === one && endReader(), REST);
  return one;
}

/** { blocks, chosen } as js/aloud/pieces.js finds them → { sentences, own } or { error } */
async function sentences({ blocks, chosen }) {
  const one = theReader();
  const id = (asks += 1);
  return new Promise((resolve) => {
    one.asked.set(id, resolve);
    one.proc.stdin.write(`${JSON.stringify({ type: 'read', id, blocks, chosen: !!chosen })}\n`);
  });
}

/** One sentence in Meccha's voice: its sound comes as `voice:sound`, piece by piece. */
async function sound({ id, text, language, voice, speed }) {
  const one = theReader();
  one.says.add(id);
  one.proc.stdin.write(`${JSON.stringify({ type: 'say', id, text, language, voice, speed })}\n`);
  return { ok: true };
}

/** What was to be said is not said any more. */
async function hush() {
  if (!reader) return { ok: true };
  reader.says.clear();
  reader.proc.stdin.write('{"type":"hush"}\n');
  return { ok: true };
}

function installVoice() {
  handle('voice:set', set);
  handle('voice:say', sound);
  handle('voice:hush', hush);
  handle('voice:sentences', sentences);
  handle('voice:status', status);
  handle('voice:download', download);
  handle('voice:downloadCancel', cancelDownload);
  handle('voice:start', listen);
  handle('voice:stop', say('stop'));
  handle('voice:cancel', say('cancel'));
  handle('voice:setMicrophone', setMicrophone);
}

function stopAll() {
  endReader();
  for (const one of voices.values()) {
    try { one.stop(); } catch {}
  }
  for (const proc of downloads.keys()) {
    try { proc.kill(); } catch {}
  }
}

module.exports = { installVoice, stopAll, soundGoesTo };
