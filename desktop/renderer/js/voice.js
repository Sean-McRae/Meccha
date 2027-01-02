// Voice input: the bundled CLI listens and recognizes speech on this computer;
// its words land in the message box at the cursor. This module owns the
// microphone and the text; the composer draws `voice` when 'voice' is sent and
// says where the words go (setVoiceBox), so nothing here touches the page.
import { emit } from './bus.js';
import { takeStatus } from './aloud/own.js';

export const voice = {
  active: false, // the microphone is open (or opening)
  levels: false, // it says how loud it is
  stopping: false,
  phase: '', // preparing | listening | speech | finishing
  since: 0, // when it began to listen
  text: '', // one line for the person: what is going on or went wrong
  tone: '', // '' | info | warn | error
  notice: '', // something to know while it listens, from the CLI
  problem: null, // { tone: 'warn' | 'error', message, fix, microphone? } until dismissed
  model: '', // the speech model: '' | offer | downloading | checking | failed | ready
  server: '', // the host that turns speech into text, '' for this computer
  offer: null, // { name, credit, bytes, done, host, folder }
  progress: null, // 0..100 while the speech model downloads
  download: null, // { done, total, startDone, startedAt }
  modelError: null, // { message, fix }
  microphones: [], // { id, name, default, muted }
  microphone: '', // the chosen id, '' for the system's default
  id: null,
  key: null, // the draft the words belong to
  original: null, // the box before the first word: { value, start, end }
  before: '',
  after: '',
  live: '',
  lastError: '',
};
let statusTimer = null;

// read() → { key, value, start, end, session }; write(key, value, start, end);
// focus(); discarded({ key, value, end }) after a cancel that threw words away;
// send(key) when the person set voice to send what was said.
let box = { read: () => ({ key: '', value: '', start: 0, end: 0, session: {} }), write() {}, focus() {}, discarded() {}, send() {} };
export function setVoiceBox(next) {
  box = next;
}

function setVoiceStatus(text, tone = '') {
  clearTimeout(statusTimer);
  voice.text = text || '';
  voice.tone = text ? tone : '';
  emit('voice', voice);
  if (text && tone === 'info') {
    statusTimer = setTimeout(() => {
      if (voice.text === text) setVoiceStatus('');
    }, 6000);
  }
}

const updateVoiceUi = () => emit('voice', voice);

function setMicrophones(status) {
  voice.microphones = status && Array.isArray(status.microphones) ? status.microphones : [];
  voice.server = (status && status.server) || '';
  takeStatus(status);
  voice.microphone = (status && typeof status.microphone === 'string' && status.microphone) || '';
  emit('voice', voice);
}

/** Where the sound goes, in words. */
export const soundGoes = () =>
  voice.server ? 'Speech becomes text on the voice server in your configuration file. Your sound is sent there.' : 'Speech becomes text on this computer. No sound leaves it.';

export async function refreshMicrophones() {
  try {
    setMicrophones(await window.meccha.voiceStatus());
  } catch {}
}

/** Save the microphone to use; '' for the system's default. Returns an error text or null. */
export async function chooseMicrophone(id) {
  let res;
  try {
    res = await window.meccha.voiceSetMicrophone(id || null);
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (!res || !res.ok) {
    await refreshMicrophones();
    return (res && res.error) || 'The microphone could not be saved.';
  }
  voice.microphone = id || '';
  if (voice.problem && voice.problem.microphone) voice.problem = null;
  emit('voice', voice);
  return null;
}

// The CLI says what is wrong and how to fix it; some calls join both with " · ".
function problemFrom(error, fallback) {
  if (error && typeof error === 'object') return { message: error.message || fallback, fix: error.fix || '' };
  const [message, ...fix] = String(error || fallback).split(' · ');
  return { message, fix: fix.join(' ') };
}

function fail(error, fallback) {
  const problem = { tone: 'error', ...problemFrom(error, fallback) };
  voice.problem = problem;
  setVoiceStatus([problem.message, problem.fix].filter(Boolean).join(' · '), 'error');
}

export function dismissVoiceProblem() {
  voice.problem = null;
  setVoiceStatus('');
}

/** Put spoken words at the cursor between `before` and `after`, with spaces as needed. */
export function composeSpoken(before, words, after) {
  const clean = String(words == null ? '' : words).trim();
  if (!clean) return { value: before + after, end: before.length };
  const cjk = /[\u3000-\u9fff\uac00-\ud7af]/;
  const closingStart = /^[.,;:!?)\]}%…]/;
  const openingBefore = /[([{<@#/~`"']$/;
  const lastBefore = before.slice(-1);
  const firstWord = clean.slice(0, 1);
  const lastWord = clean.slice(-1);
  const firstAfter = after.slice(0, 1);
  const unspaced = cjk.test(lastBefore) || cjk.test(firstWord) || cjk.test(lastWord) || cjk.test(firstAfter);
  const lead = before && !/\s$/.test(before) && !closingStart.test(clean) && !openingBefore.test(before) && !unspaced;
  const trail =
    after && !/^\s/.test(after) && !closingStart.test(after) && !/^["'`]/.test(after) && !unspaced;
  const inserted = `${lead ? ' ' : ''}${clean}${trail ? ' ' : ''}`;
  return { value: before + inserted + after, end: before.length + (lead ? 1 : 0) + clean.length };
}

function applyVoiceLive(words) {
  voice.live = words;
  const composed = composeSpoken(voice.before, words, voice.after);
  box.write(voice.key, composed.value, composed.end, composed.end);
}

/** The box as it was before voice, with what was selected in it. */
function putBack() {
  const { value, start, end } = voice.original;
  box.write(voice.key, value, start, end);
}

function closed() {
  voice.active = false;
  voice.stopping = false;
  voice.id = null;
  voice.phase = '';
  voice.notice = '';
}

// ── The speech model ─────────────────────────────────────────────────────

/** Download what `voice.offer` describes. The composer shows how far it is. */
export async function downloadVoiceModel() {
  if (voice.model === 'downloading' || voice.model === 'checking') return false;
  voice.model = 'downloading';
  voice.modelError = null;
  voice.progress = null;
  voice.download = null;
  setVoiceStatus('Downloading the speech model…');
  let res;
  try {
    res = await window.meccha.voiceDownload();
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  const { done = 0 } = voice.download || {};
  voice.progress = null;
  voice.download = null;
  if (res && res.cancelled) {
    // Offered again, to go on where it stopped.
    voice.offer = { ...voice.offer, done };
    voice.model = 'offer';
    setVoiceStatus('');
    return false;
  }
  if (!res || !res.ok) {
    voice.model = 'failed';
    voice.modelError = problemFrom(res && res.error, 'The download stopped.');
    setVoiceStatus('');
    return false;
  }
  // Minutes may have passed: the microphone opens when the person asks again.
  voice.model = 'ready';
  setVoiceStatus('');
  refreshMicrophones();
  return true;
}

export function cancelVoiceDownload() {
  if (voice.model !== 'downloading' && voice.model !== 'checking') return;
  setVoiceStatus('Stopping the download…');
  window.meccha.voiceDownloadCancel().catch(() => {});
}

export function closeVoiceModel() {
  if (voice.model === 'downloading' || voice.model === 'checking') return;
  voice.model = '';
  updateVoiceUi();
}

/** The speech model is missing: the card above the message box offers it. */
export function offerModel(offer) {
  voice.offer = offer || {};
  voice.model = 'offer';
  setVoiceStatus('');
}

// ── Listening ────────────────────────────────────────────────────────────

export async function startVoice() {
  if (voice.active) {
    stopVoice();
    return;
  }
  if (voice.model === 'downloading' || voice.model === 'checking') return;
  const now = box.read();
  const id = `voice-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  Object.assign(voice, {
    active: true,
    id,
    key: now.key,
    original: { value: now.value, start: now.start, end: now.end },
    before: now.value.slice(0, now.start),
    after: now.value.slice(now.end),
    live: '',
    lastError: '',
    problem: null,
    model: '',
    stopping: false,
    phase: 'preparing',
    since: 0,
    notice: '',
    levels: false,
  });
  setVoiceStatus('Opening the microphone…');
  box.focus(voice.key);
  // Whether it can listen, the program says itself: nothing is asked before.
  let res;
  try {
    res = await window.meccha.voiceStart({ ...now.session, id });
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  if (id !== voice.id) return;
  if (!res || res.error) {
    closed();
    fail(res && res.error, 'Voice could not start.');
    return;
  }
  voice.levels = !!res.levels;
  updateVoiceUi();
  if (!voice.microphones.length) refreshMicrophones();
}

export function stopVoice() {
  if (!voice.active || voice.stopping) return;
  voice.stopping = true;
  setVoiceStatus('Finishing…');
  window.meccha.voiceStop(voice.id).catch(() => {});
}

/** Over at once, whatever the program is at: main/chat.js sees to it that the microphone closes. */
export function cancelVoice() {
  if (!voice.active) return;
  window.meccha.voiceCancel(voice.id).catch(() => {});
  handle({ type: 'cancelled', text: '' });
}

/** The words the program was unsure of, each once: places in `text`. */
export const doubted = (text, doubts) => [...new Set((Array.isArray(doubts) ? doubts : []).map((at) => (Array.isArray(at) ? text.slice(at[0], at[1]).trim() : '')).filter(Boolean))];

function handle(event) {
  switch (event.type) {
    case 'state': {
      const label =
        { preparing: 'Opening the microphone…', listening: 'Listening… speak now', speech: 'Hearing you…', finishing: 'Finishing…' }[
          event.state
        ] || 'Listening…';
      voice.phase = event.state;
      if (!voice.since && (event.state === 'listening' || event.state === 'speech')) voice.since = Date.now();
      setVoiceStatus(label);
      break;
    }
    case 'levels':
      emit('voice-levels', Array.isArray(event.levels) ? event.levels : []);
      break;
    case 'text':
      applyVoiceLive(event.text != null ? event.text : `${event.settled || ''}${event.changing || ''}`);
      updateVoiceUi();
      break;
    case 'notice':
      voice.notice = event.message ? String(event.message) : '';
      updateVoiceUi();
      break;
    case 'needs_model':
      closed();
      putBack();
      offerModel(event.offer);
      refreshMicrophones(); // and where the sound would go
      break;
    case 'final': {
      // Words the person has seen stay, even when the last pass finds none.
      const words = String(event.text || '').trim() || String(voice.live || '').trim();
      if (words) applyVoiceLive(words);
      else putBack();
      const count = words.split(/\s+/).filter(Boolean).length;
      const key = voice.key;
      closed();
      const unsure = doubted(String(event.text || ''), event.doubts);
      if (count) setVoiceStatus(`${count} word${count === 1 ? '' : 's'} added${unsure.length ? `, please check ${unsure.map((w) => `“${w}”`).join(', ')}` : ''}`, 'info');
      else {
        voice.problem = { tone: 'warn', message: 'No words were heard.', fix: 'Check that the right microphone is chosen and not muted.', microphone: true };
        setVoiceStatus('');
      }
      box.focus(key);
      if (count && event.send === true) box.send(key);
      break;
    }
    case 'cancelled': {
      if (event.text && !String(voice.live || '').trim()) voice.live = event.text;
      const lost = String(voice.live || '').trim() ? { key: voice.key, ...composeSpoken(voice.before, voice.live, voice.after) } : null;
      putBack();
      voice.live = '';
      const key = voice.key;
      closed();
      setVoiceStatus('');
      box.focus(key);
      if (lost) box.discarded(lost);
      break;
    }
    case 'error': {
      voice.lastError = event.message || 'Voice stopped';
      if (event.text) applyVoiceLive(event.text);
      else if (!voice.live) putBack();
      const key = voice.key;
      closed();
      fail({ message: event.message, fix: event.fix }, 'Voice stopped.');
      box.focus(key);
      break;
    }
    case 'stderr':
      if (!voice.lastError) voice.lastError = event.message || '';
      break;
    default:
      break;
  }
}

export function installVoice() {
  window.meccha.onVoiceEvent(({ id, event }) => {
    if (event && id === voice.id) handle(event);
  });

  // The process ended without a last word: what was heard stays in the box.
  window.meccha.onVoiceDone(({ id, code }) => {
    if (id !== voice.id) return;
    if (!String(voice.live || '').trim()) putBack();
    closed();
    if (code !== 0 && code !== 130) fail(voice.lastError || (voice.live ? 'Voice stopped early. The words so far are in the box.' : 'Voice stopped early.'));
    else setVoiceStatus('');
  });

  window.meccha.onVoiceProgress((ev) => {
    if (!ev || ev.what === 'voice' || (voice.model !== 'downloading' && voice.model !== 'checking')) return;
    if (ev.type === 'progress') {
      const done = Number(ev.done) || 0;
      const total = Number(ev.total) || 0;
      if (!voice.download) voice.download = { startDone: done, startedAt: Date.now() };
      Object.assign(voice.download, { done, total });
      voice.progress = total > 0 ? Math.min(100, Math.round((done * 100) / total)) : null;
      if (voice.model === 'checking') voice.model = 'downloading';
      setVoiceStatus(`Downloading the speech model… ${voice.progress != null ? `${voice.progress}%` : ''}`.trim());
    } else if (ev.type === 'checking') {
      if (voice.model === 'downloading') voice.model = 'checking';
      setVoiceStatus('Checking the speech model…');
    }
  });
}
