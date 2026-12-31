// Voice input: the bundled CLI listens and recognizes speech on this computer;
// its words land in the message box at the cursor. This module owns the
// microphone and the text; the composer draws `voice` when 'voice' is sent.
import { emit } from './bus.js';
import { confirmDialog } from './ui/dialog.js';
import { $ } from './ui/dom.js';

export const voice = {
  active: false, // the microphone is open (or opening)
  busy: false, // checking or downloading before it can open
  stopping: false,
  phase: '', // preparing | listening | speech | finishing
  text: '', // one line for the person: what is going on or went wrong
  tone: '', // '' | info | warn | error
  progress: null, // 0..100 while the speech model downloads
  microphones: [], // { id, name, default, muted }
  microphone: '', // the chosen id, '' for the system's default
  id: null,
  before: '',
  after: '',
  live: '',
  lastError: '',
};
let statusTimer = null;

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
  voice.microphone = (status && typeof status.microphone === 'string' && status.microphone) || '';
  emit('voice', voice);
}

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
  emit('voice', voice);
  return null;
}

/** The message box changed by voice: let the composer grow and save it. */
const autoGrow = () => $('input').dispatchEvent(new Event('input', { bubbles: true }));

function voiceErrorMessage(error) {
  if (!error) return '';
  if (typeof error === 'string') return error;
  const message = error.message || '';
  const fix = error.fix || '';
  return [message, fix].filter(Boolean).join(' · ');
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
  const input = $('input');
  const composed = composeSpoken(voice.before, words, voice.after);
  input.value = composed.value;
  try {
    input.setSelectionRange(composed.end, composed.end);
  } catch {}
  autoGrow();
}

export async function downloadVoiceModel(offer) {
  const bytes = Number((offer && offer.bytes) || 0);
  const size = bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`;
  const detail = [
    `${(offer && offer.name) || 'Speech model'} · ${size}`,
    offer && offer.credit ? `By ${offer.credit}` : '',
    offer && offer.host ? `From ${offer.host}` : '',
    offer && offer.folder ? `Kept in ${offer.folder}` : '',
    '',
    'Speech is recognized on this computer. No sound leaves it.',
  ]
    .filter(Boolean);
  const ok = await confirmDialog({ title: 'Download the speech model for voice?', body: detail, confirm: 'Download', cancel: 'Not now' });
  if (!ok) return false;
  setVoiceStatus(`Downloading ${(offer && offer.name) || 'the speech model'}…`);
  let res;
  try {
    res = await window.meccha.voiceDownload();
  } catch (err) {
    res = { ok: false, error: String((err && err.message) || err) };
  }
  if (!res || !res.ok) {
    const msg = (res && res.error) || 'The download failed.';
    setVoiceStatus(msg, 'error');
        return false;
  }
  return true;
}

export async function startVoice() {
  if (voice.active) {
    stopVoice();
    return;
  }
  if (voice.busy) return;
  voice.busy = true;
  voice.lastError = '';
  updateVoiceUi();
  setVoiceStatus('Checking voice…');
  try {
    let status = await window.meccha.voiceStatus();
    if (!status || status.state === 'unavailable' || (status.error && !status.ready)) {
      const msg = voiceErrorMessage(status && status.error) || 'Voice is not available.';
      setVoiceStatus(msg, 'error');
            return;
    }
    if (status.state === 'needs_model' || !status.ready) {
      if (!(await downloadVoiceModel(status.offer || {}))) {
        setVoiceStatus('');
        return;
      }
      status = await window.meccha.voiceStatus();
      if (!status || !status.ready) {
        const msg = voiceErrorMessage(status && status.error) || 'The speech model is not ready yet.';
        setVoiceStatus(msg, 'error');
        return;
      }
    }
    setMicrophones(status);
    const input = $('input');
    const start = typeof input.selectionStart === 'number' ? input.selectionStart : input.value.length;
    const end = typeof input.selectionEnd === 'number' ? input.selectionEnd : start;
    voice.before = input.value.slice(0, start);
    voice.after = input.value.slice(end);
    voice.live = '';
    voice.stopping = false;
    const id = `voice-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    voice.id = id;
    voice.active = true;
    updateVoiceUi();
    setVoiceStatus('Opening the microphone…');
    // Chat voice stays open until the person stops it: a short pause must not
    // close the microphone in the middle of a thought.
    const res = await window.meccha.voiceStart({ id, silence: 0, microphone: (status && status.microphone) || undefined });
    if (!res || res.error) {
      voice.active = false;
      voice.id = null;
      voice.stopping = false;
      const msg = (res && res.error) || 'Could not start voice.';
      setVoiceStatus(msg, 'error');
            return;
    }
    $('input').focus();
  } catch (err) {
    const msg = String((err && err.message) || err);
    setVoiceStatus(msg, 'error');
      } finally {
    voice.busy = false;
    updateVoiceUi();
  }
}

export function stopVoice() {
  if (!voice.active || !voice.id || voice.stopping) return;
  voice.stopping = true;
  setVoiceStatus('Finishing…');
  window.meccha.voiceStop(voice.id).catch(() => {});
  updateVoiceUi();
}

export function cancelVoice() {
  if (!voice.active || !voice.id) return;
  window.meccha.voiceCancel(voice.id).catch(() => {});
}

export function installVoice() {
  window.meccha.onVoiceEvent(({ id, event }) => {
    if (!event || id !== voice.id) return;
    switch (event.type) {
      case 'state': {
        const label =
          { preparing: 'Opening the microphone…', listening: 'Listening… speak now', speech: 'Hearing you…', finishing: 'Finishing…' }[
            event.state
          ] || 'Listening…';
        voice.phase = event.state;
        setVoiceStatus(label);
        break;
      }
      case 'text':
        applyVoiceLive(event.text != null ? event.text : `${event.settled || ''}${event.changing || ''}`);
        break;
      case 'notice':
        if (event.message) setVoiceStatus(`${event.message}`, 'warn');
        break;
      case 'final': {
        applyVoiceLive(event.text || '');
        const count = String(event.text || '')
          .trim()
          .split(/\s+/)
          .filter(Boolean).length;
        voice.active = false;
        voice.stopping = false;
        voice.id = null;
        updateVoiceUi();
        if (count) setVoiceStatus(`${count} word${count === 1 ? '' : 's'} added · Enter to send`, 'info');
        else setVoiceStatus('Heard nothing · check the microphone', 'warn');
        $('input').focus();
        break;
      }
      case 'cancelled': {
        const input = $('input');
        input.value = voice.before + voice.after;
        try {
          input.setSelectionRange(voice.before.length, voice.before.length);
        } catch {}
        autoGrow();
        voice.active = false;
        voice.stopping = false;
        voice.id = null;
        voice.live = '';
        updateVoiceUi();
        setVoiceStatus('Voice cancelled', 'info');
        break;
      }
      case 'error': {
        voice.lastError = voiceErrorMessage(event) || 'Voice stopped';
        if (event.text) applyVoiceLive(event.text);
        else if (!voice.live) {
          $('input').value = voice.before + voice.after;
          autoGrow();
        }
        voice.active = false;
        voice.stopping = false;
        voice.id = null;
        updateVoiceUi();
        setVoiceStatus(voice.lastError, 'error');
        $('input').focus();
        break;
      }
      case 'stderr':
        if (!voice.lastError) voice.lastError = event.message || '';
        break;
      default:
        break;
    }
  });

  window.meccha.onVoiceDone(({ id, code }) => {
    if (id !== voice.id) return;
    voice.active = false;
    voice.stopping = false;
    voice.id = null;
    updateVoiceUi();
    if (code && code !== 0 && code !== 130 && !voice.lastError) {
      setVoiceStatus(`Voice stopped (exit ${code})`, 'error');
    }
  });

  window.meccha.onVoiceProgress((ev) => {
    if (!ev) return;
    if (ev.type === 'progress') {
      const pct = ev.total > 0 ? Math.round((ev.done * 100) / ev.total) : null;
      const mb = (n) => (Number(n || 0) / 1e6).toFixed(1);
      voice.progress = pct;
      setVoiceStatus(
        `Downloading the speech model… ${pct != null ? `${pct}% · ` : ''}${mb(ev.done)} of ${mb(ev.total)} MB`
      );
    } else if (ev.type === 'checking') {
      setVoiceStatus('Checking the speech model download…');
    } else if (ev.type === 'error') {
      setVoiceStatus(voiceErrorMessage(ev) || 'The download failed.', 'error');
    }
  });
}
