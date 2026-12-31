import { state, appInfo, PERMISSION_MODES, setPermissionMode } from '../state.js';
import { runAction } from '../actions.js';
import { h, clear } from '../ui/dom.js';
import { section, row, choices, notice } from './kit.js';
import { fold } from './facts.js';
import { configSections, configPlace, configControl } from './config.js';

// What each mode really lets happen, as the CLI does it.
const HONEST = {
  default: 'Reads freely. Every edit, and every command that changes something, needs your yes.',
  acceptEdits: 'Creates and changes files in this folder without asking. Commands that change something, and files elsewhere, need your yes.',
  sandbox: 'Changes files like Accept edits, and runs commands without asking. The operating system holds them back: they can write only in this folder and have no network.',
  plan: 'Reads and thinks, then tells you what it would do. It changes nothing.',
  dontAsk: 'Reads freely. Whatever would need your yes is refused, and Meccha works around it.',
  bypassPermissions: 'Changes any file and runs any command without asking. It covers your programs and the browser too: there Meccha sends, buys and deletes without asking. Mistakes happen before you see them.',
};

export default {
  id: 'permissions',
  title: 'Permissions',
  icon: 'shield-check',
  entries: [
    ...PERMISSION_MODES.map((m) => ({ id: m.value, label: m.label, words: `permission mode ask allow approve safe ${m.value === 'bypassPermissions' ? 'bypass permissions autonomy autonomous unattended never ask computer' : ''} ${m.detail}` })),
    { id: 'hold-back', label: 'Hold commands back', words: 'sandbox read only write here network folder safe' },
  ],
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
      section('In every mode', fold({ id: 'hold-back', title: 'Hold commands back', detail: 'Whatever is chosen above, the operating system can keep commands in this folder.', load: (body) => body.append(...configPlace(ctx, (settings, put) => {
        const sandbox = configSections(settings).flatMap((s) => s.rows).find((one) => one.name === 'sandbox');
        if (!sandbox) return h('p.set-text', 'This version of the Meccha program does not have this setting.');
        return row({ label: 'Commands are held back', detail: sandbox.from === 'this folder' ? 'Set by this folder.' : 'With “Write here only” they have no network either.', control: configControl(sandbox, put, 'Commands are held back') });
      }, () => 'Hold commands back')) })),
      section('In programs and in the browser',
        h('p.set-text', 'There Meccha asks before it sends, buys, shares or deletes something. With Full access it does not. Full autonomy asks nothing at all, here or there, for one chat or for every one.'),
        h('div.set-act', h('button.btn', { type: 'button', onclick: () => runAction('settings.open', 'computer', 'autonomy') }, 'Open Computer'))
      ),
      section('How asking works',
        h('p.set-text', 'Meccha stops and asks above the message box: what it wants to do, and the whole of it. It goes on when you have answered, in every chat on its own.'),
        h('p.set-text', 'The button “Yes, and don’t ask again” says what it covers. A message you write is never taken for an answer.')
      ),
    ];
  },
};
