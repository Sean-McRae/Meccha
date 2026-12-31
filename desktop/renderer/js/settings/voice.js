import { emit } from '../bus.js';
import { voice, refreshMicrophones, chooseMicrophone, downloadVoiceModel } from '../voice.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { keysEl } from '../ui/keys.js';
import { getAction } from '../actions.js';
import { section, row, select, notice, waiting, errorText } from './kit.js';

const megabytes = (bytes) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`);

// Said by voice.js, whoever started the download: this page or the message box.
const downloading = () => voice.tone !== 'error' && /^(Downloading|Checking the speech model)/.test(voice.text);

export default {
  id: 'voice',
  title: 'Voice',
  icon: 'mic',
  entries: [
    { id: 'speech', label: 'Speech model', words: 'voice dictation download recognition' },
    { id: 'microphone', label: 'Microphone', words: 'voice input headset sound device' },
  ],
  build(ctx) {
    const ready = h('div.voice-state', { dataset: { setting: 'speech' } }, waiting('Checking voice'));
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
        clear(ready).append(h('div.progress-block', { role: 'progressbar', 'aria-label': 'Download of the speech model', 'aria-valuemin': '0', 'aria-valuemax': '100' }, bar.words, h('div.progress', bar.fill)));
      }
      const percent = voice.progress || 0;
      bar.words.textContent = voice.text || 'Downloading the speech model…';
      bar.fill.style.transform = `scaleX(${percent / 100})`;
      ready.firstChild.setAttribute('aria-valuenow', String(percent));
    };

    async function check() {
      let status;
      try {
        status = await window.meccha.voiceStatus();
      } catch (err) {
        status = { state: 'unavailable', error: { message: errorText(err) } };
      }
      if (!ctx.alive() || downloading()) return;
      bar = null;
      clear(ready);
      if (status && status.ready) {
        ready.append(h('div.state-line.ok', icon('circle-check'), h('div', h('strong', 'Voice is ready.'), h('p', 'Speech becomes text on this computer. No sound leaves it.'))));
      } else if (status && status.state === 'needs_model') {
        const offer = status.offer || {};
        ready.append(
          h('div.state-line', icon('download'), h('div.grow', h('strong', 'Voice needs a speech model once.'), h('p', [offer.name, offer.bytes ? megabytes(offer.bytes) : '', offer.host ? `from ${offer.host}` : ''].filter(Boolean).join(', '), '. It then works without the internet.')), h('button.btn.primary', { type: 'button', onclick: () => download(offer) }, 'Download'))
        );
      } else {
        const error = (status && status.error) || {};
        ready.append(notice('', 'mic-off', [h('strong', typeof error === 'string' ? error : error.message || 'Voice does not work on this computer.'), error.fix ? h('p', error.fix) : null], h('button.btn.sm', { type: 'button', onclick: () => { clear(ready).append(waiting('Checking voice')); check(); } }, 'Check again')));
      }
    }

    async function download(offer) {
      const ok = await downloadVoiceModel(offer); // asks first
      const failed = !ok && voice.tone === 'error' ? voice.text : '';
      // Done or failed, it is said here and need not stay at the message box.
      Object.assign(voice, { text: '', tone: '', progress: null });
      emit('voice', voice);
      if (!ctx.alive()) return;
      await check();
      if (failed) ready.append(h('div.form-error', { role: 'alert' }, icon('circle-alert', 14), h('span', failed)));
      refreshMicrophones();
    }

    ctx.on('voice', () => {
      drawMicrophones();
      if (downloading()) drawProgress();
      else if (bar) {
        bar = null;
        check();
      }
    });
    drawMicrophones();
    refreshMicrophones();
    if (downloading()) drawProgress();
    else check();

    const dictate = getAction('composer.voice');
    return [
      h('p.set-lead', 'Say a message instead of typing it. Your words land in the message box, and nothing is sent until you send it.'),
      section('Speech', ready),
      section('', row({ id: 'microphone', label: 'Microphone', control: h('div.set-group', again, microphone) }), muted, problem),
      dictate && dictate.keys ? section('Shortcut', row({ label: 'Start and stop dictating', control: keysEl(dictate.keys) })) : null,
    ];
  },
};
