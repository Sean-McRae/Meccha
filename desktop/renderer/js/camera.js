// The person's camera: a button and a sign. Only their own click opens it, no
// word that was heard and nothing the model asks for (docs/LIVE.md,
// `camera`). The program opens it, never this page.
import { state, currentChat } from './state.js';
import { emit, on } from './bus.js';
import { setCamera } from './chat/engine.js';
import { h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { watchingOf } from './activity.js';
import { toast } from './ui/toast.js';

const cameraOf = (chat) => (chat && chat.live && chat.live.camera) || null;

async function turn(chatId, open) {
  if (open) emit('camera-click', chatId);
  const res = await setCamera(chatId, open);
  if (res && res.error) toast(res.error, { tone: 'error' });
}

/** The button for the chat that `chatOf` names. An older program has no camera: then it is not there. */
export function cameraButton(chatOf) {
  const words = h('span');
  const button = h('button.btn.quiet.camera-btn.hidden', { type: 'button', onclick: () => turn(chatOf().id, !cameraOf(chatOf()).on) }, icon('camera'), words);
  return {
    button,
    draw() {
      const now = cameraOf(chatOf());
      button.classList.toggle('hidden', !now);
      if (!now) return;
      const says = now.on ? 'Close the camera' : 'Open the camera';
      if (words.textContent !== says) words.textContent = says;
      button.setAttribute('aria-pressed', String(now.on));
      // They asked by voice: here is what they have to click.
      button.classList.toggle('primary', now.asked && !now.on);
      button.classList.toggle('quiet', !now.asked || now.on);
    },
  };
}

/** What the sign says beside "Your camera is open". */
const openWords = (chat) => (watchingOf(chat, true) || {}).what || '';

/** The sign in the large view of voice mode. */
export function cameraSign(chatOf) {
  const what = h('span');
  const el = h('p.camera-sign.hidden', { role: 'status' }, icon('camera', 16), h('strong', 'Your camera is open'), what);
  return {
    el,
    draw() {
      const now = cameraOf(chatOf());
      el.classList.toggle('hidden', !now || !now.on);
      const more = now && now.on ? openWords(chatOf()) : '';
      if (what.textContent !== more) what.textContent = more;
    },
  };
}

/** The chat whose camera is open, whichever is on the screen, else the one here that waits for the click. */
export function cameraChat() {
  const open = Object.values(state.chats).find((chat) => (cameraOf(chat) || {}).on);
  if (open) return open;
  const here = currentChat();
  return (cameraOf(here) || {}).asked ? here : null;
}

/** Above the message box in every chat, as long as the camera is open or a click is waited for. */
export function createCameraLine() {
  const title = h('strong', { role: 'status' });
  const what = h('span.control-what', { dir: 'auto' });
  let chat = null;
  const { button, draw: drawButton } = cameraButton(() => chat);
  button.classList.add('sm');
  const el = h('div.control-line.camera-line.hidden', { role: 'group', 'aria-label': 'Your camera' }, h('span.control-mark', icon('camera', 16)), h('span.grow', title, what), button);
  const draw = () => {
    chat = cameraChat();
    el.classList.toggle('hidden', !chat);
    if (!chat) return;
    drawButton();
    const { on: open } = cameraOf(chat);
    const says = open ? 'Your camera is open' : 'Meccha may look once you open the camera';
    const more = !open ? '' : [openWords(chat), chat !== currentChat() && chat.title].filter(Boolean).join(' · ');
    if (title.textContent !== says) title.textContent = says;
    if (what.textContent !== more) what.textContent = more;
  };
  for (const name of ['live', 'chat']) on(name, draw);
  draw();
  return { el };
}
