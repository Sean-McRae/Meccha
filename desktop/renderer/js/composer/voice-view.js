// How voice looks in the message box: the microphone button with its menu,
// the listening row, the card for the speech model, and what went wrong.
import { voice, startVoice, stopVoice, cancelVoice, chooseMicrophone, soundGoes, refreshMicrophones, dismissVoiceProblem, downloadVoiceModel, cancelVoiceDownload, closeVoiceModel } from '../voice.js';
import { shortPath } from '../state.js';
import { on } from '../bus.js';
import { h, clear } from '../ui/dom.js';
import { workingFox } from '../fox.js';
import { icon } from '../ui/icon.js';
import { showMenu, closeMenu } from '../ui/menu.js';
import { toast } from '../ui/toast.js';
import { createWave } from './wave.js';
import { clock, megabytes, timeLeft } from './words.js';

const PHASES = { preparing: 'Opening the microphone', listening: 'Listening', speech: 'Listening', finishing: 'Finishing' };

// ── The microphone button and its menu ───────────────────────────────────

export function createMic(done) {
  const button = h('button.icon-btn', { type: 'button', id: 'mic', onclick: () => startVoice() });
  const more = h('button.mic-more', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', dataset: { tip: 'Choose a microphone', tipSide: 'top' } }, icon('chevron-down', 12));
  const el = h('div.mic', button, more);
  let menu = null;

  const items = () => {
    const list = voice.microphones;
    const usual = list.find((m) => m.default);
    const pick = (id) => async () => {
      const error = await chooseMicrophone(id);
      if (error) toast(error, { tone: 'error' });
      done();
    };
    return [
      { heading: 'Microphone' },
      { label: 'System default', detail: usual ? usual.name : 'None found', checked: !voice.microphone, run: pick('') },
      ...list.map((m) => ({ label: m.name, detail: m.muted ? 'Muted in the system' : '', icon: m.muted ? 'mic-off' : null, checked: voice.microphone === m.id, run: pick(m.id) })),
    ];
  };
  const show = () => {
    menu = showMenu(more, items(), { side: 'top', align: 'end', width: 270 });
    return menu;
  };
  const open = async () => {
    if (voice.active) return;
    const before = JSON.stringify(voice.microphones);
    const mine = show();
    if (!mine) return;
    // One may have been plugged in since: ask again, and redraw if so.
    await refreshMicrophones();
    if (mine !== menu || !document.contains(mine) || JSON.stringify(voice.microphones) === before) return;
    closeMenu();
    show().style.animation = 'none';
  };
  more.addEventListener('click', open);
  el.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    open();
  });

  const draw = () => {
    button.replaceChildren(icon('mic'));
    Object.assign(button.dataset, { tip: 'Speak instead of typing', tipSide: 'top', keys: 'mod+shift+m' });
    more.classList.toggle('hidden', !voice.microphones.length);
  };
  let drawn = '';
  on('voice', () => {
    const now = `${voice.active}${voice.microphones.length}`;
    if (now === drawn) return;
    drawn = now;
    draw();
  });
  draw();
  return { el, open };
}

// ── The row that takes the place of the controls while it listens ────────

export function createListening() {
  const wave = createWave();
  const fox = workingFox(24);
  const time = h('span.tnum.voice-time');
  const label = h('span.voice-label', { role: 'status' });
  const finish = h('button.btn.primary.voice-finish', { type: 'button', onclick: () => stopVoice() });
  const cancel = h('button.icon-btn', { type: 'button', dataset: { tip: 'Cancel, and leave the text as it was', keys: 'escape', tipSide: 'top' }, onclick: () => cancelVoice() }, icon('x'));
  const el = h('div.composer-voice.hidden', { role: 'group', 'aria-label': 'Voice input' }, cancel, h('span.voice-fox', fox.el), wave.el, h('div.voice-state', label, time), finish);
  let on_ = false;
  let phase = '';
  let length = 0;
  let timer = null;

  const tick = () => {
    const now = voice.since ? clock(Date.now() - voice.since) : '';
    if (time.textContent !== now) time.textContent = now;
  };
  const draw = () => {
    if (voice.active !== on_) {
      on_ = voice.active;
      if (on_) fox.does('listen');
      el.classList.toggle('hidden', !on_);
      clearInterval(timer);
      phase = '';
      length = 0;
      if (on_) {
        wave.reset();
        timer = setInterval(tick, 250);
        tick();
      } else wave.run(false);
    }
    if (!on_) return;
    const now = voice.stopping ? 'finishing' : voice.phase;
    if (now !== phase) {
      // Speech and silence take turns all the time: a screen reader hears the
      // label only when it says something else.
      const words = PHASES[now] || 'Listening';
      if (label.textContent !== words) label.textContent = words;
      if (!phase || (now === 'finishing') !== finish.disabled) {
        finish.disabled = now === 'finishing';
        finish.replaceChildren(now === 'finishing' ? h('span.spin', icon('loader-circle')) : icon('check'), h('span', 'Finish'));
      }
      phase = now;
      if (now === 'finishing') clearInterval(timer);
      wave.speaking(now === 'speech');
      wave.run(now === 'listening' || now === 'speech');
    }
    wave.fromWords(!voice.levels);
    const words = String(voice.live || '').length;
    if (words !== length) {
      wave.heard(words - length);
      length = words;
    }
  };
  on('voice', draw);
  on('voice-levels', (levels) => on_ && wave.loud(levels));
  on('theme', () => on_ && wave.repaint());
  return { el };
}

// ── Above the box: the speech model, and what went wrong ─────────────────

export function createVoiceCard(done) {
  const el = h('div.voice-cards');
  let drawn = '';
  let live = null; // the nodes that change while it downloads

  const card = (mark, title, body, buttons, tone = '') =>
    h('div.voice-card', { class: tone, role: 'group', 'aria-label': title }, h('div.voice-card-mark', mark), h('div.voice-card-text', h('strong', title), body), buttons ? h('div.voice-card-actions', buttons) : null);
  const start = () => {
    done();
    startVoice();
  };
  const close = () => {
    closeVoiceModel();
    done();
  };
  const download = () => {
    done();
    downloadVoiceModel();
  };

  const model = () => {
    const offer = voice.offer || {};
    if (voice.model === 'offer') {
      const kept = Number(offer.done) || 0;
      const facts = [
        offer.name ? `${offer.name}${offer.credit ? ` by ${offer.credit}` : ''}` : '',
        offer.bytes ? megabytes(offer.bytes) : '',
        offer.host ? `from ${offer.host}` : '',
      ].filter(Boolean);
      return card(
        icon('mic'),
        'Voice needs a speech model',
        [
          h('p', soundGoes()),
          h('p.selectable', facts.join(', ')),
          offer.folder ? h('p.selectable', `Kept in ${shortPath(offer.folder)}`) : null,
        ],
        [
          h('button.btn.sm.quiet', { type: 'button', onclick: close }, 'Not now'),
          h('button.btn.sm.primary', { type: 'button', onclick: download }, kept ? 'Continue download' : 'Download'),
        ]
      );
    }
    if (voice.model === 'downloading' || voice.model === 'checking') {
      live = { bar: h('div.voice-bar-fill'), facts: h('span.tnum'), track: null };
      live.track = h('div.voice-bar', { role: 'progressbar', 'aria-label': 'Download of the speech model', 'aria-valuemin': '0', 'aria-valuemax': '100' }, live.bar);
      return card(icon('download'), voice.model === 'checking' ? 'Checking the speech model' : 'Downloading the speech model', [live.track, h('p', live.facts)], h('button.btn.sm.quiet', { type: 'button', onclick: () => { cancelVoiceDownload(); done(); } }, 'Cancel'));
    }
    if (voice.model === 'failed') {
      const e = voice.modelError || {};
      return card(
        icon('circle-alert'),
        'The speech model was not downloaded',
        [h('p.selectable', e.message), e.fix ? h('p.selectable', e.fix) : null],
        [h('button.btn.sm.quiet', { type: 'button', onclick: close }, 'Close'), h('button.btn.sm', { type: 'button', onclick: download }, 'Try again')],
        'danger'
      );
    }
    if (voice.model === 'ready') {
      return card(icon('circle-check'), 'Voice is ready', h('p', 'Speak, and your words appear in the message box.'), [
        h('button.btn.sm.quiet', { type: 'button', onclick: close }, 'Later'),
        h('button.btn.sm.primary', { type: 'button', onclick: start }, 'Start talking'),
      ], 'ok');
    }
    return null;
  };

  const progress = () => {
    if (!live) return;
    const d = voice.download;
    const checking = voice.model === 'checking';
    const share = checking ? 1 : d && d.total ? d.done / d.total : 0;
    live.bar.style.transform = `scaleX(${share.toFixed(4)})`;
    live.track.setAttribute('aria-valuenow', String(Math.round(share * 100)));
    live.facts.textContent = checking
      ? 'Almost done.'
      : d && d.total
        ? [`${Math.floor(d.done / 1e6)} of ${megabytes(d.total)}`, timeLeft({ ...d, ms: Date.now() - d.startedAt })].filter(Boolean).join(', ')
        : 'You can go on working meanwhile.';
  };

  const problem = () => {
    const p = voice.problem;
    if (!p) return null;
    return h(
      'div.notice.voice-problem',
      { class: p.tone === 'error' ? 'danger' : 'warn', role: 'alert' },
      icon(p.tone === 'error' ? 'circle-alert' : 'mic-off'),
      h('span.grow.selectable', h('span', p.message), p.fix ? ` ${p.fix}` : ''),
      p.microphone && voice.microphones.length > 1 ? h('button.btn.sm', { type: 'button', onclick: () => done('microphone') }, 'Choose microphone') : null,
      p.tone === 'error' ? h('button.btn.sm', { type: 'button', onclick: start }, 'Try again') : null,
      h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'Dismiss' }, onclick: () => { dismissVoiceProblem(); done(); } }, icon('x', 14))
    );
  };

  const draw = () => {
    const now = JSON.stringify([voice.model, voice.problem, voice.microphones.length > 1, voice.active && voice.notice]);
    if (now !== drawn) {
      drawn = now;
      live = null;
      clear(el);
      const notice = voice.active && voice.notice ? h('div.notice.warn', { role: 'status' }, icon('mic-off'), h('span.grow', voice.notice)) : null;
      for (const node of [model(), problem(), notice]) if (node) el.append(node);
    }
    progress();
  };
  on('voice', draw);
  draw();
  return { el };
}
