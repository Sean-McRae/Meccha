// Meccha's own voice, the one it also has in voice mode and in films. The
// program makes the sound of a sentence, this page plays it. It is fetched
// once, when the person wants it, and nothing it says leaves the computer.
import { emit } from '../bus.js';
import { confirmDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';

export const own = {
  known: false,
  voice: 'system', // a name of `voices`, or 'system'
  speed: 1,
  language: 'en',
  downloaded: false,
  asked: false,
  offer: null, // { name, credit, bytes, done, host, folder }
  voices: [], // { name, accent, woman }
  loading: false,
  progress: null, // 0..100 while it downloads
  error: '',
};
const changed = () => emit('own-voice', own);

const megabytes = (bytes) => `${Math.ceil(bytes / 1e6)} MB`;
/** What a download would fetch, in words. */
export const offerFacts = ({ name, credit, bytes, host } = own.offer || {}) => [name, credit && `by ${credit}`, bytes && megabytes(bytes), host && `from ${host}`].filter(Boolean).join(', ');

/** Who speaks, as the program says it. */
export async function lookUp() {
  try {
    takeStatus(await window.meccha.voiceStatus());
  } catch {}
  return own;
}

export function takeStatus(status) {
  if (!status || !status.speaks) return;
  Object.assign(own, status.speaks, { known: true });
  changed();
}

/** Save { voice } or { speed }. Answers an error text or ''. */
export async function setOwn(change) {
  const before = Object.fromEntries(Object.keys(change).map((key) => [key, own[key]]));
  Object.assign(own, change);
  changed();
  let res;
  try {
    res = await window.meccha.voiceSet(change);
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  if (res && res.ok) return '';
  Object.assign(own, before);
  changed();
  return (res && res.error) || 'This could not be saved.';
}

export async function downloadOwn() {
  if (own.loading) return false;
  Object.assign(own, { loading: true, progress: null, error: '' });
  changed();
  let res;
  try {
    res = await window.meccha.voiceDownload({ what: 'voice' });
  } catch (err) {
    res = { error: String((err && err.message) || err) };
  }
  const ok = !!(res && res.ok);
  Object.assign(own, { loading: false, progress: null, downloaded: ok || own.downloaded, error: ok || (res && res.cancelled) ? '' : (res && res.error) || 'The download stopped.' });
  changed();
  if (!ok) lookUp(); // how much is there already
  return ok;
}

export const cancelOwn = () => window.meccha.voiceDownloadCancel({ what: 'voice' }).catch(() => {});

/** Asked a single time, when it would have spoken: do they want it? */
export async function offerOnce() {
  if (own.known && (own.asked || own.downloaded)) return;
  await lookUp();
  if (!own.known || own.downloaded || own.asked || own.loading || own.voice === 'system') return;
  own.asked = true;
  const yes = await confirmDialog({
    title: 'Download a voice that sounds like a person?',
    body: ['Meccha then speaks English with it, on this computer and without the internet. Every other language, and English until then, is spoken by this computer’s own voice.', `${offerFacts()}. It takes about 300 MB of memory while it is in use.`],
    confirm: `Download ${megabytes(own.offer.bytes - (own.offer.done || 0))}`,
    cancel: 'Not now',
  });
  setOwn({ voice: own.voice }); // the program knows by it that they were asked, also in the terminal
  if (!yes) return;
  toast('The voice is being downloaded. You can go on meanwhile.');
  downloadOwn().then((ok) => {
    if (ok) toast(`${own.voice} speaks from now on.`);
    else if (own.error) toast(`The voice was not downloaded. ${own.error}`, { tone: 'error' });
  });
}

// ── Speaking ─────────────────────────────────────────────────────────────

let context = null;
let line = []; // the sentences asked for, the one that sounds first
let ends = 0; // when the sound that is already lined up is over
let count = 0;

/** The same as `speak` of voices.js, one sentence after the other. */
export function speakOwn({ say, language = own.language, voice, speed, started, done }) {
  const one = { id: `say-${(count += 1)}`, started, done, sounds: new Set(), begun: false, whole: false };
  line.push(one);
  const failed = () => over(one, false);
  window.meccha.voiceSay({ id: one.id, text: say, language, voice, speed }).then((res) => res && res.error && failed(), failed);
  return one;
}

function over(one, ok) {
  if (!line.includes(one)) return;
  line = line.filter((other) => other !== one);
  one.done(ok);
  begin();
}

/** The first of the line sounds. */
function begin() {
  const one = line[0];
  if (!one) return;
  if (!one.begun && one.sounds.size) {
    one.begun = true;
    one.started();
  }
  if (one.whole && !one.sounds.size) over(one, true);
}

const samplesOf = (text) => {
  const bytes = Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
  const view = new DataView(bytes.buffer);
  return Float32Array.from({ length: bytes.length >> 1 }, (_, i) => view.getInt16(i * 2, true) / 32768);
};

export function takeSound(event) {
  const one = line.find((other) => other.id === event.id);
  if (!one) return;
  if (event.type === 'error') {
    over(one, false);
    return;
  }
  if (event.type === 'said') one.whole = true;
  else {
    const samples = samplesOf(event.samples);
    if (!samples.length) return;
    context = context || new AudioContext();
    const buffer = context.createBuffer(1, samples.length, event.rate);
    buffer.copyToChannel(samples, 0);
    const node = context.createBufferSource();
    node.buffer = buffer;
    node.connect(context.destination);
    const at = Math.max(context.currentTime + 0.03, ends);
    ends = at + buffer.duration;
    one.sounds.add(node);
    node.onended = () => {
      one.sounds.delete(node);
      begin();
    };
    node.start(at);
  }
  begin();
}

export function hushOwn() {
  if (!line.length) return;
  for (const one of line) {
    for (const node of one.sounds) {
      node.onended = null;
      node.stop();
    }
  }
  line = [];
  ends = 0;
  window.meccha.voiceHush().catch(() => {});
}
export const holdOwn = () => context && context.suspend();
export const goOnOwn = () => context && context.state === 'suspended' && context.resume();

export function installOwn() {
  window.meccha.onVoiceSound(takeSound);
  window.meccha.onVoiceProgress((ev) => {
    if (!ev || ev.what !== 'voice' || !own.loading) return;
    if (ev.type === 'progress' && ev.total > 0) own.progress = Math.min(100, Math.round((ev.done * 100) / ev.total));
    changed();
  });
}
