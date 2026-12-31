'use strict';

// The small pictures beside closed rows, and one picture large over the chat.

const { ATLAS, HOME, now, tool, text, thinking, user, reply, withChat } = require('./fixtures.js');

const VIEWS = `${HOME}\\.meccha\\projects\\atlas\\x1\\views`;
const view = (n, fields = {}) => ({ source: 'browser', path: `${VIEWS}\\${n}.png`, width: 1440, height: 900, pointer: null, click: false, what: '', app: '', window: null, wait: '', at: now - 60e3 * (30 - n), ...fields });
const look = (n, what, fields = {}) => tool('Browser', { action: 'click', index: n }, 'Clicked.', { views: [view(n, { what, pointer: [1300, 826], click: true, ...fields })] });
const PHOTO = '<svg xmlns="http://www.w3.org/2000/svg" width="900" height="1200"><defs><linearGradient id="g" x2="0" y2="1"><stop stop-color="#e9c9a1"/><stop offset="1" stop-color="#7d9aa8"/></linearGradient></defs><rect width="900" height="1200" fill="url(#g)"/><circle cx="640" cy="300" r="90" fill="#fff3d6"/><path d="M0 820l220-240 170 170 160-210 350 330v330H0z" fill="#4d6a62"/><path d="M0 1000l300-150 260 130 340-170v390H0z" fill="#2f4744"/></svg>';
const TALK = [
  user('Check that the bookings show on the right day now, and make a picture for the news.'),
  reply([
    thinking('I look at the page first.'),
    look(1, 'Open “Bookings”', { pointer: null, click: false }),
    look(2, 'Click “March”'),
    look(3, 'Click “Save”'),
    tool('Bash', { command: 'npm test' }, '41 passed', {}),
    text('The bookings are on the right day in the table. Next is the picture.'),
    tool('Generate', { name: 'harbour.png' }, 'Made a picture.', { views: [view(4, { source: 'step', width: 900, height: 1200 })] }),
    text('That is the harbour at dusk.'),
    tool('Read', { file_path: `${ATLAS}\\shots\\month.png` }, 'Image shots/month.png: PNG, 1440x900 pixels, 81234 bytes. Shown below.'),
    tool('Agent', { description: 'Look at the page on a phone', prompt: 'Look.' }, 'It fits.', { views: [view(5, { helper: 'Look at the page on a phone', agentId: 's-1', what: 'Scroll down' }), view(6, { helper: 'Look at the page on a phone', agentId: 's-1', what: 'Click “Day”' })] }),
    text('All of it fits, on the phone too.'),
    tool('mcp__design__get_frame', { frame: 'Month' }, 'Frame Month', { views: [view(7, { source: 'step' })] }),
  ]),
];
const answers = { pictures: { [`${VIEWS}\\4.png`]: PHOTO } };
const must = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(`${else_}; the focus is on ${await s.js('document.activeElement.outerHTML.slice(0, 200)')}`);
};
const ready = (s, n) => s.waitFor(`[...document.querySelectorAll('.pic:not([hidden]) img')].filter((i) => !i.hidden && i.naturalWidth).length >= ${n}`);
const SIZES = ['1320x860', '720x520'];

module.exports = [
  ...SIZES.map((size) => ({
    name: `pic-rows-${size.split('x')[0]}`, state: withChat(TALK), answers, size,
    async run(s) {
      await ready(s, 3);
      await must(s, `document.querySelectorAll('.work-line .pic, .work-step-main .pic').length === 0`, 'A button must not stand in a button');
      await must(s, `[...document.querySelectorAll('.pic:not([hidden]) .pic-more')].map((e) => e.textContent).join() === '+2,,+2,'`, 'How many more there are');
      await s.shot();
      await s.js(`document.querySelector('.work-line').click()`);
      await ready(s, 6);
      await must(s, `document.querySelector('.work-line').getAttribute('aria-expanded') === 'true' && !document.querySelector('dialog')`, 'The row opens its steps and nothing else');
      await s.wait(300);
      await s.shot('open');
    },
  })),
  ...SIZES.map((size) => ({
    name: `pic-large-${size.split('x')[0]}`, state: withChat(TALK), answers, size,
    async run(s) {
      await ready(s, 3);
      await s.js(`window.opened = []; window.tall = document.querySelector('.transcript-scroll').scrollHeight`);
      await s.click('.pic');
      await s.wait(110);
      await s.shot('growing');
      await s.waitFor(`document.querySelector('.large-sheet:not([hidden]) img').naturalWidth === 1440`);
      await s.wait(400);
      await s.shot();
      await must(s, `document.querySelector('.work-line').getAttribute('aria-expanded') === 'false'`, 'The small picture must not open the row');
      await must(s, `document.querySelector('.large-count').textContent === '3 of 8' && document.querySelector('.large-words').textContent === 'Clicked Save in the browser'`, 'It says which one it is');
      await s.key('Right');
      await s.waitFor(`document.querySelector('.large-sheet img').naturalWidth === 900`);
      await s.wait(100);
      await s.shot('next');
      await s.key('End');
      await s.wait(100);
      await must(s, `document.querySelector('.large-count').textContent === '8 of 8'`, 'End goes to the newest');
      await s.key('1');
      await s.wait(100);
      const pixels = await s.js(`document.querySelector('.large-sheet').getBoundingClientRect().width * devicePixelRatio`);
      if (Math.abs(pixels - 1440) > 1.5) throw new Error(`Real pixels are ${pixels} wide`);
      await s.shot('pixels');
      await s.key('0');
      await s.key('Escape');
      await s.waitFor(`!document.querySelector('dialog')`);
      await must(s, `document.activeElement.matches('.pic')`, 'The keyboard goes back to the small picture');
      await must(s, `document.querySelector('.transcript-scroll').scrollHeight === window.tall`, 'Nothing moved');
      // A click on it closes, two come nearer.
      await s.key('Space');
      await s.waitFor(`document.querySelector('.large-sheet:not([hidden])')`);
      await s.wait(400);
      await s.click('.large-stage');
      await s.click('.large-stage', { count: 2 });
      await s.wait(400);
      await must(s, `!!document.querySelector('.large-stage.near')`, 'Two clicks show it nearer');
      await s.click('.large-stage');
      await s.waitFor(`!document.querySelector('dialog')`);
    },
  })),
  {
    name: 'pic-hands', state: withChat(TALK), answers, prefs: { motion: 'reduced' },
    async run(s) {
      const box = () => s.js(`(({ x, y, width }) => ({ x, y, width }))(document.querySelector('.large-sheet').getBoundingClientRect())`);
      const mouse = (type, x, y, more = {}) => s.win.webContents.sendInputEvent({ type, x: Math.round(x * s.zoom), y: Math.round(y * s.zoom), button: 'left', clickCount: 1, ...more });
      await ready(s, 3);
      await s.click('.pic');
      await s.waitFor(`document.querySelector('.large-sheet:not([hidden])')`);
      await must(s, `document.querySelector('.large-sheet').getAnimations().length === 0`, 'With less motion it is there at once');
      const whole = await box();
      mouse('mouseMove', 300, 200);
      for (let i = 0; i < 4; i += 1) mouse('mouseWheel', 300, 200, { deltaX: 0, deltaY: 120, canScroll: true });
      await s.waitFor(`document.querySelector('.large-sheet').getBoundingClientRect().width > ${whole.width * 1.5}`, 3000);
      const near = await box();
      if (near.width < whole.width * 1.5) throw new Error(`The wheel made it ${near.width} wide instead of ${whole.width}`);
      const under = (b) => (300 - b.x) / b.width;
      if (Math.abs(under(near) - under(whole)) > 0.01) throw new Error('What is under the pointer should stay there');
      await s.shot('near');
      mouse('mouseDown', 600, 400);
      mouse('mouseMove', 560, 370, { modifiers: ['leftButtonDown'] });
      mouse('mouseMove', 500, 340, { modifiers: ['leftButtonDown'] });
      mouse('mouseUp', 500, 340);
      await s.wait(400);
      const moved = await box();
      if (Math.round(moved.x - near.x) !== -100 || Math.round(moved.y - near.y) !== -60) throw new Error(`The drag moved it by ${moved.x - near.x}, ${moved.y - near.y}`);
      await must(s, `!!document.querySelector('dialog')`, 'A drag is no click');
      for (let i = 0; i < 9; i += 1) mouse('mouseWheel', 300, 200, { deltaX: 0, deltaY: -120, canScroll: true });
      await s.waitFor(`!document.querySelector('.large-stage.near')`, 3000);
      const back = await box();
      if (Math.abs(back.width - whole.width) > 1 || Math.abs(back.x - whole.x) > 1) throw new Error('All the way out it is whole and in the middle again');
      await s.js(`document.querySelector('[aria-label="Copy picture"]').click()`);
      await s.js(`document.querySelector('.large-tools > .btn').click()`);
      await s.wait(200);
      await must(s, `window.meccha.told().includes(${JSON.stringify(`copy ${VIEWS}\\3.png`)}) && window.meccha.told().includes(${JSON.stringify(`open ${VIEWS}\\3.png`)})`, 'Copy and Open file take the picture');
      await s.shot('copied');
      await s.key('Escape');
      if (!(await s.waitFor(`!document.querySelector('dialog')`, 1000))) throw new Error('Esc closes it');
      const reads = await s.js(`window.meccha.told().filter((t) => t.startsWith('read')).length`);
      if (reads > 6) throw new Error(`${reads} pictures were read for four small ones and a large one`);
    },
  },
  {
    // 200 pictures of a full screen, each read, made small and shown.
    name: 'pic-many', state: withChat([user('Go through all of them.'), reply([look(1, 'Open “Bookings”')])]), answers: { same: true },
    async run(s) {
      // Too long for the command line that starts a scene.
      await s.js(`(() => { const m = window.__meccha; const c = m.currentChat(); const one = c.messages[1].blocks[0]; c.messages = [c.messages[0], { ...c.messages[1], blocks: Array.from({ length: 200 }, (_, i) => ({ ...one, id: 'n' + i, views: [{ ...one.views[0], path: one.views[0].path.replace('1.png', i + '.png'), what: 'Click “Row ' + (i + 1) + '”', pointer: [200 + i * 6, 200 + i * 3] }] })) }]; m.emit('chat', c); })()`);
      await ready(s, 1);
      await s.js(`(() => { window.slow = []; new PerformanceObserver((l) => l.getEntries().forEach((e) => window.slow.push(Math.round(e.duration)))).observe({ entryTypes: ['longtask'] }); window.frames = []; let last = performance.now(); const tick = (t) => { window.frames.push(t - last); last = t; requestAnimationFrame(tick); }; requestAnimationFrame(tick); })()`);
      const plain = await s.js(`(async () => { const line = document.querySelector('.work-line'); const c = window.__meccha.currentChat(); const all = c.messages[1].blocks; const show = async (blocks) => { c.messages = [c.messages[0], { ...c.messages[1], blocks }]; window.__meccha.emit('chat', c); await new Promise((r) => setTimeout(r, 300)); const at = performance.now(); document.querySelector('.work-line').click(); document.querySelector('.work-steps').getBoundingClientRect(); return Math.round(performance.now() - at); }; const without = await show(all.map((b) => ({ ...b, id: 'p' + b.id, views: [] }))); const with_ = await show(all.map((b) => ({ ...b, id: 'q' + b.id }))); await show(all); document.querySelector('.work-line').click(); return [without, with_]; })()`);
      await s.wait(500);
      const before = await s.js(`performance.memory.usedJSHeapSize`);
      await s.js(`document.querySelector('.work-line').click()`);
      await s.wait(600);
      const first = await s.js(`window.slow.splice(0)`);
      const most = await s.js(`window.meccha.told().filter((t) => t.startsWith('read')).length`);
      const steps = 40;
      for (let i = 1; i <= steps; i += 1) {
        await s.js(`(() => { const el = document.querySelector('.transcript-scroll'); el.scrollTop = el.scrollHeight * ${i / steps}; })()`);
        await s.wait(40);
      }
      const began = Date.now();
      await s.js(`document.querySelector('.transcript-scroll').scrollTop = 0`);
      for (let i = 1; i <= steps; i += 1) {
        await s.js(`(() => { const el = document.querySelector('.transcript-scroll'); el.scrollTop = el.scrollHeight * ${i / steps}; })()`);
        await s.waitFor(`[...document.querySelectorAll('.pic')].filter((p) => { const r = p.getBoundingClientRect(); return r.top > 0 && r.bottom < innerHeight; }).every((p) => !p.querySelector('img').hidden)`);
      }
      const numbers = await s.js(`({ shown: [...document.querySelectorAll('.pic img')].filter((i) => !i.hidden).length, slow: window.slow, heap: Math.round((performance.memory.usedJSHeapSize - ${before}) / 1e5) / 10, late: Math.round(Math.max(...window.frames)) })`);
      console.log(`pic-many: 200 rows laid out in ${plain[0]} ms without and ${plain[1]} ms with pictures; opening ${first.join() || 'no'} ms slow, ${most} read before scrolling; ${numbers.shown} shown, ${Date.now() - began} ms from end to end, tasks over 50 ms: ${numbers.slow.join() || 'none'}, longest frame ${numbers.late} ms, heap +${numbers.heap} MB`);
      if (numbers.shown < 200) throw new Error(`${numbers.shown} of 201 were shown`);
      if (most > 90) throw new Error(`${most} were read at once`);
      await s.shot();
    },
  },
  {
    name: 'pic-gone', state: withChat(TALK), answers: { pictures: { ...answers.pictures, [`${VIEWS}\\3.png`]: null } },
    async run(s) {
      await ready(s, 3);
      await s.click('.pic');
      await s.waitFor(`document.querySelector('.large-gone:not([hidden])')`);
      await s.wait(100);
      await s.shot();
    },
  },
  {
    name: 'pic-opened', state: withChat(TALK), answers,
    async run(s) {
      await s.js(`window.opened = 0; window.meccha && 0; document.querySelectorAll('.work-line')[1].click()`);
      await s.waitFor(`document.querySelector('.view-small img[src]')`);
      await s.wait(200);
      await s.shot();
      await s.click('.view-small');
      await s.wait(300);
      await must(s, `!document.querySelector('dialog')`, 'In the opened row the picture opens the file');
    },
  },
];
