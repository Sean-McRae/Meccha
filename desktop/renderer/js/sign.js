// The strip above other programs while voice mode is on (main/sign.js): the
// fox, what is going on in words, how loud it is, and the buttons.
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { talkingFox } from './fox.js';
import { createWave } from './composer/wave.js';

const act = (word) => () => window.sign.act(word);
const button = (name, label, word) => h('button.icon-btn', { type: 'button', 'aria-label': label, title: label, onclick: act(word) }, icon(name));

/** Listens for as long as it is held. */
function holdButton() {
  const el = button('mic', 'Hold to talk', 'release');
  el.onclick = null;
  el.addEventListener('pointerdown', (ev) => {
    el.setPointerCapture(ev.pointerId);
    act('press')();
  });
  for (const end of ['pointerup', 'pointercancel']) el.addEventListener(end, act('release'));
  return el;
}

const fox = talkingFox(52);
const wave = createWave();
const title = h('strong');
const words = h('span.sign-words.truncate', { dir: 'auto' });
const buttons = h('div.sign-buttons');
let does = '';
let made = '';

$('sign').append(h('button.sign-fox', { type: 'button', 'aria-label': 'Show Meccha', title: 'Show Meccha', onclick: act('show') }, fox.el), h('div.sign-text', h('span', { role: 'status' }, title), words), wave.el, buttons);

window.sign.onShows((now) => {
  const root = document.documentElement;
  const theme = now.dark ? 'dark' : 'light';
  if (root.dataset.theme !== theme) {
    root.dataset.theme = theme;
    wave.repaint();
  }
  root.dataset.motion = now.calm ? 'reduced' : 'full';
  if (now.state !== does) {
    does = now.state;
    fox.does(does);
    wave.run(true);
  }
  title.textContent = now.title;
  words.textContent = now.words;
  wave.speaking(does === 'hear');
  if (now.levels.length) wave.loud(now.levels);
  fox.loud(does === 'speak' ? now.voice : Math.max(0, ...now.levels));
  const want = `${now.holds || now.muted} ${now.holds} ${now.speaks}`;
  if (want === made) return;
  made = want;
  buttons.replaceChildren(
    ...(now.speaks ? [button('volume-x', 'Be quiet', 'hush')] : []),
    now.holds ? holdButton() : now.muted ? button('mic-off', 'Turn the microphone on', 'unmute') : button('mic', 'Mute', 'mute'),
    button('x', 'End voice mode', 'stop'),
  );
});
