import { voice, refreshMicrophones, chooseMicrophone, soundGoes, downloadVoiceModel, cancelVoiceDownload, closeVoiceModel } from '../voice.js';
import { shortPath } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { showMenu } from '../ui/menu.js';
import { keysEl } from '../ui/keys.js';
import { getAction } from '../actions.js';
import { section, row, select, notice, waiting, errorText } from './kit.js';
import { runLine, facts } from './session.js';
import { trouble, words } from './facts.js';

const megabytes = (bytes) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`);

// Whoever started the download: this page or the message box.
const downloading = () => voice.model === 'downloading' || voice.model === 'checking';

export default {
  id: 'voice',
  title: 'Voice',
  icon: 'mic',
  entries: [
    { id: 'speech', label: 'Speech model', words: 'voice dictation download recognition' },
    { id: 'microphone', label: 'Microphone', words: 'voice input headset sound device' },
    { id: 'language', label: 'Spoken language', words: 'voice speech english detect' },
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

    const dictate = getAction('composer.voice');
    return [
      h('p.set-lead', 'Say a message instead of typing it. Your words land in the message box, and nothing is sent until you send it.'),
      section('Speech', ready, row({ id: 'microphone', label: 'Microphone', control: h('div.set-group', again, microphone) }), muted, problem,
        row({ id: 'language', label: 'Spoken language', detail: 'Meccha hears by itself which language you speak. Choose one when it gets that wrong.', control: language }), said),
      dictate && dictate.keys ? section('Shortcut', row({ label: 'Start and stop speaking', control: keysEl(dictate.keys) })) : null,
    ];
  },
};
