'use strict';

// The terminal of a chat, the drawer, in every state it can be in.

const { base, fixedDates, sessions, withChat } = require('./fixtures.js');

const E = '\x1b[';
const teal = (t) => `${E}38;2;98;205;189m${t}${E}0m`;
const dim = (t) => `${E}2m${t}${E}0m`;
const rule = (n) => dim('─'.repeat(n));
const session = [
  `${teal('●')} ${E}1mMeccha 0.23.0${E}0m  ${dim('sonata-large · C:\\code\\atlas')}`,
  '',
  `${E}1m❯${E}0m Bookings land on the wrong day in the US. Find out why.`,
  '',
  `${teal('●')} ${E}1mSearch${E}0m parseDate in src`,
  `  ${dim('└ src/dates.ts:12 · src/import.ts:41')}`,
  '',
  `${teal('●')} ${E}1mBash${E}0m npm test -- dates`,
  `  ${dim('└')} ${E}31mFAIL${E}0m tests/dates.test.ts`,
  `      ${E}31m✕${E}0m reads a plain date as local time ${E}90m(4 ms)${E}0m`,
  `      ${E}32m✓${E}0m reads a full timestamp ${E}90m(1 ms)${E}0m`,
  '',
  `${teal('●')} ${E}1mUpdate${E}0m src/dates.ts`,
  `  ${E}90m12${E}0m   export function parseDate(text: string) {`,
  `  ${E}90m13${E}0m ${E}41m${E}37m-   return new Date(text);                                  ${E}0m`,
  `  ${E}90m13${E}0m ${E}42m${E}30m+   if (plain) return new Date(+plain[1], +plain[2] - 1);   ${E}0m`,
  '',
  `  Plain dates are read as midnight UTC. See ${E}34m${E}4mhttps://example.com/dates${E}0m`,
  '',
  `  ┌──────────┬───────┬──────────┐`,
  `  │ Import   │  Rows │ Affected │`,
  `  ├──────────┼───────┼──────────┤`,
  `  │ February │ 1,204 │      311 │`,
  `  │ March    │   986 │      270 │`,
  `  └──────────┴───────┴──────────┘`,
  '',
  rule(72),
  `${teal('❯')} `,
].join('\r\n');

const names = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];
const colours = [
  'Text in the sixteen colours, plain, bold and dim',
  '',
  ...names.map((n, i) => `${E}3${i}m${n.padEnd(9)}${E}1mbold${E}0m ${E}3${i};2mdim${E}0m   ${E}9${i}mbright ${n.padEnd(9)}${E}1mbold${E}0m ${E}9${i};2mdim${E}0m`),
  '',
  'Backgrounds',
  names.map((_, i) => `${E}4${i}m  ${i}  ${E}0m`).join('') + names.map((_, i) => `${E}10${i}m  ${i}  ${E}0m`).join(''),
  names.map((_, i) => `${E}4${i};37m abc ${E}0m`).join('') + names.map((_, i) => `${E}10${i};30m abc ${E}0m`).join(''),
  '',
  `Colours of its own  ${E}38;2;250;250;240mnearly white${E}0m  ${E}38;2;20;22;24mnearly black${E}0m  ${E}38;5;240m256: 240${E}0m  ${E}38;5;252m256: 252${E}0m`,
  'Wide letters  日本語の端末  한국어  │ 🦊 ok │',
  `${E}3mitalic${E}0m ${E}4munderlined${E}0m ${E}9mstruck${E}0m ${E}7minverse${E}0m`,
].join('\r\n');

const open = withChat(fixedDates);
const toggle = (s) => s.js(`window.__meccha.runAction('terminal.toggle')`);
const say = (s, text) => s.js(`window.mock.fire('term:data', { id: 'mock-term', data: ${JSON.stringify(text)} })`);
const end = (s, exitCode) => s.js(`window.mock.fire('term:exit', { id: 'mock-term', exitCode: ${exitCode} })`);
const many = Array.from({ length: 400 }, (_, i) => `\r\n${E}90m${String(i + 1).padStart(4)}${E}0m  row ${i + 1} imported${i % 7 ? '' : `  ${E}33mwarning${E}0m the date is missing`}`).join('');
const ready = async (s, opens = true) => {
  if (opens) {
    await s.wait(250);
    await toggle(s);
  }
  await s.waitFor('window.__meccha.terminal.activeTerminalText().length > 20');
  await s.waitFor('!!document.activeElement.closest(".xterm")');
};

module.exports = [
  {
    // For someone who does not see the screen, or does not use a mouse.
    name: 'terminal-reader',
    state: open,
    sessions,
    terminal: session,
    answers: { info: { appVersion: '0.23.0', cliVersion: '0.23.0', platform: 'win32', binary: 'C:\\meccha.exe', binaryFound: true, home: 'C:\\Users\\Robin', cwd: 'C:\\code\\atlas', pty: true, userName: 'Robin', accessibility: true } },
    async run(s) {
      const must = async (code, else_) => {
        if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 160)')}`);
      };
      const rows = `[...document.querySelectorAll('.xterm-accessibility-tree > *')].map((r) => r.textContent).join('\\n')`;
      await ready(s);
      await s.waitFor(`${rows}.includes('February')`, 3000);
      await must(`/goes back to the conversation/.test(document.getElementById(document.activeElement.getAttribute('aria-describedby')).textContent)`, 'The input does not say how to leave it');
      await s.shot();
      await s.js(`window.__meccha.setPref('terminalScreenReader', 'off')`);
      await must(`!document.querySelector('.xterm-accessibility-tree')`, 'Off did not take the rows away');
      await s.js(`window.__meccha.setPref('terminalScreenReader', 'on')`);
      await must(`!!document.querySelector('.xterm-accessibility-tree')`, 'On did not bring the rows');

      // The handle takes the arrow keys; Ctrl+` goes back to the message box.
      await s.js(`document.querySelector('.drawer-handle').focus()`);
      const height = await s.js(`document.getElementById('terminal-drawer').offsetHeight`);
      await s.key('Up');
      await s.wait(100);
      await must(`document.getElementById('terminal-drawer').offsetHeight === ${height + 24}`, 'The arrow key did not make it higher');
      await must(`window.__meccha.prefs().drawerHeight === ${height + 24}`, 'The height was not kept');
      await s.js(`window.__meccha.runAction('terminal.toggle')`);
      await s.wait(300);
      await must(`!!document.activeElement.closest('#composer')`, 'Closing it did not go to the message box');
    },
  },
  {
    // The mock CLI echoes what reaches it.
    name: 'terminal-keys',
    state: open,
    sessions,
    async run(s) {
      await ready(s);
      const lines = async () => (await s.js('window.__meccha.terminal.activeTerminalText()')).split('\n').map((l) => l.trim());
      const shown = () => s.js('!document.getElementById("terminal-drawer").classList.contains("hidden")');
      await s.key('a');
      await s.key('j', ['control']); // opens the panel in the conversation; here it is the CLI's new line
      await s.key('b');
      await s.wait(100);
      const now = await lines();
      if (!now.some((l) => /❯ *a$/.test(l)) || !now.includes('b')) throw new Error(`The CLI got ${JSON.stringify(now.filter(Boolean))}`);
      await s.key('v', ['control']);
      await s.wait(200);
      if (!(await lines()).some((l) => l.includes('pasted text'))) throw new Error('Ctrl+V did not paste');
      await s.key('`', ['control']);
      await s.wait(100);
      if (await shown()) throw new Error('Ctrl+` in the terminal did not close the drawer');
      if (await s.js('getComputedStyle(document.getElementById("composer")).display === "none"')) throw new Error('The message box did not come back');
      await s.key('`', ['control']);
      await ready(s, false);
      if (!(await shown())) throw new Error('The drawer did not open again');
    },
  },
  { name: 'terminal-session', state: open, sessions, terminal: session, async run(s) { await ready(s); await s.shot(); } },
  { name: 'terminal-colours', state: open, sessions, terminal: colours, async run(s) { await ready(s); await s.shot(); } },
  {
    name: 'terminal-full-access',
    state: { ...withChat(fixedDates), permissionMode: 'bypassPermissions' },
    sessions,
    terminal: session,
    async run(s) {
      await ready(s);
      await s.shot('1-restart-to-use');
      await s.click('#term-mode');
      await s.shot('2-menu');
    },
  },
  {
    name: 'terminal-find',
    state: open,
    sessions,
    async run(s) {
      await ready(s);
      await say(s, many);
      await s.key('f', ['control']);
      await s.type('warning');
      await s.wait(300);
      await s.shot('1-found');
      await s.key('Return');
      await s.key('Return');
      await s.wait(200);
      await s.shot('2-next');
      await s.type(' never');
      await s.wait(300);
      await s.shot('3-none');
      await s.key('Escape');
      const back = await s.js('document.activeElement.className');
      if (!/xterm/.test(back)) throw new Error(`Esc in Find left the focus on ${back}`);
    },
  },
  {
    name: 'terminal-menu',
    state: open,
    sessions,
    terminal: session,
    async run(s) {
      await ready(s);
      await s.js('document.querySelector(".xterm-helper-textarea").focus()');
      await s.click('.xterm-screen', { button: 'right' });
      await s.shot('1-open');
      await s.click('.menu-item:nth-child(3)');
      await s.wait(100);
      await s.shot('2-selected');
    },
  },
  {
    name: 'terminal-ended',
    state: open,
    sessions,
    async run(s) {
      await ready(s);
      await say(s, many);
      await end(s, 0);
      await s.wait(250);
      await s.shot('1-ended');
      await s.js(`document.querySelector('.xterm-helper-textarea').focus()`);
      await s.key('Return');
      await s.waitFor(`document.querySelector('.term-ended').classList.contains('hidden')`, 3000);
      await s.wait(300);
      await say(s, '\r\nthread main panicked: out of memory\r\n');
      await end(s, 101);
      await s.wait(250);
      await s.shot('2-crashed');
    },
  },
  {
    name: 'terminal-failed',
    state: open,
    sessions,
    answers: { termCreate: { error: 'spawn C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe ENOENT <b>not markup</b>' } },
    async run(s) {
      await s.wait(300);
      await toggle(s);
      await s.wait(500);
      if (await s.js('document.getElementById("terminal-error").classList.contains("hidden")')) return; // the mock does not answer termCreate from the scene yet
      await s.shot('1');
      await s.click('#terminal-error summary');
      await s.shot('2-details');
    },
  },
  {
    // A reply is being written: only one of the two may write the session.
    name: 'terminal-busy',
    state: open,
    sessions,
    answers: { termCreate: { busy: true, error: 'Meccha is still writing here.' } },
    async run(s) {
      await s.wait(300);
      await toggle(s);
      await s.wait(400);
      if (await s.js('document.getElementById("stage").classList.contains("in-terminal")')) throw new Error('The message box went away though the chat is still here');
      await s.shot();
    },
  },
  { name: 'terminal-home', state: base(), sessions, terminal: session, async run(s) { await ready(s); await s.shot(); } },
  {
    name: 'terminal-folders',
    state: open,
    sessions,
    terminal: session,
    async run(s) {
      await ready(s);
      await s.js(`window.__meccha.terminal.typeInTerminal('still here')`);
      await s.wait(100);
      await s.js(`window.__meccha.openWorkspace('C:\\\\code\\\\harbor-site')`);
      await s.wait(400);
      if (await s.js('!document.getElementById("terminal-drawer").classList.contains("hidden")')) throw new Error('The drawer of one chat is open in another');
      await s.js(`window.__meccha.openChat('x1')`);
      await s.wait(300);
      const text = await s.js('window.__meccha.terminal.activeTerminalText()');
      if (!text.includes('still here')) throw new Error('The terminal of the first folder lost its text');
    },
  },
  { name: 'terminal-small', state: open, sessions, terminal: session, size: '720x520', async run(s) { await ready(s); await s.shot('1'); await s.key('f', ['control']); await s.type('dates'); await s.wait(250); await s.shot('2-find'); } },
  {
    name: 'terminal-resize',
    state: open,
    sessions,
    terminal: session,
    async run(s) {
      await ready(s);
      for (const w of [1200, 1050, 980, 900]) {
        s.win.setContentSize(w, 700);
        await s.wait(30);
      }
      await s.wait(400);
      await s.shot('1-900');
      await s.js(`window.__meccha.setPref('terminalFontSize', 17)`);
      await s.wait(300);
      await s.shot('2-larger');
      await s.js(`window.__meccha.setPref('theme', document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark')`);
      await s.wait(300);
      await s.shot('3-other-theme');
    },
  },
];
