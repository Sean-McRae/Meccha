'use strict';

// The sidebar, the top bar, the palette and the shortcuts sheet, in every
// state. Run some of them with --platform=darwin too.

const { ATLAS, HARBOR, HOME, now, hour, day, chat, user, reply, text, base, sessions, withChat, fixedDates } = require('./fixtures.js');

const row = (title) => `[...document.querySelectorAll('.chat-row')].find((r) => r.textContent.includes(${JSON.stringify(title)}))`;
const tag = (js, title, name) => js(`${row(title)}.id = ${JSON.stringify(name)}`);
const act = (js, id, arg) => js(`void window.__meccha.runAction(${JSON.stringify(id)}${arg ? `, ${JSON.stringify(arg)}` : ''})`);

const TOPICS = ['Bookings land on the wrong day', 'Why is the nightly import so slow?', 'Add a filter for cancelled trips', 'Translate the emails into Portuguese', 'Find the leak in the image worker', 'Upgrade to the new payment API', 'Write tests for the refund rules', 'Tidy the logging', 'Explain how seats are held', 'Make the map load faster', 'A report of last month by country', 'Rename customer to traveller everywhere', 'Rate limits for the public API', 'Why did the deploy fail on Friday?', 'Undo for deleted bookings'];
const LOREM = ['The importer reads each file twice, once to count the rows and once to write them.', 'Cancelled trips keep their seats until the nightly job runs, so the count is off by a few until then.', 'I moved the check into one place and the three routes now share it.', 'The slow part is the lookup of the currency for every row. With a small cache it takes 40 seconds instead of nine minutes.'];

/** `count` chats over three folders, with something said in each. */
function crowd(count, rounds = 2) {
  const s = base();
  s.chats = {};
  for (let i = 0; i < count; i += 1) {
    const id = `n${i}`;
    const messages = [];
    for (let r = 0; r < rounds; r += 1) messages.push(user(`${TOPICS[(i + r) % TOPICS.length]} (${i + 1})`), reply([text(`${LOREM[(i + r) % LOREM.length]}\n\n${LOREM[(i * 3 + r) % LOREM.length]}`)]));
    s.chats[id] = chat(id, i < TOPICS.length ? TOPICS[i] : `${TOPICS[i % TOPICS.length]} (${i + 1})`, 4 * 60e3 + i * i * 9 * 60e3, { workspace: [ATLAS, ATLAS, HARBOR, HOME][i % 4], messages });
  }
  return s;
}

/** Too much for a scene's own state, which travels on a command line. */
const fill = (js, count, fields = {}) => js(`(() => { const m = window.__meccha; Object.assign(m.state, ${JSON.stringify({ chats: crowd(count).chats, ...fields })}); m.emit('chats'); m.emit('chat', m.currentChat()); })()`);

const long = () => {
  const s = structuredClone(withChat(fixedDates, { title: 'Please look through every file of the importer and tell me why the bookings of last week are all one day off for people in the Americas' }));
  s.chats.c2.title = 'averyveryverylongtitlewithoutasinglespaceinitthatgoesonandonforever.config.json';
  s.workspaces[1] = { path: 'C:\\code\\clients\\2026\\harbor-site-with-a-very-long-folder-name-that-nobody-shortened\\website', name: 'harbor-site-with-a-very-long-folder-name-that-nobody-shortened' };
  return s;
};

const available = { answers: { updateCheck: { current: '0.23.0', latest: '0.24.0', updateAvailable: true, versionIsNewer: true, asset: { name: 'Meccha-0.24.0-win-x64.exe' }, htmlUrl: '' } } };

module.exports = [
  { name: 'side-many', state: base(), sessions, async run({ js, shot, wait, click, hover }) {
    await fill(js, 300, { activeChat: { [ATLAS]: 'n4' } });
    await wait(900);
    await shot('1');
    await js(`document.querySelector('.more-row').id = 'more1'`);
    await hover('.chat-row:not(.selected)');
    await wait(100);
    await shot('2-hover');
    await click('#more1');
    await click('#more1');
    await js(`document.querySelector('.side-list').scrollTop = 160`);
    await wait(250);
    await shot('3-more');
  } },
  { name: 'side-long', state: long(), sessions, async run({ js, shot, wait, hover }) {
    await wait(900);
    await js(`document.querySelectorAll('.folder-row')[1].id = 'f2'`);
    await hover('#f2');
    await wait(600);
    await shot();
  } },
  { name: 'side-no-time', state: (() => { const s = base(); return { ...s, chats: Object.fromEntries(Object.entries(s.chats).map(([id, c]) => [id, { ...c, updatedAt: 1 }])) }; })(), sessions },
  { name: 'side-empty', state: null, answers: { gitInfo: { ok: true, repo: false } } },
  { name: 'side-states', state: { ...base(), workspaces: [{ path: ATLAS, name: 'atlas' }, { path: HARBOR, name: 'harbor-site', collapsed: true }, { path: HOME, name: 'Robin' }] }, sessions, speed: 0.12, async run({ js, shot, wait }) {
    js(`(() => { const m = window.__meccha; m.engine.send('Go on', { chatId: 'c4' }); m.engine.send('Go on', { chatId: 'h1' }); const c = m.state.chats.c5; c.unread = true; c.messages[1].error = true; m.emit('chats'); m.openChat('c1'); m.engine.send('And the rest?', { chatId: 'c1' }); })()`);
    await wait(1100);
    await shot();
  } },
  { name: 'side-rename', state: withChat(fixedDates), sessions, async run({ js, shot, wait, key, type }) {
    await js(`(${row('Why is the nightly')}).focus()`);
    await key('F2');
    await shot('1-row');
    await type('Nightly import: where the time goes');
    await key('Return');
    await wait(100);
    await act(js, 'chat.rename');
    await wait(60);
    await shot('2-topbar');
  } },
  { name: 'side-menu', state: withChat(fixedDates), sessions, async run({ js, shot, wait, click }) {
    await wait(900);
    await tag(js, 'Move the session', 'r1');
    await click('#r1', { button: 'right' });
    await wait(250);
    await shot('1-chat');
    await js('window.__meccha.closeMenu()');
    await click('.folder-row');
    await click('.folder-row');
    await click('.folder-row [data-act="more"]');
    await wait(250);
    await shot('2-folder');
    await js('window.__meccha.closeMenu()');
    await click('.topbar-title');
    await wait(250);
    await shot('3-title');
    await js('window.__meccha.closeMenu()');
    await act(js, 'chat.delete');
    await wait(400);
    await shot('4-deleted');
  } },
  { name: 'side-details', state: withChat(fixedDates), sessions, async run({ js, shot, wait, click }) {
    await click('.topbar-title');
    await js(`[...document.querySelectorAll('.menu-item')].find((b) => b.textContent.startsWith('Details')).click()`);
    await wait(350);
    await shot();
  } },
  { name: 'side-collapsed', state: withChat(fixedDates), sessions, async run({ js, shot, wait }) {
    const half = `document.getAnimations().forEach((a) => { a.pause(); a.currentTime = 70; })`;
    await act(js, 'sidebar.toggle');
    await js(half);
    await shot('1-moving');
    await js(`document.getAnimations().forEach((a) => a.finish())`);
    await wait(100);
    await shot('2-gone');
  } },
  { name: 'side-overlay', size: '720x520', state: withChat(fixedDates), sessions, async run({ js, shot, wait }) {
    await wait(900);
    await shot('1-closed');
    await act(js, 'sidebar.toggle');
    await wait(450);
    await shot('2-open');
  } },
  { name: 'side-900', size: '900x700', state: withChat(fixedDates), sessions, async run({ js, shot, wait }) { await wait(900); await shot(); } },
  { name: 'side-wide', state: long(), prefs: { sidebarWidth: 420 }, size: '900x700', sessions },
  { name: 'side-update', state: base(), sessions, ...available, speed: 0.5, async run({ js, shot, wait, click, waitFor }) {
    await waitFor(`document.querySelector('.status-row:not(.hidden)')`);
    await shot('1-available');
    await click('.status-row');
    await wait(900);
    await shot('2-downloading');
    await waitFor(`window.__meccha.updates.update.status === 'ready'`);
    await shot('3-ready');
  } },
  { name: 'side-missing', state: base(), sessions, answers: { info: { appVersion: '0.23.0', cliVersion: null, platform: 'win32', arch: 'x64', binary: 'C:\\Program Files\\Meccha\\resources\\bin\\meccha.exe', binaryFound: false, home: HOME, cwd: ATLAS, pty: true, ptyError: null } }, async run({ shot, wait, click }) {
    await shot('1');
    await click('.status-row');
    await wait(300);
    await shot('2-dialog');
  } },
  { name: 'side-no-model', state: base(), sessions, answers: { providerGet: { ok: true, configured: false } }, async run({ shot, wait }) { await wait(900); await shot(); } },
  { name: 'side-keys', state: withChat(fixedDates), sessions, async run({ js, shot, wait, key, win }) {
    await wait(900);
    await js(`document.querySelector('.side-list [tabindex="0"]').focus()`);
    await key('Down');
    await key('Down');
    await shot('1-focus');
    await key('Left');
    await key('Left');
    await shot('2-folder-closed');
  } },
  { name: 'side-drag', state: base(), sessions, async run({ js, shot, wait, win }) {
    await wait(900);
    const at = await js(`[...document.querySelectorAll('.folder-row')].map((r) => { const b = r.getBoundingClientRect(); return { x: Math.round(b.x + 70), y: Math.round(b.y + 15) }; })`);
    const send = (type, p) => win.webContents.sendInputEvent({ type, ...p, button: 'left', clickCount: 1 });
    send('mouseDown', at[2]);
    win.webContents.sendInputEvent({ type: 'mouseMove', x: at[2].x, y: at[2].y - 30, modifiers: ['leftButtonDown'] });
    win.webContents.sendInputEvent({ type: 'mouseMove', x: at[0].x, y: at[0].y + 4, modifiers: ['leftButtonDown'] });
    await wait(120);
    await shot('1-moving');
    send('mouseUp', at[0]);
    await wait(150);
    await shot('2-moved');
  } },
  { name: 'palette', state: base(), sessions, async run({ js, shot, wait, type, key }) {
    await act(js, 'palette.open');
    await wait(450);
    await shot('1-start');
    await type('imp');
    await wait(150);
    await shot('2-results');
    await key('Down');
    await key('Down');
    await key('Down');
    await shot('3-down');
    await js(`(() => { const f = document.querySelector('.palette-field'); f.value = ''; f.dispatchEvent(new Event('input')); })()`);
    await type('qwzx');
    await wait(150);
    await shot('4-none');
  } },
  { name: 'palette-chats', state: base(), sessions, async run({ js, shot, wait, type }) {
    await fill(js, 300);
    await act(js, 'chat.search');
    await wait(350);
    await shot('1-start');
    await type('currency for');
    await wait(200);
    await shot('2-said');
  } },
  { name: 'palette-small', size: '720x520', state: base(), sessions, async run({ js, shot, wait, type }) {
    await act(js, 'palette.open');
    await type('se');
    await wait(350);
    await shot();
  } },
  { name: 'side-for-good', state: withChat(fixedDates), sessions, answers: { keptRoom: { ok: true, pictures: 4312, bytes: 2.6e9, in_use: 0, working: 0, free: 3e11, size: 1e12 } }, async run({ js, shot, wait, key }) {
    await wait(900);
    const is = async (what, code) => { if (!(await js(`(() => { const s = window.__meccha.state; const dialog = document.querySelector('dialog[open]'); return ${code}; })()`))) await js(`console.error(${JSON.stringify(`expected: ${what}`)})`); };
    const id = await js(`window.__meccha.currentChat().id`);
    await act(js, 'chat.deleteForGood');
    await wait(300);
    await shot('asks');
    await is('Enter alone deletes nothing', `document.activeElement.textContent === 'Cancel'`);
    await key('Escape');
    await wait(300);
    await is('Esc leaves it as it was', `!dialog && !!s.chats[${JSON.stringify(id)}]`);
    await act(js, 'chat.deleteForGood');
    await wait(300);
    await js(`[...document.querySelectorAll('dialog[open] button')].find((b) => b.textContent === 'Delete for good').click()`);
    await wait(500);
    await is('it is gone, and nothing is left of it in the list', `!s.chats[${JSON.stringify(id)}] && !(s.hiddenSessions || []).length`);
    const ask = (asks) => js(`(() => { const m = window.__meccha; const [c] = Object.values(m.state.chats); c.asks = ${asks}; m.emit('ask', c.id); })()`);
    await js(`document.hasFocus = () => true; 1`);
    await ask(`[{ id: 'q', kind: 'input', tool: 'Terminal', title: 'npm waits for you', prompt: 'Go on?', text: '', secret: false }]`);
    await js(`import('./js/kept-pictures.js').then((m) => { m.lookAtRoom(); })`);
    await wait(400);
    await is('it waits while a chat asks', `!document.getElementById('toasts').textContent.includes('take 2.4 GB')`);
    await ask('[]');
    await wait(400);
    await is('that they take much is said', `document.getElementById('toasts').textContent.includes('take 2.4 GB') && s.prefs.picturesSaid === 'size'`);
    await shot('much');
  } },
  // Not for the pictures: does it do what it should? A failure is a problem.
  { name: 'side-acts', state: withChat(fixedDates), sessions, speed: 0.2, async run({ js, wait, waitFor, key, type, click, win, zoom }) {
    await wait(900);
    const is = async (what, code) => {
      const got = await js(`(() => { const m = window.__meccha; const s = m.state; return ${code}; })()`);
      if (got !== true) await js(`console.error(${JSON.stringify(`expected: ${what}; got `)} + ${JSON.stringify(JSON.stringify(got))})`);
    };
    const focusRow = (title) => js(`(${row(title)}).focus()`);
    const press = (label, root = '') => js(`[...document.querySelectorAll('${root} button')].findLast((b) => b.textContent.startsWith(${JSON.stringify(label)})).click()`);
    const shows = (title) => `!!(${row(title)})`;

    await focusRow('Why is the nightly');
    await key('Delete');
    await is('the chat is gone', '!s.chats.c2');
    await is('its session does not come back as a row', `!(${shows('Why is the nightly')})`);
    await is('focus went to the next row', `document.activeElement.textContent.includes('bench the parser')`);
    await press('Undo', '#toasts');
    await wait(60);
    await is('undo brings it back', `!!s.chats.c2 && ${shows('Why is the nightly')} && !s.hiddenSessions.length`);

    await act(js, 'chat.delete');
    await wait(60);
    await is('deleting the open chat shows home', '!m.currentChat() && !s.chats.x1');
    await press('Undo', '#toasts');
    await is('undo opens it again', `m.currentChat().id === 'x1'`);

    js(`window.__meccha.engine.send('Go on', { chatId: 'c4' })`);
    await wait(200);
    await act(js, 'chat.delete', 'c4');
    await wait(200);
    await is('a running chat is asked about', `document.querySelector('dialog h2').textContent.startsWith('Stop the reply')`);
    await js(`[...document.querySelectorAll('dialog button')].find((b) => /^Stop and (remove|delete)$/.test(b.textContent)).click()`);
    await waitFor('window.__meccha.idle()');
    await wait(60);
    await is('then stopped and deleted', `!s.chats.c4 && m.idle()`);

    await focusRow('bench the parser');
    await key('Delete');
    await is('a session can leave the list', `s.hiddenSessions.includes('cli-1') && !(${shows('bench the parser')})`);

    await focusRow('Why is the nightly');
    await key('F2');
    await type('Nightly import');
    await key('Escape');
    await is('Esc keeps the name', `s.chats.c2.title === 'Why is the nightly import so slow?'`);
    await key('F2');
    await type('  Nightly   import ');
    await key('Return');
    await is('Enter saves it', `s.chats.c2.title === 'Nightly import' && document.activeElement.textContent.includes('Nightly import')`);
    await key('Return');
    await is('Enter opens it and goes to the message box', `m.currentChat().id === 'c2' && !s.chats.c2.unread && !!document.activeElement.closest('#composer')`);
    await act(js, 'chat.next');
    await is('next chat is the one below', `m.currentChat().id !== 'c2'`);
    await act(js, 'chat.previous');
    await is('and back', `m.currentChat().id === 'c2'`);
    await act(js, 'chat.pin');
    await wait(60);
    await is('a pinned chat stands under Pinned', `!!document.querySelector('.side-section [aria-label="Pinned"] [data-key="c2"]') && document.querySelectorAll('[data-key="c2"]').length === 1`);

    await js(`document.querySelectorAll('.folder-row')[1].focus()`);
    await key('Delete');
    await wait(60);
    await is('a folder can be removed', `s.workspaces.length === 2 && !!s.chats.h1 && !(${shows('New opening hours')})`);
    await press('Undo', '#toasts');
    await wait(60);
    await is('and comes back in its place', `s.workspaces[1].name === 'harbor-site' && ${shows('New opening hours')}`);
    await act(js, 'folder.open');
    await wait(150);
    await is('a folder can be opened', `s.activeWorkspace === 'C:\\\\code\\\\harbor' && document.querySelectorAll('.folder-row').length === 4`);

    const drag = async (from, to) => {
      const send = (kind, x) => win.webContents.sendInputEvent({ type: kind, x: Math.round(x * zoom), y: 500, button: 'left', clickCount: 1, modifiers: kind === 'mouseMove' ? ['leftButtonDown'] : [] });
      win.webContents.sendInputEvent({ type: 'mouseMove', x: Math.round(from * zoom), y: 500 });
      send('mouseDown', from);
      send('mouseMove', Math.round((from + to) / 2));
      await wait(60);
      send('mouseMove', to);
      await wait(60);
      send('mouseUp', to);
      await wait(400);
    };
    await drag(271, 351);
    await is('the edge sets the width', `s.prefs.sidebarWidth === 352 && document.getElementById('sidebar').offsetWidth === 352`);
    await drag(351, 700);
    await is('not wider than 420', `s.prefs.sidebarWidth === 420`);
    await click('.side-edge', { count: 1 });
    await click('.side-edge', { count: 2 });
    await is('a double click resets it', `s.prefs.sidebarWidth === 272`);
    await drag(271, 60);
    await is('pushed shut', `s.prefs.sidebarCollapsed && s.prefs.sidebarWidth === 272 && getComputedStyle(document.getElementById('sidebar')).visibility === 'hidden'`);
    await key('b', ['control']);
    await wait(400);
    await is('Ctrl+B brings it back', `!s.prefs.sidebarCollapsed`);

    win.setContentSize(Math.round(800 * zoom), Math.round(600 * zoom));
    await wait(500);
    await is('narrow: the sidebar is away', `getComputedStyle(document.getElementById('sidebar')).visibility === 'hidden'`);
    await key('b', ['control']);
    await wait(400);
    await is('and comes over the page', `document.getElementById('main').inert && document.getElementById('sidebar').contains(document.activeElement)`);
    await js(`(${row('New opening hours')}).click()`);
    await is('until something is chosen', `!document.getElementById('main').inert && m.currentChat().id === 'h1' && !!document.activeElement.closest('#composer')`);
    await key('b', ['control']);
    await key('Escape');
    await is('or Esc', `!document.documentElement.hasAttribute('data-sidebar-over')`);

    await key('k', ['control']);
    await wait(100);
    await type('nightly');
    await key('Return');
    await wait(100);
    await is('the palette opens what was found', `m.currentChat().id === 'c2' && !document.querySelector('dialog') && !!document.activeElement.closest('#composer')`);
    await act(js, 'chat.search');
    await key('Backspace');
    await is('Backspace widens the search', `document.querySelector('.palette-scope').classList.contains('hidden')`);
    await key('k', ['control']);
    await is('Ctrl+K closes it too', `!document.querySelector('dialog')`);
  } },
  // Where the keyboard is after each thing that takes its place away.
  { name: 'side-focus', state: { ...long(), activeChat: { [ATLAS]: 'c4' } }, sessions, ...available, async run({ js, wait, waitFor, key, type, win, zoom }) {
    await wait(900);
    const is = async (what, code) => {
      const got = await js(`(() => { const m = window.__meccha; const s = m.state; const at = document.activeElement; return ${code}; })()`);
      if (got !== true) await js(`console.error(${JSON.stringify(`expected: ${what}; got `)} + ${JSON.stringify(JSON.stringify(got))} + ' at ' + document.activeElement.outerHTML.slice(0, 160))`);
    };
    const item = (words) => js(`[...document.querySelectorAll('.menu-item')].find((b) => ${words}.test(b.textContent)).click()`);
    const away = /^(Delete|Remove from list)/;
    const push = () => js('document.activeElement.click()'); // Enter on a button, which the harness cannot send
    const toggle = async () => { await key('b', ['control']); await wait(350); };

    await js(`document.querySelector('[data-tip="Hide sidebar"]').focus()`);
    await push();
    await wait(350);
    await is('hiding by its button goes to the one that shows it', `at.dataset.tip === 'Show sidebar'`);
    await push();
    await wait(350);
    await is('and back', `at.dataset.tip === 'Hide sidebar'`);
    await js(`(${row('bench the parser')}).focus()`);
    await toggle();
    await is('Ctrl+B in the list', `at.dataset.tip === 'Show sidebar'`);
    await toggle();
    await is('and back to the row', `at.textContent.includes('bench the parser')`);

    const remove = async (title) => {
      await js(`(${row(title)}).focus()`);
      await key('F10', ['shift']);
      await wait(60);
      await item(away);
      await wait(120);
    };
    await remove('bench the parser');
    await is('a session removed by its menu passes on to a row', `!!at.closest('[role=treeitem]') && s.hiddenSessions.length === 1`);
    await remove('averyvery');
    await is('a chat deleted by its menu passes on to a row', `!s.chats.c2 && !!at.closest('[role=treeitem]')`);
    await js(`(${row('Explain how refunds')}).focus()`);
    await js(`window.__meccha.updateChat('c5', { pinned: true })`);
    await wait(80);
    await js(`window.__meccha.updateChat('c5', { pinned: false })`);
    await wait(80);
    await is('a row that moves keeps it', `at.dataset.key === 'c5'`);

    await js(`document.querySelector('.topbar-title').focus()`);
    await push();
    await wait(60);
    await item(away);
    await wait(150);
    await is('deleting from the title goes to the message box', `!m.currentChat() && !!at.closest('#composer')`);

    await waitFor(`!document.querySelector('.status-row').classList.contains('hidden')`);
    await is('an update on offer is not shouted', `document.querySelector('.side-status [role=status]').textContent === ''`);
    await js(`(() => { window.said = []; const live = document.querySelector('.side-status [role=status]'); new MutationObserver(() => window.said.push(live.textContent)).observe(live, { childList: true }); document.querySelector('.status-row').focus(); })()`);
    await push();
    await wait(250);
    await is('downloading: still on the row, with a progress bar', `at.matches('.status-row') && at.getAttribute('aria-disabled') === 'true' && +document.querySelector('.side-status [role=progressbar]').getAttribute('aria-valuenow') > 0`);
    await waitFor(`window.__meccha.updates.update.status === 'ready'`);
    await is('ready: still there, and said twice in all', `at.matches('.status-row') && !at.hasAttribute('aria-disabled') && window.said.length === 2`);

    await key('k', ['control']);
    await type('refunds');
    await wait(700);
    await is('the palette says how many', `/^\\d+ results?$/.test(document.querySelector('.palette [role=status]').textContent)`);
    await type(' qwzx');
    await wait(700);
    await is('or that there is nothing', `document.querySelector('.palette [role=status]').textContent === 'Nothing found'`);
    await key('Escape');
    await is('row buttons are large enough', `(() => { const r = document.querySelector('.chat-row'); r.classList.add('menu-open'); const b = r.querySelector('.side-act').getBoundingClientRect(); r.classList.remove('menu-open'); return b.width >= 24 && b.height >= 24; })()`);

    win.setContentSize(Math.round(800 * zoom), Math.round(600 * zoom));
    await wait(400);
    await js(`document.querySelector('.topbar-open').focus()`);
    await push();
    await wait(350);
    await js(`(${row('Explain how refunds')}).focus()`);
    await key('Return');
    await wait(100);
    await is('narrow: a chosen chat goes to the message box', `m.currentChat().id === 'c5' && !!at.closest('#composer')`);
    await js(`document.querySelector('.topbar-open').focus()`);
    win.setContentSize(Math.round(1200 * zoom), Math.round(700 * zoom));
    await wait(500);
    await is('wide again: the button is gone, the keyboard is not', `at !== document.body && !at.matches('.topbar-open')`);
  } },
  { name: 'side-rtl', state: (() => {
    const s = structuredClone(withChat(fixedDates, { title: 'لماذا تظهر الحجوزات في اليوم الخطأ للمسافرين من الولايات المتحدة' }));
    s.chats.c2.title = 'ייבוא הלילה איטי מאוד, איפה הזמן הולך';
    s.chats.c4.messages[1].error = true;
    s.chats.c4.unread = true;
    return s;
  })(), sessions, async run({ js, shot, wait, type }) {
    await wait(900);
    await shot('1-list');
    await act(js, 'chat.rename');
    await shot('2-rename');
    await js(`document.activeElement.blur()`);
    await act(js, 'palette.open');
    await type('الحجوزات');
    await wait(300);
    await shot('3-palette');
  } },
  { name: 'side-speed', state: base(), sessions, async run({ js, wait }) {
    await fill(js, 800, { activeChat: { [ATLAS]: 'n4' } });
    await wait(300);
    const report = await js(`(async () => {
      const m = window.__meccha;
      const frame = () => new Promise((r) => requestAnimationFrame(() => setTimeout(r)));
      const time = async (fn, times = 20) => { const all = []; for (let i = 0; i < times; i += 1) { const t = performance.now(); await fn(i); all.push(performance.now() - t); } all.sort((a, b) => a - b); return { usual: +all[times >> 1].toFixed(1), worst: +all[times - 1].toFixed(1) }; };
      let changed = 0;
      const watch = new MutationObserver((r) => { changed += r.length; });
      watch.observe(document.querySelector('.side-list'), { childList: true, subtree: true, attributes: true, characterData: true });
      m.state.chats.n0.title = 'Another title'; m.emit('chats'); await frame();
      const mutations = changed + watch.takeRecords().length;
      const open = await time((i) => m.openChat(i % 2 ? 'n4' : 'n5'));
      m.runAction('palette.open');
      await new Promise((r) => setTimeout(r, 400));
      const field = document.querySelector('.palette-field');
      const words = ['c', 'cu', 'cur', 'curr', 'curre', 'currenc', 'currency', 'currency f', 'currency for', 'b', 'bo', 'boo', 'book'];
      const type = await time((i) => { field.value = words[i % words.length]; field.dispatchEvent(new Event('input')); document.body.offsetHeight; }, 26);
      return { mutations, open, type };
    })()`);
    console.log('  800 chats:', JSON.stringify(report));
  } },
  { name: 'shortcuts', state: base(), sessions, async run({ js, shot, wait }) {
    await act(js, 'shortcuts.show');
    await wait(400);
    await shot();
  } },
];
