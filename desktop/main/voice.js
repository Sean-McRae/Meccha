'use strict';

// Voice: the CLI's microphone and speech model, for Chat.

const { spawn } = require('node:child_process');
const cli = require('./cli.js');
const { handle, send, errorText } = require('./ipc.js');

const voices = new Map(); // voice request id -> proc
const downloads = new Set(); // running `meccha voice --download` processes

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

async function status() {
  await cli.whenReady();
  const res = await cli.runCli(['voice', '--status', '--json'], 15000);
  const parsed = lastJsonLine(res.stdout);
  if (parsed && typeof parsed === 'object') return parsed;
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
    downloads.add(proc);
    let settled = false;
    let failure = null;
    let errOut = '';
    const finish = (result) => {
      if (settled) return;
      settled = true;
      downloads.delete(proc);
      resolve(result);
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
      else finish({ ok: false, error: failure || errOut.trim() || `meccha voice exited with code ${code}` });
    });
  });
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
  handle('voice:start', listen);
  handle('voice:stop', say('stop'));
  handle('voice:cancel', say('cancel'));
  handle('voice:setMicrophone', setMicrophone);
}

function stopAll() {
  for (const proc of [...voices.values(), ...downloads]) {
    try { proc.kill(); } catch {}
  }
}

module.exports = { installVoice, stopAll };
