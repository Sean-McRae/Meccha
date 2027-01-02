'use strict';

// The files Meccha made: their names in a reply, the row under it, and the
// Files side of the panel with one of them open.

const { ATLAS, now, sessions, withChat, tool, text, user, reply } = require('./fixtures.js');

const at = (rel) => `${ATLAS}\\${rel.replace(/\//g, '\\')}`;
const file = (rel, ago, show, more = {}) => ({ path: /^[A-Z]:/.test(rel) ? rel : at(rel), kind: 'file', size: 4200, at: now - ago, born: now - ago, show, ...more });
const REPORT = '# What we found\n\nThe importer read plain dates as **midnight UTC**. Full notes are in `docs/STATE.md`.\n\n| Import | Rows | Affected |\n| --- | ---: | ---: |\n| February | 1,204 | 311 |\n| March | 986 | 270 |\n\n## What is left\n\n- Correct the rows that are already there\n- Tell the two hotels\n';
const made = [
  file('writeups/final-report-2026-03-14.md', 30e3, 'text', { text: REPORT, cut: false }),
  file('docs/STATE.md', 40e3, 'text', { text: '# State\n\nAll checks pass.\n' }),
  file('out/walkthrough.mp4', 50e3, 'video', { size: 18400000, url: 'meccha-media://file/none' }),
  file('out/before-and-after.png', 55e3, 'image', { size: 212000 }),
  file('src/dates.ts', 60e3, 'text', { text: "const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n\nexport function parseDate(text: string) {\n  const plain = PLAIN.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n  return new Date(text);\n}\n", born: now - 9e9 }),
  file('data/affected-rows.csv', 62e3, 'text', { text: 'id,day\n1,2026-03-01\n' }),
  file('data/evidence', 64e3, 'none', { kind: 'folder', count: 128, size: 0 }),
  file('C:\\Users\\Robin\\Desktop\\summary.docx', 66e3, 'none', { size: 88000 }),
];
const chat = [
  user('Write up what was wrong with the dates, with a short video of the fix.'),
  reply([
    tool('Edit', { file_path: at('src/dates.ts'), old_string: 'a', new_string: 'b' }, 'Updated src/dates.ts'),
    tool('Bash', { command: 'node film.js', description: 'Record the walkthrough' }, 'Saved'),
    text('All of it is written down.\n\n- `docs/STATE.md`: what holds now, and what is open\n- writeups/final-report-2026-03-14.md: the full report, with the numbers\n- The film is **out/walkthrough.mp4**, the pictures lie in `out/`\n\nThe old notes in `docs/nowhere.md` are not needed any more.'),
  ], { startedAt: now - 120e3, endedAt: now - 20e3 }),
];
const must = async (s, code, words) => { if (!(await s.js(code))) throw new Error(words); };
const press = (s, selector, words) => s.js(`[...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.textContent.includes(${JSON.stringify(words)})).click()`);
const scene = (name, run, more = {}) => ({ name, state: withChat(chat), sessions, answers: { made, ...more.answers }, ...(more.size ? { size: more.size } : {}), run: async (s) => { for (let i = 0; i < 40 && !(await s.js(`!!document.querySelector('.reply-files')`)); i += 1) await s.wait(100); await s.wait(400); await run(s); } });

module.exports = [
  scene('files-reply', async (s) => {
    const refs = await s.js(`[...document.querySelectorAll('#transcript .file-ref')].map((e) => e.textContent).join('|')`);
    if (refs !== 'docs/STATE.md|writeups/final-report-2026-03-14.md|out/walkthrough.mp4|out/') throw new Error(`names that lead somewhere: ${refs}`);
    await must(s, `document.querySelector('.reply-files').textContent.startsWith('Made 7 files') && document.querySelector('.reply-files .file-chip').textContent === 'walkthrough.mp4'`, 'the row under the reply');
    await s.shot();
  }),
  scene('files-read', async (s) => {
    await press(s, '#transcript .file-ref', 'final-report');
    await s.wait(500);
    await must(s, `document.querySelector('.made-page h3').textContent === 'What we found'`, 'the report is not shown');
    await s.shot('1-report');
    await press(s, '.made-page .file-ref', 'STATE.md');
    await s.wait(400);
    await must(s, `document.querySelector('.made-title').textContent === 'STATE.md'`, 'a name inside a file leads nowhere');
    await s.js(`document.querySelector('.made-scroll').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`);
    await s.wait(200);
    await must(s, `!document.getElementById('panel').classList.contains('hidden') && document.querySelectorAll('.made-row').length === 8`, 'Esc does not lead back to the list');
    await s.shot('2-list');
    await press(s, '.made-main', 'dates.ts');
    await s.wait(300);
    await s.shot('3-code');
    await s.js(`document.querySelector('.made-head button').click()`);
    await press(s, '.made-main', 'before-and-after');
    await s.wait(500);
    await s.shot('4-picture');
    await s.js(`document.querySelector('.made-head button').click()`);
    await press(s, '.made-main', 'summary.docx');
    await s.wait(300);
    await s.shot('5-other');
    await press(s, '.panel-tab', 'Activity');
    await s.wait(200);
    await must(s, `document.querySelectorAll('.act-item').length > 0 && document.querySelector('.made-scroll').classList.contains('hidden')`, 'the activity does not come back');
  }),
  scene('files-narrow', async (s) => { await s.js(`window.__meccha.runAction('files.show')`); await s.wait(500); await s.shot(); }, { size: '760x760' }),
  scene('files-none', async (s) => { await s.js(`window.__meccha.runAction('files.show')`); await s.wait(500); await s.shot(); }, { answers: { made: [] } }),
];
