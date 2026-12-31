// The voices of the system. They speak on this computer: one that sends the
// text away to be spoken is not offered.
import { prefs, persist } from '../state.js';
import { emit } from '../bus.js';

export const SPEEDS = [0.8, 1, 1.2, 1.4, 1.7, 2];

const code = (voice) => String(voice.lang || '').replace('_', '-').toLowerCase();
export const languageOf = (voice) => code(voice).split('-')[0];

const synth = () => (typeof speechSynthesis === 'undefined' ? null : speechSynthesis);
export const systemVoices = () => (synth() ? synth().getVoices().filter((v) => v.localService) : []);

/** The voices, once the system has told them. */
export async function readyVoices(patience = 1500) {
  if (!synth() || systemVoices().length) return systemVoices();
  await new Promise((done) => {
    synth().addEventListener('voiceschanged', done, { once: true });
    setTimeout(done, patience);
  });
  return systemVoices();
}

/** The person's choice for a language, else the best guess; null when there is none. */
export function voiceFor(language, voices = systemVoices(), chosen = prefs().aloudVoices || {}, home = navigator.language || '') {
  const those = voices.filter((v) => languageOf(v) === language);
  const mark = (v) => (v.voiceURI === chosen[language] ? 8 : 0) + (/natural|premium|enhanced|neural/i.test(v.name) ? 4 : 0) + (code(v) === home.toLowerCase() ? 2 : 0) + (v.default ? 1 : 0);
  return those.sort((a, b) => mark(b) - mark(a))[0] || null;
}

export function chooseVoice(language, uri) {
  prefs().aloudVoices = { ...prefs().aloudVoices, [language]: uri };
  persist();
  emit('prefs', { key: 'aloudVoices', value: prefs().aloudVoices });
}

/** One sentence. Ends with done(true), or done(false) when it could not be said. */
export function speak({ say, voice, speed, started, done }) {
  const one = new SpeechSynthesisUtterance(say);
  one.voice = voice;
  one.lang = voice.lang;
  one.rate = speed;
  one.onstart = started;
  one.onend = () => done(true);
  one.onerror = (ev) => done(ev.error === 'interrupted' || ev.error === 'canceled');
  synth().speak(one);
  return one; // kept by the caller: Chromium forgets one that nobody holds, and its end with it
}

export const hush = () => synth() && synth().cancel();
export const hold = () => synth() && synth().pause();
export const goOn = () => synth() && synth().resume();
