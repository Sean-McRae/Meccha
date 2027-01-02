'use strict';

// Files with the real program: what it writes itself and what a command of its
// leaves behind is found, named in the reply, and shown without leaving the
// window; a film plays. Nothing of this run opens a program of the person.

const fs = require('node:fs');
const path = require('node:path');
const { shell } = require('electron');

// The smallest paper there is: one page with one line.
const PAPER = '%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>endobj\n4 0 obj<</Length 44>>stream\nBT /F1 24 Tf 40 100 Td (High tide at six) Tj ET\nendstream endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n';

// A second of a moving square, recorded in the page itself.
const FILM = `new Promise((go, fail) => {
  const canvas = Object.assign(document.createElement('canvas'), { width: 160, height: 90 });
  const pen = canvas.getContext('2d');
  const record = new MediaRecorder(canvas.captureStream(25), { mimeType: 'video/webm;codecs=vp8' });
  const parts = [];
  let x = 0;
  const draws = setInterval(() => { pen.fillStyle = '#123'; pen.fillRect(0, 0, 160, 90); pen.fillStyle = '#7fd'; pen.fillRect(x += 4, 30, 30, 30); }, 40);
  record.ondataavailable = (ev) => parts.push(ev.data);
  record.onerror = (ev) => fail(ev.error);
  record.onstop = async () => { clearInterval(draws); go([...new Uint8Array(await new Blob(parts).arrayBuffer())]); };
  record.start();
  setTimeout(() => record.stop(), 1200);
})`;

async function files({ win, js, call, get, until, shot, check, project }) {
  const real = { openPath: shell.openPath, showItemInFolder: shell.showItemInFolder };
  const opened = [];
  // The machine may write the same folder in two ways (RUNNER~1).
  const from = (file) => path.relative(fs.realpathSync.native(project()), fs.realpathSync.native(file)).replace(/\\/g, '/');
  shell.openPath = async (file) => { opened.push(['open', from(file)]); return ''; };
  shell.showItemInFolder = (file) => opened.push(['show', from(file)]);
  try {
    fs.writeFileSync(path.join(project(), 'film.bin'), Buffer.from(await js(FILM)));
    fs.writeFileSync(path.join(project(), 'film.js'), "const fs = require('fs');\nfs.mkdirSync('out', { recursive: true });\nfs.writeFileSync('out/clip.webm', fs.readFileSync('film.bin'));\nfs.writeFileSync('out/tide.csv', 'hour,metres\\n6,1.2\\n');\nfs.writeFileSync('out/paper.pdf', fs.readFileSync('paper.bin'));\n");
    fs.writeFileSync(path.join(project(), 'paper.bin'), PAPER);
    await new Promise((r) => setTimeout(r, 300)); // these are not Meccha's
    await call('openWorkspace', project());
    await call('setPermissionMode', 'bypassPermissions');
    await call('createChat');
    await call('engine.send', 'PLAY: files');
    await until(`last.done && m.replyText().includes('FILES-MADE')`, 60000);
    const chips = `[...document.querySelectorAll('.msg-assistant:last-of-type .reply-files .file-chip, .reply-files .file-chip')].map((c) => c.textContent)`;
    check('under the reply stand the files it made, also those of a command', await until(`['clip.webm', 'STATE.md', 'tide.csv', 'paper.pdf'].every((n) => ${chips}.includes(n)) && !${chips}.includes('film.js')`, 15000), await js(chips));
    const refs = `[...document.querySelectorAll('#transcript .file-ref')].map((e) => e.textContent)`;
    check('the names in the reply can be clicked, one of no file cannot', await until(`JSON.stringify(${refs}) === '["docs/STATE.md","out/clip.webm","out/"]'`, 10000), await js(refs));
    const click = (words) => js(`[...document.querySelectorAll('#transcript .file-ref')].find((e) => e.textContent === ${JSON.stringify(words)}).click(); 1`);
    await shot('files-1-reply');

    await click('docs/STATE.md');
    check('a click shows what is in it, beside the chat', await until(`document.querySelector('#panel .made-page h3')?.textContent === 'How it stands' && document.querySelector('.made-title')?.textContent === 'STATE.md'`, 8000), await js(`document.getElementById('panel').innerText`));
    check('with the whole way to it', (await js(`document.querySelector('.made-path').textContent`)).replace(/\\/g, '/').endsWith('/docs/STATE.md'));
    await shot('files-2-words');
    await click('out/clip.webm');
    const film = `document.querySelector('#panel .made-body video')`;
    check('a film is there to be played', await until(`${film}?.readyState >= 1 && ${film}.videoWidth === 160`, 15000), await js(`(() => { const v = ${film}; return v ? [v.readyState, v.videoWidth, v.error && v.error.message] : document.querySelector('.made-body').innerText; })()`));
    check('and plays', await js(`(async () => { const v = ${film}; v.muted = true; await v.play(); await new Promise((r) => setTimeout(r, 400)); return v.currentTime > 0; })()`).catch((err) => String(err)) === true);
    await shot('files-3-film');

    await js(`[...document.querySelectorAll('.made-acts button')].find((b) => b.textContent === 'Open').click(); [...document.querySelectorAll('.made-acts button')].find((b) => b.textContent === 'Show in folder').click(); document.querySelector('.made-head button').click(); 1`);
    const rows = `[...document.querySelectorAll('.made-group')].map((g) => [g.getAttribute('aria-label'), ...[...g.querySelectorAll('.made-name')].map((n) => n.textContent).sort()].join(' ')).sort()`;
    check('the list has them by folder', await until(`JSON.stringify(${rows}) === '["docs STATE.md","out clip.webm paper.pdf tide.csv"]'`, 8000), await js(rows));
    await js(`[...document.querySelectorAll('.made-main')].find((b) => b.textContent.includes('paper.pdf')).click(); 1`);
    const seen = () => win.webContents.mainFrame.framesInSubtree.filter((f) => f.url.startsWith('meccha-media:')).length;
    for (let i = 0; i < 60 && seen() < 2; i += 1) await new Promise((r) => setTimeout(r, 200));
    check('a PDF is shown in its viewer', seen() === 2, win.webContents.mainFrame.framesInSubtree.map((f) => f.url));
    await shot('files-5-paper');
    await click('out/');
    for (let i = 0; i < 40 && opened.length < 3; i += 1) await new Promise((r) => setTimeout(r, 100));
    // The first two are pressed at once: either may come first.
    check('Open, Show in folder and a click on a folder do what they say', JSON.stringify([...opened].sort()) === '[["open","out"],["open","out/clip.webm"],["show","out/clip.webm"]]', opened);
    await shot('files-4-list');
    await call('emit', 'panel', { open: false });
    await get('1');
  } finally {
    Object.assign(shell, real);
  }
}

module.exports = { files };
