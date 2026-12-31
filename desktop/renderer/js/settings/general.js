import { state, setPref } from '../state.js';
import { runAction } from '../actions.js';
import { h } from '../ui/dom.js';
import { keyParts, IS_MAC } from '../ui/keys.js';
import { section, row, segmented, switchRow, errorText } from './kit.js';

const written = (keys) => keyParts(keys).join(IS_MAC ? '' : '+');

export default {
  id: 'general',
  title: 'General',
  icon: 'settings-2',
  entries: [
    { id: 'sendKey', label: 'Send messages with', words: 'enter return ctrl key new line' },
    { id: 'notifications', label: 'Tell me when a reply is ready', words: 'notification alert done finished' },
    { id: 'notifyTest', label: 'Try a notification', words: 'test notify alert' },
    { id: 'showThinking', label: 'Show thinking', words: 'reasoning thoughts' },
    { id: 'openThoughts', label: 'Show thoughts open', words: 'reasoning thinking chain' },
    { id: 'setup', label: 'First steps', words: 'setup onboarding welcome again start' },
  ],
  build({ close }) {
    const newLine = () => (state.prefs.sendKey === 'enter' ? `${written('shift+enter')} starts a new line.` : 'Enter starts a new line.');
    const sendKey = segmented({
      label: 'Send messages with',
      value: state.prefs.sendKey,
      options: [{ value: 'enter', label: written('enter') }, { value: 'mod+enter', label: written('mod+enter') }],
      onchange: (value) => { setPref('sendKey', value); hint.textContent = newLine(); },
    });
    const hint = h('span', newLine());
    const tried = h('span', { role: 'status' }, 'Shows one now, as your system shows them.');
    const tryOne = h('button.btn', { type: 'button', onclick: async () => {
      const res = await window.meccha.notify({ title: 'Meccha', body: 'This is how Meccha tells you that something is ready or needs you.', test: true }).catch((err) => ({ ok: false, error: errorText(err) }));
      tried.textContent = res.ok === false ? res.error : 'Sent. If you saw nothing, allow notifications of Meccha in your system’s settings.';
    } }, 'Send a test');
    return [
      section('Messages',
        row({ id: 'sendKey', label: 'Send messages with', detail: hint, control: sendKey }),
        switchRow({ id: 'showThinking', label: 'Show thinking', detail: 'What the model considers before it answers, folded away above the reply.', checked: state.prefs.showThinking, onchange: (on) => setPref('showThinking', on) }),
        switchRow({ id: 'openThoughts', label: 'Show thoughts open', detail: 'What it thinks can be read as it thinks it, without a click. Also for helpers.', checked: state.prefs.openThoughts, onchange: (on) => { if (on) setPref('showThinking', true); setPref('openThoughts', on); } })
      ),
      section('Notifications',
        switchRow({ id: 'notifications', label: 'Tell me when a reply is ready', detail: 'Only while another window is in front.', checked: state.prefs.notifications, onchange: (on) => setPref('notifications', on) }),
        row({ id: 'notifyTest', label: 'Try a notification', detail: tried, control: tryOne })
      ),
      section('Setup',
        row({ id: 'setup', label: 'First steps', detail: 'The welcome, the folder and the permissions once more. Your chats stay as they are.', control: h('button.btn', { type: 'button', onclick: () => { close(); runAction('setup.open'); } }, 'Show again') })
      ),
    ];
  },
};
