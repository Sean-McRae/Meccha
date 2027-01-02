'use strict';

// The ninth part of the playtest: what one sees of the web while Meccha is
// there, and the small pictures beside closed rows. The web is made up
// (playtest-sites.js); the search page is opened by a browser of this computer.

const fs = require('node:fs');
const path = require('node:path');
const { nativeImage, shell } = require('electron');
const { startSites } = require('./playtest-sites.js');
const { outside } = require('./window.js');

/** A picture of its own: sky, sea and a sun. */
function paint(file, tint) {
  const [width, height] = [900, 600];
  const bytes = Buffer.alloc(width * height * 4);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const sun = Math.hypot(x - 640, y - 210) < 80;
      const [b, g, r] = sun ? [190, 235, 255] : y < 360 ? [200 - y / 5, 180, 120 + tint + y / 6] : [120, 90 + tint, 40];
      bytes.set([b, g, r, 255], (y * width + x) * 4);
    }
  }
  fs.writeFileSync(file, nativeImage.createFromBitmap(bytes, { width, height }).toPNG());
}

async function web({ win, js, call, get, until, shot, check, wait, project, numbers, standIn, configure }) {
  const text = (selector) => js(`(document.querySelector(${JSON.stringify(selector)}) || { innerText: '' }).innerText`);
  /** When something came true on the page, to the frame; null if it never does. */
  const when = (what, ms = 30000) => js(`new Promise((go) => { const is = () => { try { return ${what}; } catch { return false; } }; const over = (at) => { clearTimeout(late); clearInterval(looks); eyes.disconnect(); go(at); }; const eyes = new MutationObserver(() => is() && over(Date.now())); const late = setTimeout(() => over(null), ${ms}); const looks = setInterval(() => is() && over(Date.now()), 15); eyes.observe(document.body, { childList: true, subtree: true, attributes: true, characterData: true }); if (is()) over(Date.now()); })`);
  /** A click of the mouse in the middle of it, as a person makes one. */
  const click = async (selector) => {
    const at = await js(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return null; el.scrollIntoView({ block: 'nearest' }); const r = el.getBoundingClientRect(); const z = ${win.webContents.getZoomFactor()}; const [x, y] = [r.x + r.width / 2, r.y + r.height / 2]; return { x: Math.round(x * z), y: Math.round(y * z), free: el.contains(document.elementFromPoint(x, y)) }; })()`);
    if (!at || !at.free) return false;
    for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, x: at.x, y: at.y, button: 'left', clickCount: 1 });
    return true;
  };
  const both = async (name) => {
    for (const theme of ['light', 'dark']) {
      await call('setPref', 'theme', theme);
      await shot(`${name}-${theme}`);
    }
  };
  // Nothing of this run opens a program of the person.
  const { openPath } = shell;
  const opened = [];
  shell.openPath = async (file) => { opened.push(file); return ''; };

  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');

  // ── Pictures ──
  paint(path.join(project(), 'sea.png'), 0);
  paint(path.join(project(), 'shore.png'), 60);
  await call('createChat');
  await call('engine.send', 'PLAY: pictures');
  await until(`last.done && m.replyText().includes('PICTURES-SEEN')`);
  const line = '.work-line';
  const small = '.pic.line';
  check('a small picture stands beside the closed row', await until(`(() => { const i = document.querySelector('${small} img'); return i && i.naturalWidth > 0 && i.getClientRects().length > 0 && document.querySelector('${line}').getAttribute('aria-expanded') === 'false'; })()`, 8000), await get('last'));
  await both('web-1-closed-row');
  const pressed = Date.now();
  const grows = when(`document.querySelector('.large-sheet:not([hidden]) img').naturalWidth === 900 && document.querySelector('.large-sheet').getBoundingClientRect().width > 300`, 8000);
  check('it can be clicked', await click(small));
  const large = await grows;
  check('a click on it shows it large', !!large && (await js(`document.querySelector('${line}').getAttribute('aria-expanded') === 'false'`)) && !opened.length, [await text('dialog'), opened]);
  if (large) numbers.pictureLargeMs = large - pressed;
  await wait(400);
  await both('web-2-large');
  win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
  win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'Escape' });
  check('Esc closes it', await until(`!document.querySelector('dialog')`, 3000));
  await click(line);
  check('the row opens to its steps', await until(`document.querySelectorAll('.work-step').length === 2`, 3000), await text('.work'));
  await click('.work-step-main');
  await until(`document.querySelector('.work-step-picture') && document.querySelector('.work-step-picture').naturalWidth > 0`, 5000);
  await wait(400);
  await shot('web-3-opened-row');
  await click('.work-step-picture');
  await wait(500);
  check('the picture inside leads to the file, beside the chat', (await until(`document.querySelector('.made-title').textContent === 'sea.png' && document.querySelector('.made-picture img').naturalWidth === 900`, 5000)) && !opened.length, await text('#panel'));
  await call('emit', 'panel', { open: true, focus: {} });
  await call('emit', 'panel', { open: false });

  await onTheWeb();
  shell.openPath = openPath;

  async function onTheWeb() {
    const sites = await startSites();
    const before = Object.fromEntries(Object.keys(sites.env).map((name) => [name, process.env[name]]));
    Object.assign(process.env, sites.env);
    const card = '#panel .web-card';
    const words = `document.querySelector('${card} .web-words').textContent`;
    const state = `document.querySelector('${card} .web-state').textContent`;
    const body = `document.querySelector('${card} .web-body')`;
    const yes = async () => {
      // An address of this computer may be asked about, once.
      if (await get('chat.asks.length > 0')) await js(`(() => { const b = [...document.querySelectorAll('#transcript button, #composer button')].find((x) => /^Yes/.test(x.textContent.trim()) && x.getClientRects().length); if (b) b.click(); })()`);
    };
    const asking = setInterval(() => yes().catch(() => {}), 300);
    try {
      // A search that this program is told of by a service.
      configure({ research: { searxng_url: sites.base, backends: ['searxng'] } });
      await call('createChat');
      await js(`window.__meccha.emit('panel', { open: true }); 1`);
      const begun = Date.now();
      const asked = when(`${words} === 'harbor hours public holidays' && ${state} === 'Searching'`);
      const found = when(`${body}.querySelectorAll('.web-result').length === 3`);
      const closed = when(`${state} === 'Blocked'`);
      const opening = when(`${words}.endsWith('/hours') && ${state} === 'Opening' && ${body}.innerText.includes('Opening the page')`);
      const read = when(`[...${body}.querySelectorAll('mark')].some((x) => x.textContent.includes('opens at nine'))`);
      await call('engine.send', `PLAY: web ${sites.base}`);
      check('the search is seen as it is asked', !!(await asked), await text('#panel'));
      numbers.webAskedMs = (await asked) - begun;
      check('its results come in', !!(await found) && (await js(`${body}.innerText.includes('The gate of the harbor')`)), await text('#panel'));
      numbers.webResultsShownMs = (await found) - sites.sent['/search'];
      await both('web-4-results');
      check('a page that turns Meccha away says so', !!(await closed), await text('#panel'));
      check('a page is seen being opened', !!(await opening), await text('#panel'));
      check('then its text, with what was taken marked', !!(await read) && (await js(`(() => { const b = ${body}.getBoundingClientRect(); const r = [...${body}.querySelectorAll('mark')].find((x) => x.textContent.includes('opens at nine')).getBoundingClientRect(); return !${body}.querySelector('script, iframe, img') && r.width > 0; })()`)), await text('#panel'));
      numbers.webPageShownMs = (await read) - sites.sent['/hours'];
      check('the work went on beside it', await until(`last.done && !last.error && m.replyText().includes('WEB-DONE: at nine')`), await get('last'));
      const inSight = await when(`(() => { const b = ${body}.getBoundingClientRect(); const r = [...${body}.querySelectorAll('mark')].map((x) => x.getBoundingClientRect()); return r.some((x) => x.top < b.bottom && x.bottom > b.top); })()`, 4000);
      check('what was taken is in sight', !!inSight, await js(`[${body}.scrollTop, ${body}.scrollHeight, ${body}.querySelectorAll('mark').length]`));
      if (inSight) numbers.webTakenInSightMs = inSight - sites.sent['/hours'];
      await wait(500);
      check('the way so far stands below: the search, the failure and what came instead', await js(`(() => { const all = [...document.querySelectorAll('#panel .web-step')].map((x) => x.innerText.replace(/\\s+/g, ' ')); return all.length === 3 && all.some((x) => x.includes('Blocked, went on with 127.0.0.1')) && all.some((x) => x.includes('harbor hours public holidays')); })()`), await text('#panel .web-trail'));
      await both('web-5-page');
      await click(`${card} .web-open`);
      await wait(300);
      check('its address opens in the own browser of the person', outside.at(-1) === `${sites.base}/hours`, outside);
      await click(`${card} .icon-btn`);
      check('all of it can be seen large', await until(`!!document.querySelector('dialog.web-large .web-card')`, 3000));
      await wait(600);
      await both('web-6-large');
      win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
      win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'Escape' });
      await until(`!document.querySelector('dialog')`, 3000);

      if (standIn) return; // it has no browser

      // A search on a page, as Meccha does it where nothing is set up.
      configure();
      await call('createChat');
      await js(`window.__meccha.emit('panel', { open: true }); 1`);
      await call('engine.send', 'PLAY: look it up');
      check('a search page is read in its own browser', await until(`last.done && !last.error && m.replyText().includes('LOOKED-UP: 3 places')`, 60000), [await get('last'), sites.turnedAway]);
      // The picture is made beside the work, so it may come after the reply.
      check('and its picture stands small in the panel', await until(`(document.querySelector('${card} .web-bar .pic:not([hidden]) img') || {}).naturalWidth > 0`, 15000), await get('last'));
      await both('web-7-search-page');
      await click(`${card} .web-bar .pic`);
      check('and large after a click', await until(`(document.querySelector('.large-sheet:not([hidden]) img') || {}).naturalWidth > 600`, 5000), await text('dialog'));
      await wait(400);
      await shot('web-8-search-page-large');
      win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
      win.webContents.sendInputEvent({ type: 'keyUp', keyCode: 'Escape' });
      await until(`!document.querySelector('dialog')`, 3000);
      check('no page of it was asked of the real web', sites.turnedAway.every((url) => !/harbor|127\.0\.0\.1/.test(url)), sites.turnedAway);
    } finally {
      clearInterval(asking);
      configure();
      for (const [name, value] of Object.entries(before)) {
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
      }
      sites.close();
    }
  }
}

module.exports = { web };
