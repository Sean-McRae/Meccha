'use strict';

// Voice: the CLI's microphone and speech model, for Chat.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const cli = require('./cli.js');
const { handle, send, errorText } = require('./ipc.js');
const { configFile } = require('./provider.js');

const voices = new Map(); // voice request id -> proc
const downloads = new Map(); // running `meccha voice --download` process -> cancelled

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
  await cli.whenReady();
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

async function download() {
  await cli.whenReady();
  return new Promise((resolve) => {
    let proc;
    try {
      proc = startCli(['voice', '--download', '--json', '--enable'], 'ignore');
    } catch (err) {
      resolve({ ok: false, error: errorText(err) });
      return;
    }
    downloads.set(proc, false);
    let settled = false;
    let failure = null;
    let errOut = '';
    const finish = (result) => {
      if (settled) return;
      settled = true;
      const cancelled = downloads.get(proc);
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
      send('voice:progress', ev);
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
function cancelDownload() {
  for (const proc of downloads.keys()) {
    downloads.set(proc, true);
    try { proc.kill(); } catch {}
  }
  return { ok: true };
}

async function listen({ id, silence, language, microphone }) {
  await cli.whenReady();
  if (!id || typeof id !== 'string') return { error: 'No voice request id.' };
  const args = ['voice', '--json', '--enable'];
  if (typeof silence === 'number' && Number.isFinite(silence)) args.push('--silence', String(silence));
  if (language) args.push('--language', String(language));
  if (microphone) args.push('--microphone', String(microphone));
  let proc;
  try {
    proc = startCli(args, 'pipe');
  } catch (err) {
    return { error: errorText(err) };
  }
  voices.set(id, proc);
  const tell = (event) => send('voice:event', { id, event });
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
  proc.on('close', (code, signal) => {
    voices.delete(id);
    send('voice:done', { id, code, signal });
  });
  return { ok: true, id };
}

function say(word) {
  return ({ id }) => {
    const proc = voices.get(id);
    if (proc) {
      try { proc.stdin.write(`${word}\n`); } catch {}
    }
    return true;
  };
}

async function setMicrophone({ id }) {
  await cli.whenReady();
  const value = id == null || id === '' ? 'default' : String(id);
  const res = await cli.runCli(['voice', '--set-microphone', value, '--json'], 30000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && parsed.type === 'error') {
    return { ok: false, error: [parsed.message, parsed.fix].filter(Boolean).join(' · ') || 'The microphone could not be saved.' };
  }
  if (res.ok || (parsed && parsed.ok === true)) return { ok: true };
  return { ok: false, error: res.error || 'The microphone could not be saved.' };
}

function installVoice() {
  handle('voice:status', status);
  handle('voice:download', download);
  handle('voice:downloadCancel', cancelDownload);
  handle('voice:start', listen);
  handle('voice:stop', say('stop'));
  handle('voice:cancel', say('cancel'));
  handle('voice:setMicrophone', setMicrophone);
}

function stopAll() {
  for (const proc of [...voices.values(), ...downloads.keys()]) {
    try { proc.kill(); } catch {}
  }
}

module.exports = { installVoice, stopAll, soundGoesTo };
