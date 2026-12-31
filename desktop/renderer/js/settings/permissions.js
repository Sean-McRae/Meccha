import { state, appInfo, PERMISSION_MODES, setPermissionMode } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { section, choices, notice } from './kit.js';

// What each mode really lets happen, as the CLI does it.
const HONEST = {
  default: 'Reads freely. Every edit, and every command that changes something, needs your yes.',
  acceptEdits: 'Creates and changes files in this folder without asking. Commands that change something, and files elsewhere, need your yes.',
  sandbox: 'Changes files like Accept edits, and runs commands without asking. The operating system holds them back: they can write only in this folder and have no network.',
  plan: 'Reads and thinks, then tells you what it would do. It changes nothing.',
  dontAsk: 'Reads freely. Whatever would need your yes is refused, and Meccha works around it.',
  bypassPermissions: 'Changes any file and runs any command without asking. Mistakes happen before you see them.',
};

export default {
  id: 'permissions',
  title: 'Permissions',
  icon: 'shield-check',
  entries: PERMISSION_MODES.map((m) => ({ id: m.value, label: m.label, words: `permission mode ask allow approve safe ${m.detail}` })),
  build(ctx) {
    const note = h('div');
    const draw = () => {
      clear(note);
      if (state.permissionMode === 'bypassPermissions') {
        note.append(notice('warn', 'triangle-alert', 'Full access is on. Use it in folders you can restore, and with tasks you trust the model with. A few commands are still refused, such as wiping a disk or your home folder, and whatever your own rules forbid.'));
      } else if (state.permissionMode === 'sandbox' && (appInfo.platform === 'win32' || appInfo.sandbox === false)) {
        note.append(notice('warn', 'triangle-alert', `There is no sandbox on ${appInfo.platform === 'win32' ? 'Windows' : 'this system'}. Here this works like Accept edits: files in the folder are changed without asking, and commands that change something need your yes.`));
      }
    };
    const list = choices({
      label: 'Permissions for new messages',
      value: state.permissionMode,
      options: PERMISSION_MODES.map((m) => ({ ...m, detail: HONEST[m.value] || m.detail })),
      onchange: (mode) => setPermissionMode(mode),
    });
    ctx.on('mode', (mode) => {
      const input = [...list.querySelectorAll('input')].find((i) => i.value === mode);
      if (input) input.checked = true;
      draw();
    });
    draw();
    return [
      h('p.set-lead', 'How much Meccha may do on its own, in this chat and in new ones.'),
      list,
      note,
      section('How asking works',
        h('p.set-text', 'Meccha stops and asks above the message box: what it wants to do, and the whole of it. It goes on when you have answered, in every chat on its own.'),
        h('p.set-text', 'The button “Yes, and don’t ask again” says what it covers. A message you write is never taken for an answer.')
      ),
    ];
  },
};
