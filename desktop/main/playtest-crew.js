'use strict';

// The eighth part of the playtest: helpers and a background command, as the
// person sees them: how many, whose, the whole session of one while it works,
// a word to it, a stop, and all of it again when the chat is opened later.

const fs = require('node:fs');
const path = require('node:path');

const TIDE = "let n = 0;\nsetInterval(() => console.log(`tide ${++n}`), 150);\nsetTimeout(() => process.exit(), 120000);\n";

async function crew({ win, js, call, get, until, shot, check, wait, project, numbers, breakDown, standIn }) {
  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');
  fs.writeFileSync(path.join(project(), 'tide.js'), TIDE);
  fs.writeFileSync(path.join(project(), 'pause.js'), 'setTimeout(() => {}, 900);\n');
  const text = (selector) => js(`(document.querySelector(${JSON.stringify(selector)}) || { textContent: '' }).textContent`);
  const page = `document.querySelector('.transcript-column').innerText`;
  const row = (title) => `[...document.querySelectorAll('#panel .act-item.two')].find((r) => r.querySelector('.act-title').textContent === ${JSON.stringify(title)})`;
  const press = (what) => js(`(() => { const el = ${what}; if (el) el.click(); return !!el; })()`);
  const open = (title) => press(`(${row(title)} || document.createElement('i')).querySelector('.act-main')`);
  const title = (words) => `document.querySelector('.look-title').textContent === ${JSON.stringify(words)}`;
  const bubbles = `[...document.querySelectorAll('#transcript .bubble-text')].map((b) => b.textContent)`;
  const panel = () => js(`document.querySelector('#panel').innerText`);

  /** A picture in light and in dark. */
  const both = async (name) => {
    for (const theme of ['light', 'dark']) {
      await call('setPref', 'theme', theme);
      await wait(400); // the colours change slowly
      await shot(`${name}-${theme}`);
    }
  };

  await call('createChat');
  check('nothing is counted while nobody works', !(await js(`[...document.querySelectorAll('.crew-count, .side-crew')].some((el) => el.getClientRects().length)`)));
  const begun = Date.now();
  await call('engine.send', 'PLAY: crew');
  check('the message box counts them', await until(`/^4 helpers, 1 job$/.test((document.querySelector('#composer .crew-count') || {}).textContent)`, 30000), [await text('#composer .crew-count'), await get('chat.live')]);
  numbers.crewCountedMs = Date.now() - begun;
  check('and the sidebar', await until(`/^41/.test(([...document.querySelectorAll('.side-crew')].find((el) => el.getClientRects().length) || {}).textContent)`, 5000), await text('.side-crew'));
  await press(`document.querySelector('#composer .crew-count')`);
  check('a click shows who works', await until(`!!${row('Look at the harbor')} && !!${row('Count the boats')} && !!${row('Watch the tide')}`, 8000), await panel());
  check('one stands under the one that started it', await js(`(() => { const all = [...document.querySelectorAll('#panel .act-item.two')]; const at = all.indexOf(${row('Look at the harbor')}); const under = ${row('Measure the pier')}; return !!under && all[at + 1] === under && under.getBoundingClientRect().height > 0 && parseFloat(getComputedStyle(under).paddingLeft) > parseFloat(getComputedStyle(all[at]).paddingLeft); })()`), await panel());
  await both('crew-1-panel');

  // The whole session of one, while it works.
  const opening = Date.now();
  await open('Count the boats');
  check('its session opens with what it was asked', await until(`${title('Count the boats')} && ${bubbles}[0] === 'PLAY: crew boats'`, 8000), [await text('.look-title'), await js(bubbles)]);
  numbers.crewSessionMs = Date.now() - opening;
  check('with its steps', await until(`document.querySelectorAll('#transcript .work').length > 0`, 10000), await js(page));
  await js(`window.__meccha.runAction('thoughts.toggle'); 1`);
  check('and its thoughts, without a click', await until(`${page}.includes('Boats are counted from the pier')`, 10000), await js(page));
  await both('crew-2-session');
  await js(`document.querySelector('.look-input').focus(); 1`);
  await win.webContents.insertText('Count the red ones too');
  await press(`document.querySelector('.look-line .btn')`);
  check('it hears what is said to it, once', await until(`${bubbles}.filter((b) => b === 'Count the red ones too').length === 1 && document.querySelector('.look-waiting').classList.contains('hidden')`, 20000), await js(page));
  check('and does it', await until(`${page}.includes('BOATS-3 AND-RED')`, 30000), await js(page));
  check('nothing it was told by Meccha stands there as if a person had said it', JSON.stringify(await js(bubbles)) === JSON.stringify(['PLAY: crew boats', 'Count the red ones too']) && !(await js(page)).includes('work_goes_on'), await js(bubbles));
  check('and its answer once', (await js(page)).split('BOATS-3 AND-RED').length === 2, await js(page));
  await both('crew-3-said');

  // One is stopped, the others go on.
  await open('Watch the tide');
  await until(title('Watch the tide'), 5000);
  await press(`[...document.querySelectorAll('.look-bar .btn')].find((b) => b.textContent === 'Stop' && b.getClientRects().length)`);
  check('one is stopped', await until(`chat.live.agents.some((a) => a.description === 'Watch the tide' && !a.running && a.ended === 'stopped')`, 10000), await get('chat.live.agents'));
  check('and stands there as stopped, not as failed', await until(`/^Stopped/.test(${row('Watch the tide')}.querySelector('.act-under').textContent) && !document.querySelector('.act-section[aria-label=Helpers] .act-head-side').textContent.includes('failed')`, 8000), await panel());
  check('and the reply goes on without it', await until(`last.done && !last.error && !last.stopped && m.replyText().includes('CREW-BACK')`, 40000), await get('last'));
  await js(`window.__meccha.runAction('thoughts.toggle'); document.activeElement.blur(); document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); 1`);
  check('Esc leads back to the chat', await until(`document.querySelector('#look').classList.contains('hidden') && ${bubbles}[0] === 'PLAY: crew' && ${page}.includes('CREW-BACK')`, 5000), await js(page));
  check('only the command is counted now', await until(`document.querySelector('#composer .crew-count').textContent === '1 job'`, 8000), [await text('#composer .crew-count'), await get('chat.live')]);

  // All the command printed, as it comes.
  await js(`window.__meccha.runAction('panel.show', 'background'); 1`);
  await open('node tide.js');
  check('all of its output is there, from the first line', await until(`/^tide 1\\n/.test(document.querySelector('.look-log').textContent.replace(/\\r/g, ''))`, 8000), (await text('.look-log')).slice(0, 300));
  const seen = (await text('.look-log')).length;
  check('and goes on', await until(`document.querySelector('.look-log').textContent.length > ${seen + 20}`, 8000));
  const lines = (await text('.look-log')).match(/\d+/g).map(Number);
  check('no line is missing or there twice', lines.every((n, i) => n === i + 1), lines.slice(0, 80));
  await both('crew-4-output');
  await press(`[...document.querySelectorAll('.look-bar .btn')].find((b) => b.textContent === 'Stop' && b.getClientRects().length)`);
  check('it is stopped, and nobody is counted', await until(`!chat.live.tasks.some((t) => t.status === 'running') && ![...document.querySelectorAll('.crew-count, .side-crew')].some((el) => el.getClientRects().length)`, 10000), await get('chat.live.tasks'));

  // The stand-in keeps no sessions.
  if (standIn) return;

  // Another day: the program is gone, the window begins anew.
  await until('m.idle()', 10000);
  await wait(1500);
  breakDown(await get('chat.id'));
  const loaded = new Promise((resolve) => win.webContents.once('did-finish-load', resolve));
  win.webContents.reload();
  await loaded;
  await until('document.documentElement.dataset.ready !== undefined');
  await until(`!!chat && ${page}.includes('CREW-BACK')`);
  await js(`window.__meccha.runAction('panel.show', 'agents'); 1`);
  check('later they are all there still', await until(`['Look at the harbor', 'Measure the pier', 'Count the boats', 'Watch the tide'].every((t) => [...document.querySelectorAll('#panel .act-title')].some((el) => el.textContent === t))`, 15000), await panel());
  check('no number of the program stands with a report', !(await panel()).includes('agent_id'), await panel());
  check('and the command says how it ended', /Print the tide\s+Stopped/.test(await panel()), await panel());
  await open('Count the boats');
  check('with the whole session, read from the files', await until(`${title('Count the boats')} && ${page}.includes('BOATS-3 AND-RED')`, 10000), await js(page));
  check('as it was: the order, what was said, one answer', JSON.stringify(await js(bubbles)) === JSON.stringify(['PLAY: crew boats', 'Count the red ones too']) && (await js(page)).split('BOATS-3 AND-RED').length === 2, [await js(bubbles), await js(page)]);
  check('and nothing can be said to one that has ended', await js(`document.querySelector('.look-tell').classList.contains('hidden')`));
  await both('crew-5-later');
}

module.exports = { crew };
