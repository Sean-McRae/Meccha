'use strict';

// The message box in every state, the home screen, and voice.

const { base, sessions, withChat, fixedDates, HOME, ATLAS, user, reply, text } = require('./fixtures.js');

const chat = (fields) => withChat(fixedDates, fields);
const long = 'Go through the importer from start to end. Bookings that arrive without a time zone should keep the day that is written in the file, whatever the clock of the machine says.\n\nThen:\n\n1. Fix the parser and keep full timestamps as they are\n2. Add tests for Auckland, Berlin and Honolulu\n3. Correct the rows that were imported since February, but show me the list first\n4. Write two sentences for the release notes';
const files = [
  { path: `${HOME}\\Pictures\\error.png`, name: 'error.png', kind: 'image' },
  { path: `${HOME}\\Pictures\\calendar-view.jpg`, name: 'calendar-view.jpg', kind: 'image' },
  { path: `${ATLAS}\\docs\\import-format.md`, name: 'import-format.md', kind: 'file' },
  { path: `${ATLAS}\\exports\\2026`, name: '2026', kind: 'folder' },
  { path: `${ATLAS}\\exports\\bookings-with-a-very-long-file-name-from-march.csv`, name: 'bookings-with-a-very-long-file-name-from-march.csv', kind: 'file' },
];
const endless = [{ wait: 60000 }];
const offer = { name: 'Parakeet v3', credit: 'NVIDIA', bytes: 482e6, done: 0, host: 'models.example.com', folder: `${HOME}\\AppData\\Local\\meccha\\voice` };
const needsModel = { voiceStatus: { ready: false, on: false, state: 'needs_model', offer, microphones: [{ id: 'm1', name: 'Headset microphone', default: true, muted: false }] } };
const event = (js, ev) => js(`window.mock.fire('voice:event', { id: window.__meccha.voice.id, event: ${JSON.stringify(ev)} })`);
const small = '720x520';
const middle = '900x700';

const manyModels = Array.from({ length: 64 }, (_, i) => ({ id: `${['etude', 'sonata', 'nocturne', 'prelude'][i % 4]}/${['chat', 'code', 'long-context-instruct'][i % 3]}-${(i + 1) * 2}b` }));

const manySkills = [
  { name: 'release-notes', description: 'Writes release notes from the merged changes', builtin: false },
  { name: 'review-imports', description: 'Reads a new import file, compares it with the format in docs/import-format.md and lists every row that would be refused, with the reason and a proposal', builtin: false },
  { name: 'office:slides', description: 'Makes slides\nfrom notes, tables and pictures', builtin: false },
  { name: 'expert', description: 'Playbook for expert work in any field', builtin: true },
  { name: 'research', description: 'Playbook for deep research', builtin: true },
];

module.exports = [
  // Home
  { name: 'cx-home-documents', state: base({ activeWorkspace: HOME }), answers: { gitInfo: { ok: true, repo: false } } },
  { name: 'cx-home-small', size: small, state: base(), sessions },
  { name: 'cx-home-middle', size: middle, state: base(), sessions },
  { name: 'cx-home-new', state: { ...base(), chats: {}, workspaces: [{ path: HOME, name: 'Robin' }], activeWorkspace: HOME }, answers: { gitInfo: { ok: true, repo: false } } },
  {
    name: 'cx-home-steps',
    state: base(),
    sessions,
    async run({ js, shot, click, hover, key, wait }) {
      await hover('.home-starts .btn:nth-child(2)');
      await shot('1-hover');
      await click('.folder-chip');
      await wait(200);
      await shot('2-folders');
      await key('Escape');
      await click('.home-starts .btn:nth-child(3)');
      await js(`document.querySelector('.send').click()`);
      await wait(60);
      await shot('3-gliding');
      await wait(500);
      await shot('4-in-chat');
    },
  },
  // The box
  { name: 'cx-long', state: chat({ draft: long }), sessions },
  { name: 'cx-very-long', state: chat({ draft: Array(6).fill(long).join('\n\n') }), sessions, size: middle },
  { name: 'cx-files', state: chat({ draft: 'The calendar shows the wrong day for these.', draftFiles: files }), sessions, async run({ hover, shot }) { await hover('.file-tile'); await shot(); } },
  { name: 'cx-files-small', size: small, state: chat({ draft: 'The calendar shows the wrong day for these.', draftFiles: [...files, ...files.map((f, i) => ({ ...f, path: `${f.path}${i}` })), ...files.map((f, i) => ({ ...f, path: `${f.path}x${i}` }))] }) },
  {
    name: 'cx-running',
    state: chat(),
    script: endless,
    async run({ js, shot, type, hover, wait, click, waitFor }) {
      await js(`void window.__meccha.engine.send('Correct those rows, please.')`);
      await wait(200);
      await shot('1-stop');
      await type('Also write a line for the release notes');
      await shot('2-next');
      await js(`void window.__meccha.engine.send('Also write a line for the release notes'); void window.__meccha.engine.send('When that is done, look at how refunds are booked. The same mistake may be in there, and it would be worse, because the amounts go out to the bank on the day in the row.', { attachments: [{ path: 'a.md', name: 'a.md', kind: 'file' }] })`);
      await hover('.queue-row:nth-child(2)');
      await shot('3-queue');
      await click('.queue-row:nth-child(1) .queue-text');
      await wait(200);
      await shot('4-edit');
      await js(`window.__meccha.engine.stop()`);
      await wait(200);
    },
  },
  { name: 'cx-queue-stopped', size: middle, state: chat({ queue: [{ id: 'q1', text: 'Also write a line for the release notes', attachments: [] }, { id: 'q2', text: '', attachments: files.slice(0, 2) }] }) },
  {
    name: 'cx-mention',
    state: chat(),
    async run({ js, shot, type, key, wait }) {
      await js(`document.getElementById('input').focus()`);
      await type('Look at @');
      await wait(250);
      await shot('1-open');
      await type('dat');
      await wait(200);
      await key('Down');
      await shot('2-typed');
      await key('Return');
      await wait(100);
      await shot('3-taken');
      await type('and @nothinglikethis');
      await wait(250);
      await shot('4-none');
    },
  },
  {
    name: 'cx-skills',
    state: chat(),
    answers: { skillsList: { ok: true, items: manySkills } },
    async run({ js, shot, type, key, wait }) {
      await js(`document.getElementById('input').focus()`);
      await type('/');
      await wait(250);
      await shot('1-open');
      await type('re');
      await wait(150);
      await shot('2-typed');
      await key('Tab');
      await wait(100);
      await type('the March release');
      await shot('3-taken');
      await js(`import('./js/composer.js').then((m) => m.fillComposer(''))`);
      await type('/nothing');
      await wait(250);
      await shot('4-none');
    },
  },
  { name: 'cx-skills-home', size: small, state: base(), answers: { skillsList: { ok: true, items: manySkills } }, async run({ shot, type, wait }) { await type('/'); await wait(250); await shot(); } },
  { name: 'cx-skills-failed', state: chat(), answers: { skillsList: { ok: false, items: [], error: 'Meccha took longer than 20 seconds to answer.' } }, async run({ js, shot, type, wait }) { await js(`document.getElementById('input').focus()`); await type('/'); await wait(250); await shot(); } },
  { name: 'cx-mention-home', size: small, state: base(), async run({ shot, type, wait }) { await type('Look at @'); await wait(250); await shot(); } },
  {
    name: 'cx-mode',
    state: chat(),
    async run({ js, shot, click, wait }) {
      await click('.mode-chip');
      await wait(200);
      await shot('1-menu');
      await click('.menu .menu-item:last-child');
      await wait(300);
      await shot('2-ask');
      await js(`[...document.querySelectorAll('dialog .btn')].pop().click()`);
      await wait(300);
      await shot('3-on');
    },
  },
  {
    name: 'cx-model',
    state: { ...chat(), effort: 'high' },
    async run({ shot, click, key, wait }) {
      await click('.model-chip');
      await wait(250);
      await shot('1-menu');
      await key('Down');
      await key('Down');
      await key('Right');
      await shot('2-keys');
    },
  },
  { name: 'cx-model-many', size: small, state: { ...chat(), model: 'nocturne/long-context-instruct-24b' }, answers: { modelsList: { ok: true, current: 'etude/chat-2b', models: manyModels } }, async run({ shot, click, type, wait }) { await click('.model-chip'); await wait(300); await shot('1'); await type('code'); await wait(100); await shot('2-found'); } },
  { name: 'cx-model-down', state: chat(), answers: { modelsList: { ok: false, error: 'http://localhost:8080 is not answering. Check that the server is running.' } }, async run({ shot, click, wait }) { await click('.model-chip'); await wait(300); await shot(); } },
  { name: 'cx-model-none', state: chat(), answers: { providerGet: { ok: true, configured: false, model: '' } }, async run({ shot, click, wait }) { await click('.model-chip'); await wait(300); await shot(); } },
  { name: 'cx-mic-menu', state: chat(), async run({ shot, click, wait }) { await click('.mic-more'); await wait(300); await shot(); } },
  { name: 'cx-drop', state: chat(), async run({ js, shot, wait }) { await js(`(() => { const dt = new DataTransfer(); dt.items.add(new File(['x'], 'a.txt')); window.dispatchEvent(new DragEvent('dragover', { dataTransfer: dt, cancelable: true })); })()`); await wait(250); await shot(); } },
  { name: 'cx-draft-replaced', state: chat({ draft: 'Half a thought about time zones' }), async run({ js, shot, wait }) { await js(`window.__meccha.runAction('composer.focus')`); await js(`import('./js/composer.js').then((m) => m.fillComposer('Correct those rows, please.'))`); await wait(250); await shot(); } },
  // Voice
  {
    name: 'cx-voice',
    state: chat({ draft: 'In the importer, ' }),
    async run({ js, shot, wait, waitFor, key }) {
      await js(`void window.__meccha.runAction('composer.voice')`);
      await waitFor('window.__meccha.voice.active');
      await shot('1-start');
      await wait(1500);
      await shot('2-speaking');
      await wait(2200);
      await event(js, { type: 'state', state: 'listening' });
      await wait(900);
      await shot('3-pause');
      await key('Return');
      await wait(200);
      await shot('4-added');
    },
  },
  { name: 'cx-voice-home-added', state: base(), speed: 5, async run({ js, shot, wait, key }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(700); await key('Return'); await wait(200); await shot(); } },
  { name: 'cx-voice-home-small', size: small, state: base(), async run({ js, shot, wait }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(1700); await shot(); } },
  {
    name: 'cx-voice-states',
    size: middle,
    state: chat(),
    speed: 0.001,
    async run({ js, shot, wait }) {
      await js(`void window.__meccha.runAction('composer.voice')`);
      await wait(150);
      await event(js, { type: 'state', state: 'preparing' });
      await shot('1-opening');
      await event(js, { type: 'state', state: 'listening' });
      await event(js, { type: 'notice', kind: 'Quiet', message: 'The microphone is very quiet. Speak closer to it.' });
      await wait(400);
      await shot('2-notice');
      await event(js, { type: 'state', state: 'finishing' });
      await js('window.__meccha.voice.stopping = true');
      await shot('3-finishing');
      await event(js, { type: 'text', text: 'read plain dates as local' });
      await event(js, { type: 'error', message: 'The microphone was unplugged.', fix: 'Plug it in and start again.', text: 'read plain dates as local' });
      await wait(250);
      await shot('4-error');
    },
  },
  { name: 'cx-voice-nothing', state: chat(), speed: 0.001, async run({ js, shot, wait }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(150); await event(js, { type: 'final', text: '' }); await wait(250); await shot(); } },
  { name: 'cx-voice-cancel', state: chat({ draft: 'Keep this' }), async run({ js, shot, wait, key }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(1200); await key('Escape'); await wait(250); await shot(); } },
  {
    name: 'cx-voice-model',
    state: chat(),
    answers: needsModel,
    async run({ js, shot, wait }) {
      await js(`void window.__meccha.runAction('composer.voice')`);
      await wait(300);
      await shot('1-offer');
      await js(`Object.assign(window.__meccha.voice, { model: 'downloading', download: { startDone: 0, done: 212e6, total: 482e6, startedAt: Date.now() - 60000 } }); window.__meccha.emit('voice')`);
      await wait(350);
      await shot('2-downloading');
      await js(`Object.assign(window.__meccha.voice, { model: 'failed', modelError: { message: 'The connection was lost after 212 MB.', fix: 'Check your connection. The download goes on where it stopped.' } }); window.__meccha.emit('voice')`);
      await wait(250);
      await shot('3-failed');
      await js(`Object.assign(window.__meccha.voice, { model: 'ready' }); window.__meccha.emit('voice')`);
      await wait(250);
      await shot('4-ready');
    },
  },
  { name: 'cx-voice-model-small', size: small, state: base(), answers: needsModel, async run({ js, shot, wait }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(300); await shot(); } },
  {
    // Not a picture: what must hold when someone uses the box.
    name: 'cx-checks',
    state: chat({ draft: 'draft of the chat', draftFiles: files.slice(0, 1) }),
    speed: 5,
    async run({ js, wait, waitFor, type, key, click }) {
      const check = async (what, code) => {
        if (!(await js(code))) await js(`console.error(${JSON.stringify(`check failed: ${what}`)})`);
      };
      const value = `document.getElementById('input').value`;
      const tiles = `document.querySelectorAll('.file-tile').length`;
      await js(`window.m = window.__meccha; import('./js/composer.js').then((c) => { window.c = c; })`);
      await check('a draft comes back with its files', `${value} === 'draft of the chat' && ${tiles} === 1`);
      await js(`m.startNewChat()`);
      await check('home has its own draft', `${value} === '' && ${tiles} === 0`);
      await type('for home');
      await js(`m.openChat('x1')`);
      await check('the chat still has its draft', `${value} === 'draft of the chat'`);
      await js(`m.startNewChat()`);
      await check('home kept its draft', `${value} === 'for home'`);
      await js(`c.fillComposer('something else')`);
      await check('filled', `${value} === 'something else'`);
      await js(`[...document.querySelectorAll('.toast .btn')].pop().click()`);
      await check('Undo brings the draft back', `${value} === 'for home'`);
      // Switching while speaking: the words stay with their chat.
      await js(`m.openChat('x1'); void m.runAction('composer.voice')`);
      await waitFor(`${value}.includes('read plain')`);
      await js(`m.startNewChat()`);
      await wait(100);
      await check('home untouched by the words', `${value} === 'for home' && !m.voice.active`);
      await check('the words are in the draft of the chat', `m.state.chats.x1.draft.startsWith('draft of the chat read plain')`);
      await js(`document.getElementById('toasts').replaceChildren()`); // they lie above for a moment
      await check('nothing covers a control', `[...document.querySelectorAll('#composer button, #home-below button')].filter((b) => b.offsetWidth).every((b) => { const r = b.getBoundingClientRect(); return [0.25, 0.75].every((f) => b.contains(document.elementFromPoint(r.x + r.width * f, r.y + r.height * f))); })`);
      // Picking another folder takes the words along.
      await click('.folder-chip'); // with the mouse: nothing may lie over it
      await js(`[...document.querySelectorAll('.menu .menu-item')][1].click()`);
      await check('the draft moved with the folder', `m.state.activeWorkspace.endsWith('harbor-site') && ${value} === 'for home'`);
      // Sending, then recalling what was sent.
      await js(`document.querySelector('.send').click()`);
      await wait(150);
      await check('sent', `${value} === '' && m.currentChat().messages[0].text === 'for home' && !Object.keys(m.state.homeDrafts || {}).length`);
      await key('Up');
      await check('ArrowUp brings the last message back', `${value} === 'for home'`);
      await key('Down');
      await check('ArrowDown empties the box again', `${value} === ''`);
      await type('next one');
      await js(`document.querySelector('.send').click()`);
      await wait(100);
      await check('queued while a reply runs', `(m.currentChat().queue || []).length === 1`);
      await key('Escape');
      await waitFor('m.idle()');
      await check('Esc stopped it and kept the waiting message', `m.currentChat().messages[1].stopped && m.currentChat().queue.length === 1 && !document.querySelector('.queue-head').classList.contains('hidden')`);
      // "/": Esc closes, Enter takes, a full name is put in words, the rest stays.
      await js(`m.startNewChat(); document.getElementById('input').focus()`);
      await type('/exp');
      await wait(150);
      await key('Escape');
      await check('Esc closes the list and keeps the text', `!document.querySelector('.mention') && ${value} === '/exp'`);
      await js(`c.fillComposer('')`);
      await type('/exp');
      await wait(150);
      await js(`document.getElementById('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))`);
      await check('Enter takes the skill and sends nothing', `${value} === 'Use the expert skill: ' && !m.currentChat()`);
      const sends = async (typed, sent) => {
        await js(`m.startNewChat(); c.fillComposer(${JSON.stringify(typed)}); document.querySelector('.send').click(); document.querySelector('.send').click()`);
        await wait(200);
        await check(`${typed} is sent once, as: ${sent}`, `m.currentChat().messages.filter((x) => x.role === 'user').map((x) => x.text).join('|') === ${JSON.stringify(sent)} && !(m.currentChat().queue || []).length`);
        await js(`m.engine.stop()`);
        await waitFor('m.idle()');
      };
      await sends('/research tides', 'Use the research skill: tides');
      await sends('/something tides', '/something tides');
      // Files: the limit, a pasted picture, a spreadsheet's text.
      await js(`window.paste = (files, text) => { const d = new DataTransfer(); for (const f of files) d.items.add(f); if (text) d.setData('text/plain', text); document.getElementById('input').dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })); }; paste([new File([new Uint8Array(4)], 'image.png', { type: 'image/png' })])`);
      await wait(100);
      await check('a file with a path is attached', `${tiles} === 1`);
      await js(`(() => { const d = new DataTransfer(); for (let i = 0; i < 25; i += 1) d.items.add(new File(['x'], 'f' + i + '.txt')); window.dispatchEvent(new DragEvent('drop', { dataTransfer: d, cancelable: true })); })()`);
      await check('at most 20 files, and it says so', `${tiles} === 20 && [...document.querySelectorAll('.toast')].some((t) => t.textContent.includes('up to 20'))`);
      // The browser pastes by itself: then nothing is fetched a second time.
      await js(`window.native = 0; document.addEventListener('paste', (ev) => { native += 1; ev.preventDefault(); ev.stopImmediatePropagation(); }, true); document.getElementById('input').focus()`);
      await key('v', ['control']);
      await wait(120);
      await check('one paste, once', `(native === 1 && ${value} === '') || (native === 0 && ${value} === 'pasted text')`);
    },
  },
  { name: 'cx-send-key', state: chat({ draft: 'Correct those rows, please.' }), prefs: { sendKey: 'mod+enter' } },
  { name: 'cx-calm', state: chat(), prefs: { motion: 'reduced' }, async run({ js, shot, wait }) { await js(`void window.__meccha.runAction('composer.voice')`); await wait(2000); await shot(); } },
  {
    name: 'cx-focus',
    state: chat({ draft: 'Correct those rows, please.' }),
    async run({ shot, key, win }) {
      for (let i = 0; i < 2; i += 1) await key('Tab');
      await shot('1-mode');
      for (let i = 0; i < 4; i += 1) await key('Tab');
      await shot('2-send');
    },
  },
  { name: 'cx-large-text', state: chat({ draft: 'Correct those rows, please.' }), prefs: { textSize: 'large' } },
  { name: 'cx-empty-chat', state: withChat([user('What does this repository do?'), reply([text('It imports travel bookings and shows them in a calendar.')])], { title: 'What does this repository do?' }), sessions },
];
