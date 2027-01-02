import { voice, refreshMicrophones, chooseMicrophone, soundGoes, downloadVoiceModel, cancelVoiceDownload, closeVoiceModel } from '../voice.js';
import { shortPath } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { keysEl } from '../ui/keys.js';
import { getAction } from '../actions.js';
import { prefs, setPref } from '../state.js';
import { setSpeed } from '../aloud.js';
import { own, lookUp, setOwn, offerFacts, downloadOwn, cancelOwn, speakOwn, hushOwn } from '../aloud/own.js';
import { SPEEDS, readyVoices, systemVoices, languageOf, voiceFor, chooseVoice, speak, hush } from '../aloud/voices.js';
import { section, row, select, notice, waiting, errorText } from './kit.js';
import { runLine, facts } from './session.js';
import { trouble, words } from './facts.js';

const megabytes = (bytes) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`);

// Whoever started the download: this page or the message box.
const downloading = () => voice.model === 'downloading' || voice.model === 'checking';

const SAMPLES = {
  ar: 'مرحبا، هكذا أقرأ لك.',
  de: 'Hallo, so lese ich dir vor.',
  el: 'Γεια σου, έτσι διαβάζω.',
  en: 'Hello, this is how I read to you.',
  es: 'Hola, así te leo.',
  fr: 'Bonjour, voici comment je vous lis un texte.',
  it: 'Ciao, ecco come leggo per te.',
  ja: 'こんにちは。このように読み上げます。',
  ko: '안녕하세요. 이렇게 읽어 드립니다.',
  nl: 'Hallo, zo lees ik voor.',
  pl: 'Cześć, tak czytam na głos.',
  pt: 'Olá, é assim que eu leio para você.',
  vi: 'Xin chào, tôi đọc cho bạn nghe như thế này.',
  zh: '你好，我就是这样朗读的。',
};

/** Who speaks for Meccha, how fast, and what it sounds like. */
function ownVoice(ctx) {
  const COMPUTER = { value: 'system', label: 'This computer’s own voice', detail: 'Needs no download' };
  const options = () => [...own.voices.map((v) => ({ value: v.name, label: v.name, detail: `${v.woman ? 'Woman' : 'Man'}, ${v.accent}` })), COMPUTER];
  const box = h('div', waiting('Looking for voices'));
  const state = h('div', { role: 'status' });
  const problem = h('div.form-error', { role: 'alert' });
  const save = async (change) => {
    clear(problem);
    const error = await setOwn(change);
    if (error && ctx.alive()) problem.append(icon('circle-alert', 14), h('span', error));
    return !error;
  };
  let playing = null;
  const silent = () => {
    hush();
    hushOwn();
    playing = null;
  };
  const listen = () => {
    silent();
    const [say, speed, end] = [SAMPLES.en, own.speed, { started() {}, done() { playing = null; } }];
    const voice = own.voice === 'system' ? voiceFor('en') : own.voice;
    if (own.voice !== 'system') playing = speakOwn({ say: `Hello, I am ${voice}. This is how I read to you.`, voice, speed, ...end });
    else if (voice) playing = speak({ say, voice, speed, ...end });
  };
  const who = select({ label: 'Who speaks', value: own.voice, options: options(), width: 300, onchange: async (voice) => { if ((await save({ voice })) && !sample.disabled) listen(); } });
  const sample = h('button.btn', { type: 'button', onclick: () => (playing ? silent() : listen()) }, icon('volume-2', 14), 'Listen');
  const speed = select({ label: 'Speed', value: own.speed, options: SPEEDS.map((s) => ({ value: s, label: `${s}×` })), onchange: setSpeed });
  let bar = null;
  const draw = () => {
    if (!ctx.alive() || !own.known) return;
    if (!who.isConnected) {
      clear(box).append(
        row({ id: 'speaker', label: 'Voice', detail: 'It speaks English in voice mode, when it reads to you and in recordings. Every other language is spoken by this computer’s own voice. While it is in use it takes about 300 MB of memory, and gives it back when nothing was said for a while.', control: h('div.set-group', who, sample) }),
        state, problem,
        row({ label: 'Speed', control: speed })
      );
    }
    who.set(own.voice, options());
    speed.set(own.speed);
    const missing = own.voice !== 'system' && !own.downloaded;
    sample.disabled = missing;
    if (own.loading) {
      if (!bar) {
        bar = { fill: h('i'), words: h('span.tnum') };
        bar.el = h('div.progress-block.grow', { role: 'progressbar', 'aria-label': 'Download of the voice', 'aria-valuemin': '0', 'aria-valuemax': '100' }, bar.words, h('div.progress', bar.fill));
        clear(state).append(h('div.state-line', bar.el, h('button.btn.sm', { type: 'button', onclick: cancelOwn }, 'Cancel')));
      }
      const percent = own.progress || 0;
      bar.words.textContent = `Downloading the voice… ${percent}%`;
      bar.fill.style.transform = `scaleX(${percent / 100})`;
      bar.el.setAttribute('aria-valuenow', String(percent));
      return;
    }
    bar = null;
    clear(state);
    if (!missing) return;
    state.append(
      h('div.state-line', icon('download'),
        h('div.grow', h('strong', `${own.voice} sounds like a person and has to be downloaded once.`), h('p.selectable', `${offerFacts()}. Until then this computer’s own voice speaks.`), own.offer.folder ? h('p.selectable', `It is kept in ${shortPath(own.offer.folder)} and works without the internet.`) : null, own.error ? h('p', { role: 'alert' }, own.error) : null),
        h('button.btn.primary', { type: 'button', onclick: downloadOwn }, Number(own.offer.done) ? 'Continue download' : 'Download'))
    );
  };
  ctx.on('own-voice', draw);
  lookUp().then(() => {
    if (ctx.alive() && !own.known) clear(box).append(notice('warn', 'volume-2', 'This version of the program has no voice of its own. This computer’s voice speaks.'));
  });
  return section('Meccha’s voice', box);
}

/** Which voice of this computer reads a language, and what it sounds like. */
function readingAloud(ctx) {
  const box = h('div', waiting('Looking for voices'));
  let playing = null;
  ctx.on('aloud', () => { playing = null; });
  const nameOf = (language) => new Intl.DisplayNames(['en'], { type: 'language' }).of(language);
  readyVoices().then((voices) => {
    if (!ctx.alive()) return;
    if (!voices.length) {
      clear(box).append(notice('warn', 'volume-2', 'This computer has no voice of its own. Add one in the settings of the system, under language or speech.'));
      return;
    }
    const languages = [...new Set(voices.map(languageOf))].filter((l) => SAMPLES[l]).sort((a, b) => nameOf(a).localeCompare(nameOf(b)));
    const home = (navigator.language || 'en').split('-')[0];
    let language = languages.includes(home) ? home : languages.includes('en') ? 'en' : languages[0];
    if (!language) {
      clear(box);
      return;
    }
    const options = () => systemVoices().filter((v) => languageOf(v) === language).map((v) => ({ value: v.voiceURI, label: v.name, detail: v.lang }));
    const current = () => (voiceFor(language) || {}).voiceURI;
    const who = select({ label: 'Voice', value: current(), options: options(), width: 320, onchange: (uri) => { chooseVoice(language, uri); listen(); } });
    const which = select({ label: 'Language', value: language, options: languages.map((l) => ({ value: l, label: nameOf(l) })), onchange: (l) => { language = l; who.set(current(), options()); } });
    const listen = () => {
      hush();
      playing = speak({ say: SAMPLES[language], voice: voiceFor(language), speed: prefs().aloudSpeed || 1, started() {}, done() { playing = null; } });
    };
    const sample = h('button.btn', { type: 'button', onclick: () => (playing ? (hush(), (playing = null)) : listen()) }, icon('volume-2', 14), 'Listen');
    clear(box).append(
      row({ id: 'aloud', label: 'Voice of this computer', detail: 'One for each language that Meccha’s voice does not speak. The language of a text is found by itself.', control: h('div.set-group', which, who, sample) })
    );
  });
  return section('Reading aloud', h('p.set-detail', 'The speaker under a reply reads it to you, and so does the one beside text you have marked. No text leaves this computer. Space or Esc stops.'), box);
}

const HANDS = [
  { value: 'free', label: 'All the time', detail: 'You speak, and it answers when you are done' },
  { value: 'key', label: 'While I hold Space', detail: 'Or the button with the microphone' },
];

function voiceMode() {
  const hands = select({ label: 'It listens', value: prefs().talkHands, options: HANDS, width: 300, onchange: (value) => setPref('talkHands', value) });
  return section('Voice mode', h('p.set-detail', 'A conversation: you speak, Meccha works and answers aloud. The microphone is open only while voice mode is on.'),
    row({ id: 'talk', label: 'It listens', detail: 'Counts from the next time you begin.', control: hands }));
}

export default {
  id: 'voice',
  title: 'Voice',
  icon: 'mic',
  entries: [
    { id: 'speech', label: 'Speech model', words: 'voice dictation download recognition' },
    { id: 'microphone', label: 'Microphone', words: 'voice input headset sound device' },
    { id: 'language', label: 'Spoken language', words: 'voice speech english detect' },
    { id: 'talk', label: 'Voice mode', words: 'talk conversation hands free hold key push to talk' },
    { id: 'speaker', label: 'Meccha’s voice', words: 'who speaks human natural realistic female male everly text to speech download speed fast slow' },
    { id: 'aloud', label: 'Reading aloud', words: 'text to speech voice speaker listen speed fast slow' },
  ],
  build(ctx) {
    const ready = h('div.speech-state', { dataset: { setting: 'speech' } }, waiting('Checking voice'));
    const problem = h('div.form-error', { role: 'alert' });
    const microphone = select({
      label: 'Microphone',
      value: voice.microphone,
      options: microphoneOptions(),
      onchange: async (id) => {
        clear(problem);
        const error = await chooseMicrophone(id);
        if (error) problem.append(icon('circle-alert', 14), h('span', error));
      },
    });
    const muted = h('div');
    const again = h('button.icon-btn', { type: 'button', 'data-tip': 'Look for microphones again', onclick: () => refreshMicrophones() }, icon('refresh-cw'));

    function microphoneOptions() {
      const standard = voice.microphones.find((m) => m.default);
      return [
        { value: '', label: 'System default', detail: standard ? `Now: ${standard.name}` : '' },
        ...voice.microphones.map((m) => ({ value: m.id, label: m.name, detail: m.muted ? 'Muted in the system' : '' })),
        ...(voice.microphone && !voice.microphones.some((m) => m.id === voice.microphone) ? [{ value: voice.microphone, label: 'Not connected', detail: 'The microphone chosen before' }] : []),
      ];
    }
    const drawMicrophones = () => {
      microphone.set(voice.microphone, microphoneOptions());
      microphone.disabled = !voice.microphones.length;
      clear(muted);
      const used = voice.microphones.find((m) => (voice.microphone ? m.id === voice.microphone : m.default));
      if (!voice.microphones.length) muted.append(h('p.set-detail', 'No microphone was found. Connect one, then look again.'));
      else if (!used && voice.microphone) muted.append(notice('warn', 'mic-off', 'The microphone chosen before is not connected. Connect it, or choose another.'));
      else if (used && used.muted) muted.append(notice('warn', 'mic-off', `${used.name} is muted in the system’s sound settings.`));
    };

    let bar = null;
    const drawProgress = () => {
      if (!bar) {
        bar = { fill: h('i'), words: h('span.tnum') };
        const cancel = h('button.btn.sm', { type: 'button', onclick: () => { cancel.disabled = true; cancelVoiceDownload(); } }, 'Cancel');
        clear(ready).append(h('div.state-line', h('div.progress-block.grow', { role: 'progressbar', 'aria-label': 'Download of the speech model', 'aria-valuemin': '0', 'aria-valuemax': '100' }, bar.words, h('div.progress', bar.fill)), cancel));
      }
      const percent = voice.progress || 0;
      bar.words.textContent = voice.text || 'Downloading the speech model…';
      bar.fill.style.transform = `scaleX(${percent / 100})`;
      ready.querySelector('.progress-block').setAttribute('aria-valuenow', String(percent));
    };

    async function check() {
      let status;
      try {
        status = await window.meccha.voiceStatus();
      } catch (err) {
        status = { state: 'unavailable', error: { message: errorText(err) } };
      }
      if (!ctx.alive() || downloading()) return;
      voice.server = (status && status.server) || '';
      bar = null;
      clear(ready);
      if (status && status.ready) {
        ready.append(h('div.state-line.ok', icon('circle-check'), h('div.grow', h('strong', 'Voice is ready.'), h('p', soundGoes()))));
      } else if (status && status.state === 'needs_model') {
        const offer = status.offer || {};
        const facts = [offer.name ? `${offer.name}${offer.credit ? ` by ${offer.credit}` : ''}` : '', offer.bytes ? megabytes(offer.bytes) : '', offer.host ? `from ${offer.host}` : ''].filter(Boolean).join(', ');
        ready.append(
          h('div.state-line', icon('download'),
            h('div.grow', h('strong', 'Voice needs a speech model once.'), facts ? h('p.selectable', facts) : null, h('p.selectable', offer.folder ? `It is kept in ${shortPath(offer.folder)}, and voice then works without the internet.` : 'Voice then works without the internet.')),
            h('button.btn.primary', { type: 'button', onclick: () => download(offer) }, Number(offer.done) ? 'Continue download' : 'Download'))
        );
      } else {
        const error = (status && status.error) || {};
        ready.append(notice('warn', 'mic-off', [h('strong', typeof error === 'string' ? error : error.message || 'Voice does not work on this computer.'), error.fix ? h('p', error.fix) : null], h('button.btn.sm', { type: 'button', onclick: () => { clear(ready).append(waiting('Checking voice')); check(); } }, 'Check again')));
      }
    }

    async function download(offer) {
      voice.offer = offer;
      await downloadVoiceModel();
      const failed = voice.model === 'failed' && voice.modelError;
      if (!ctx.alive()) return; // the message box says how it ended
      closeVoiceModel();
      await check();
      if (failed && ctx.alive()) ready.append(h('div.form-error', { role: 'alert' }, icon('circle-alert', 14), h('span', [failed.message, failed.fix].filter(Boolean).join(' '))));
    }

    ctx.on('voice', () => {
      drawMicrophones();
      if (downloading()) drawProgress();
      else if (bar) {
        bar = null;
        clear(ready).append(waiting('Checking voice'));
        check();
      }
    });
    // The program names the languages; an older one asks which, step by step.
    const said = h('div', { role: 'status' });
    const speak = async (line) => {
      language.disabled = true;
      const res = await runLine(line);
      language.disabled = false;
      if (ctx.alive()) clear(said);
      return ctx.alive() ? res : null;
    };
    const setLanguage = async (one) => {
      const res = await speak(one.actions[0].line);
      if (res && res.ok) language.textContent = one.name;
      else if (res) said.append(trouble(res, 'The language was not changed.'));
      if (res) language.focus();
    };
    const language = h('button.btn', { type: 'button', 'aria-label': 'Choose the spoken language', onclick: async () => {
      const res = await speak('/voice settings');
      if (!res) return;
      const known = res.ok && facts(res, 'voice');
      if (known) showMenu(language, known.languages.map((one) => ({ label: one.name, checked: !!one.current, run: () => setLanguage(one) })), { align: 'end', width: 260 });
      else said.append(res.ok ? words(res) || '' : trouble(res, 'The language could not be chosen.'));
    } }, 'Choose');
    drawMicrophones();
    refreshMicrophones();
    if (downloading()) drawProgress();
    else check();

    const keys = [['Start and stop speaking', 'composer.voice'], ['Voice mode', 'talk.start'], ['Read aloud what is marked, or the last answer', 'aloud.read']].map(([label, id]) => [label, (getAction(id) || {}).keys]).filter(([, k]) => k);
    return [
      h('p.set-lead', 'Say a message instead of typing it. Your words land in the message box, and nothing is sent until you send it.'),
      section('Speech', ready, row({ id: 'microphone', label: 'Microphone', control: h('div.set-group', again, microphone) }), muted, problem,
        row({ id: 'language', label: 'Spoken language', detail: 'Meccha hears by itself which language you speak. Choose one when it gets that wrong.', control: language }), said),
      ownVoice(ctx),
      voiceMode(),
      readingAloud(ctx),
      keys.length ? section('Shortcuts', keys.map(([label, k]) => row({ label, control: keysEl(k) }))) : null,
    ];
  },
};
