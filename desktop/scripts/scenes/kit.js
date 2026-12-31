'use strict';

// The shared kit: what the keyboard, a screen reader and high contrast get
// from toasts, menus, dialogs and marks.

const { ATLAS, base, sessions, withChat, tool, user, reply } = require('./fixtures.js');

const must = async (s, code, or) => {
  if (!(await s.js(code))) throw new Error(or);
};
const spoken = `[...document.querySelectorAll('.live')].map((el) => el.textContent).join('|')`;
const undoToast = (words = 'Chat deleted', ms = 700) => `window.undone = window.undone || []; window.__meccha.toast(${JSON.stringify(words)}, { ms: ${ms}, action: { label: 'Undo', run: () => window.undone.push(${JSON.stringify(words)}) } }); 1`;
const highContrast = (s) => s.win.webContents.debugger.sendCommand('Emulation.setEmulatedMedia', { features: [{ name: 'forced-colors', value: 'active' }, { name: 'prefers-color-scheme', value: s.theme }] });

const commented = withChat([
  user('Say in the code why plain dates are special.'),
  reply([
    tool('Edit', {
      file_path: `${ATLAS}\\src\\dates.ts`,
      old_string: '// Reads a date from the importer\nexport function parseDate(text: string) {\n  // The text is read as UTC\n  return new Date(text);\n}',
      new_string: '// Reads a day from the importer\nexport function parseDate(text: string, zone = 60) {\n  // The text is read as local time\n  const plain = PLAIN.exec(text);\n  return new Date(text);\n}',
    }, 'Updated src/dates.ts.'),
    { type: 'text', text: 'It says so now.\n\n```ts\n// Reads a day from the importer\nexport const HOURS = 24; /* one day */\n```' },
  ]),
]);

module.exports = [
  {
    name: 'kit-toast',
    state: base(),
    sessions,
    async run(s) {
      const count = `document.querySelectorAll('.toast:not(.leaving)').length`;
      await s.js(`document.querySelector('.side-foot > button').focus(); 1`);
      await s.js(undoToast('Chat deleted', 60000));
      await s.shot('undo');
      await must(s, `${spoken}.includes('Chat deleted. ')`, 'The toast was not said');
      await s.key('z', ['control']);
      await must(s, `window.undone.join() === 'Chat deleted' && !${count}`, 'Ctrl+Z did not undo');
      await s.key('z', ['control']);
      await must(s, `window.undone.length === 1`, 'Ctrl+Z undid something that is gone');

      // In a text field Ctrl+Z belongs to the text.
      await s.js(undoToast('Chat deleted', 60000));
      await s.js(`document.getElementById('input').focus(); 1`);
      await s.key('z', ['control']);
      await must(s, `window.undone.length === 1 && ${count} === 1`, 'Ctrl+Z in the message box ran the toast');
      await s.js(`document.querySelector('.toast button').click(); 1`);

      // It waits while it has the focus, and gives it back.
      await s.js(`document.querySelector('.side-foot > button').focus(); 1`);
      await s.js(undoToast('Folder removed', 500));
      await s.js(`document.querySelector('.toast button').focus(); 1`);
      await s.wait(900);
      await must(s, `${count} === 1`, 'The toast went away under the focus');
      await s.shot('focus');
      await s.key('Space');
      await must(s, `window.undone.at(-1) === 'Folder removed'`, 'The button did not undo');
      await must(s, `!!document.activeElement.closest('.side-foot')`, 'The focus did not go back');

      await s.js(undoToast('Message removed', 500));
      await s.hover('.toast');
      await s.wait(900);
      await must(s, `${count} === 1`, 'The toast went away under the mouse');
      await s.hover('#input');
      await s.wait(900);
      await must(s, `${count} === 0`, 'The toast stayed after the mouse had left');
    },
  },
  ...['1320x860', '720x520'].map((size) => ({
    name: `kit-toast-dialog-${size.split('x')[0]}`,
    state: base(),
    sessions,
    size,
    async run(s) {
      await s.js(undoToast('Chat deleted', 60000));
      await s.js(`window.__meccha.runAction('settings.open', 'general'); 1`);
      await must(s, `!!document.querySelector('dialog > #toasts > .toast')`, 'The toast stayed under the dialog');
      await s.js(`window.__meccha.toast('Could not save the change. The disk is full.', { tone: 'error', ms: 60000 }); 1`);
      await s.wait(300);
      await must(s, `document.querySelector('dialog > .live').textContent.includes('disk is full')`, 'The dialog did not say the toast');
      await s.shot();
      await s.js(`document.querySelector('.settings-nav [aria-current]').focus(); 1`);
      await s.key('z', ['control']);
      await must(s, `window.undone.length === 1 && !!document.activeElement.closest('dialog')`, 'Ctrl+Z over a dialog did not undo');
      await s.key('Escape');
      await s.wait(100);
      await must(s, `!document.querySelector('dialog') && !!document.querySelector('body > #toasts > .toast')`, 'The toast went with the dialog');
    },
  })),
  {
    name: 'kit-menu',
    state: base(),
    sessions,
    async run(s) {
      const items = `[{ label: 'Rename', detail: 'Only the name in this list', icon: 'pencil' }, { label: 'Export', detail: 'As Markdown, with the pictures beside it', icon: 'download' }, { label: 'Delete', icon: 'trash-2', danger: true }]`;
      const open = async () => {
        await s.js(`{ const b = [...document.querySelectorAll('.side-foot > button')].at(-1); b.focus(); window.__meccha.showMenu(b, ${items}, { side: 'top' }); } 1`);
        await s.key('Down');
      };
      await open();
      await s.wait(250);
      await must(s, `document.querySelector('.menu').getAttribute('aria-label').startsWith('Settings')`, 'The menu has no name');
      await s.shot('focus');
      await s.key('k', ['control']);
      await s.wait(100);
      await must(s, `!document.querySelector('.menu') && !!document.querySelector('.palette')`, 'Ctrl+K left the menu open');
      await s.key('Escape');
      await s.wait(100);
      await must(s, `!!document.activeElement.closest('.side-foot')`, 'The focus did not go back to the button of the menu');
      await open();
      await s.js(`window.__meccha.runAction('settings.open', 'general'); 1`);
      await must(s, `!document.querySelector('.menu')`, 'A dialog left the menu open');
      await s.key('Escape');
      await s.wait(100);
      await must(s, `!!document.activeElement.closest('.side-foot')`, 'The focus did not go back after the dialog');
    },
  },
  {
    name: 'kit-names',
    state: base(),
    sessions,
    async run(s) {
      const name = (html) => `(async () => { const el = document.createElement('div'); el.innerHTML = ${JSON.stringify(html)}; document.body.append(el); await new Promise((r) => setTimeout(r, 20)); const b = el.querySelector('button, input'); b.dataset.tip += '!'; await new Promise((r) => setTimeout(r, 20)); el.remove(); return b.getAttribute('aria-label'); })()`;
      await must(s, `(async () => (await ${name('<button data-tip="New chat"></button>')}) === 'New chat!')()`, 'An icon button was not named by its tip');
      await must(s, `(async () => (await ${name('<button data-tip="error.png" aria-label="Open error.png"></button>')}) === 'Open error.png')()`, 'The tip replaced a name');
      await must(s, `(async () => (await ${name('<label>Find <input data-tip="Type here"></label>')}) === null)()`, 'The tip replaced a label');
      await must(s, `[...document.querySelectorAll('dialog, .menu')].length === 0`, 'Something is open');
    },
  },
  {
    name: 'kit-diff',
    state: commented,
    sessions,
    async run(s) {
      await s.js(`document.querySelectorAll('#transcript button[aria-expanded="false"]').forEach((b) => b.click()); 1`);
      await s.wait(300);
      await s.js(`document.querySelectorAll('#transcript button[aria-expanded="false"]').forEach((b) => b.click()); 1`);
      await s.wait(300);
      await s.shot();
    },
  },
  {
    name: 'kit-controls',
    state: base(),
    sessions,
    async run(s) {
      await s.js(`window.__meccha.runAction('settings.open', 'general'); 1`);
      await s.wait(300);
      await s.js(`document.querySelector('.switch').click(); document.querySelectorAll('.switch')[1].focus(); 1`);
      await s.wait(300);
      await s.shot('switch');
      await s.js(`window.__meccha.runAction('settings.open', 'model'); 1`);
      await s.wait(400);
      await s.js(`{ const f = document.querySelector('[id$="-address"]'); f.scrollIntoView({ block: 'center' }); f.focus(); } 1`);
      await s.wait(200);
      await s.shot('field');
      await highContrast(s);
      await s.wait(100);
      await highContrast(s);
      await s.js(`window.__meccha.runAction('settings.open', 'general'); 1`);
      await s.wait(300);
      await s.shot('contrast');
    },
  },
  {
    name: 'kit-contrast',
    state: base({ activeChat: { [ATLAS]: 'c1' } }),
    sessions,
    async run(s) {
      await highContrast(s);
      await s.shot('window');
      await s.js(`window.__meccha.runAction('palette.open'); 1`);
      await s.wait(250);
      await s.shot('palette');
      await s.key('Escape');
      await s.wait(100);
      for (const page of ['general', 'appearance', 'model', 'permissions']) {
        await s.js(`window.__meccha.runAction('settings.open', '${page}'); 1`);
        await s.wait(350);
        await s.shot(page);
      }
      await s.js(`document.querySelector('.settings-scroll').scrollTop = 1e5; 1`);
      await s.key('Escape');
      await s.wait(100);
      await highContrast(s);
      await s.js(`{ const b = document.querySelector('.side-foot > button'); b.focus(); window.__meccha.showMenu(b, [{ label: 'Rename', icon: 'pencil' }, { label: 'Export', detail: 'As Markdown', icon: 'download', checked: true }], { side: 'top' }); } window.__meccha.toast('Chat deleted', { ms: 60000, action: { label: 'Undo', run() {} } }); 1`);
      await s.key('Down');
      await s.wait(250);
      await s.shot('menu');
    },
  },
];
