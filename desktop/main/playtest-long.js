'use strict';

// The fourth part of the playtest: a chat of two thousand messages. It has to
// stay as light and as smooth as a short one, however much was said.

const { app } = require('electron');

const COUNT = Number(process.env.MECCHA_PLAYTEST_MESSAGES) || 2000;

const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const share = (list, part) => [...list].sort((a, b) => a - b)[Math.min(list.length - 1, Math.floor(list.length * part))];

/** Messages like those of a long day: talk, code, tables, commands, files. Invented, and always the same. */
function talk(count) {
  const code = (n) => `\`\`\`js\n${Array.from({ length: 6 + (n % 20) }, (_, i) => `const tide${i} = heightAt(harbor[${n}], ${i} * 60); // minute ${i}`).join('\n')}\n\`\`\``;
  const table = (n) => `| Harbor | High | Low |\n| --- | --- | --- |\n${Array.from({ length: 3 + (n % 5) }, (_, i) => `| Pier ${i} | ${i + 1}:0${n % 10} | ${i + 7}:1${n % 10} |`).join('\n')}`;
  const prose = (n) => `The table of **harbor ${n}** has ${n % 7} gaps. The hours in \`tides.json\` are local, so the first of them falls on the day before.\n\n- one is read twice\n- the other never\n\nBoth come from the same line.`;
  const steps = (n) => [
    { type: 'tool', id: `r${n}`, name: 'Read', input: { file_path: `/play/src/tide-${n}.js` }, status: 'ok', result: Array.from({ length: 60 }, (_, i) => `${String(i + 1).padStart(6)}\u2192const row${i} = ${n * i};`).join('\n') },
    { type: 'tool', id: `e${n}`, name: 'Edit', input: { file_path: `/play/src/tide-${n}.js`, old_string: `const a = ${n};\nconst b = 2;\n`, new_string: `const a = ${n + 1};\nconst b = 3;\n` }, status: 'ok', result: 'Edited' },
    { type: 'tool', id: `b${n}`, name: 'Bash', input: { command: `node check.js ${n}`, description: 'Check the tables' }, status: 'ok', result: `${Array.from({ length: 40 }, (_, i) => `line ${i} of ${n}: ok`).join('\n')}\n\nExit code: 0` },
  ];
  return Array.from({ length: count }, (_, i) => {
    const n = i >> 1;
    const at = 1767000000000 + i * 30000;
    if (i % 2 === 0) return { role: 'user', id: `long-${i}`, text: n % 9 === 4 ? `What of this?\n${'one more line of a pasted log\n'.repeat(30)}` : `And what about harbor ${n}?`, attachments: [], at };
    const blocks = [{ type: 'text', text: `I look at harbor ${n} first.` }, ...(n % 3 ? steps(n) : []), { type: 'text', text: [prose(n), n % 4 === 1 ? code(n) : '', n % 5 === 2 ? table(n) : ''].filter(Boolean).join('\n\n') }];
    return { role: 'assistant', blocks, done: true, error: false, notes: [], denials: [], status: '', startedAt: at, endedAt: at + 9000, model: 'play-large', meta: { durationMs: 9000, turns: 2, usage: { input_tokens: 1200, output_tokens: 300 }, costUsd: 0, subtype: 'success' } };
  });
}

async function long({ win, js, call, get, until, check, wait, project, numbers }) {
  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');
  const cdp = win.webContents.debugger;
  cdp.attach('1.3');
  await cdp.sendCommand('Performance.enable');
  const held = async () => {
    await cdp.sendCommand('HeapProfiler.collectGarbage');
    await wait(300);
    const of = Object.fromEntries((await cdp.sendCommand('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));
    const page = app.getAppMetrics().find((p) => p.pid === win.webContents.getOSProcessId());
    return { heap: Math.round(of.JSHeapUsedSize / 1048576), nodes: of.Nodes, listeners: of.JSEventListeners, page: Math.round((page.memory.privateBytes || page.memory.workingSetSize) / 1024) };
  };

  // A chat that is left while it works: its fox rests and holds nothing, and
  // moves again when one is back. What is over by then is let go.
  const moves = () => js(`document.getAnimations().filter((a) => a.effect?.target?.closest?.('.fox-busy')).length`);
  await call('createChat');
  const works = await get('chat.id');
  await call('engine.send', 'PLAY: endless');
  await until(`document.querySelector('.fox-busy') && m.currentChat().messages.at(-1).blocks.some((b) => b.type === 'tool')`, 15000);
  await wait(500);
  // Where the system asks for little motion it stands still all the time.
  const fox = { calm: await js(`document.documentElement.dataset.motion === 'reduced'`), there: await moves() };
  await js(`window.__left = new WeakRef(document.querySelector('.msg.reply')); 0`);
  await call('startNewChat');
  await wait(2500);
  fox.left = await moves();
  await js(`window.__meccha.openChat(${JSON.stringify(works)}); 0`);
  await wait(500);
  fox.back = await moves();
  fox.same = await js(`window.__left.deref() === document.querySelector('.msg.reply')`);
  await call('startNewChat');
  await call('engine.stop', works);
  await until('m.idle()', 15000);
  await call('createChat');
  await call('startNewChat');
  await wait(2500);
  await cdp.sendCommand('HeapProfiler.collectGarbage');
  fox.held = await js('!!window.__left.deref()');
  console.log('A chat left at work:', JSON.stringify(fox));

  const at = (numbers.long = { empty: await held() });

  await call('createChat', { messages: talk(COUNT), title: 'Tides' });
  const id = await get('chat.id');
  const open = async () => {
    await call('startNewChat');
    return js(`(async () => { const from = performance.now(); window.__meccha.openChat(${JSON.stringify(id)}); await new Promise((r) => requestAnimationFrame(() => setTimeout(r))); return Math.round(performance.now() - from); })()`);
  };
  at.open = [];
  for (let i = 0; i < 5; i += 1) at.open.push(await open());
  await wait(4000);
  at.full = await held();
  console.log('Two thousand messages:', JSON.stringify(at));

  // From the end to the beginning and back, as with a wheel; then by the bar at the side.
  const roll = (step, ticks) => js(`new Promise((resolve) => {
    const s = document.querySelector('.transcript-scroll');
    const frames = []; let blank = 0; let jumps = 0; let mark = null; let last = performance.now(); let n = 0;
    const tick = (now) => {
      frames.push(now - last); last = now;
      const { top, bottom } = s.getBoundingClientRect();
      const all = s.firstElementChild.children;
      let [low, high] = [0, all.length - 1];
      while (low < high) { const mid = (low + high) >> 1; if (all[mid].getBoundingClientRect().bottom > top) high = mid; else low = mid + 1; }
      for (let i = low; i < all.length && all[i].getBoundingClientRect().top < bottom; i += 1) {
        // Less than a point of one is nothing to be seen: where it ends at the very edge, that happens.
        const box = all[i].getBoundingClientRect();
        if (!all[i].textContent && Math.min(box.bottom, bottom) - Math.max(box.top, top) >= 1) blank += 1;
      }
      // What is in sight moves by as much as was asked for, whatever is built around it.
      if (mark && mark.el.isConnected && s.scrollTop > 0 && s.scrollTop + s.clientHeight < s.scrollHeight - 1 && Math.abs(mark.el.getBoundingClientRect().top - mark.top + ${step}) > 3) jumps += 1;
      const seen = all[Math.min(all.length - 1, low + 1)];
      mark = { el: seen, top: seen.getBoundingClientRect().top };
      if ((n += 1) > ${ticks}) return resolve({ frames: frames.slice(1), blank, jumps });
      s.scrollTop += ${step};
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  })`);
  const said = ({ frames, blank, jumps }) => ({ typical: Math.round(middle(frames) * 10) / 10, slow: Math.round(share(frames, 0.99) * 10) / 10, worst: Math.round(Math.max(...frames)), late: frames.filter((f) => f > 34).length, of: frames.length, blank, jumps });
  // What this machine manages with a page of nothing but words: some draw only every other frame.
  at.plain = said(await js(`new Promise((resolve) => {
    const page = document.createElement('div');
    page.style.cssText = 'position:fixed;inset:0;z-index:9999;overflow:auto;background:#fff;color:#000';
    for (let i = 0; i < 600; i += 1) page.append(Object.assign(document.createElement('p'), { textContent: 'The boats leave at six and come back at nine. '.repeat(4) }));
    document.body.append(page);
    const frames = []; let last = performance.now();
    const tick = (now) => { frames.push(now - last); last = now; page.scrollTop += 60; if (frames.length > 200) { page.remove(); resolve({ frames: frames.slice(1), blank: 0 }); } else requestAnimationFrame(tick); };
    requestAnimationFrame(tick);
  })`));
  await open();
  at.wheel = said(await roll(-120, 400));
  at.fast = said(await roll(-2500, 200));
  at.back = said(await roll(4000, 200));
  at.scrolled = await held();
  console.log('Scrolling (ms a frame):', JSON.stringify({ plain: at.plain, wheel: at.wheel, fast: at.fast, back: at.back }), JSON.stringify(at.scrolled));

  // Writing in it: the frames while a reply is written, and what is held after more of them.
  await open();
  at.save = await js(`(() => { const chat = window.__meccha.currentChat(); const from = performance.now(); const { chats } = window.__meccha.changes(); return { ms: Math.round(performance.now() - from), kb: Math.round(chats[chat.id].length / 1024) }; })()`);
  const frames = js(`new Promise((resolve) => { const frames = []; let last = performance.now(); const end = last + 6000; const tick = (now) => { frames.push(now - last); last = now; if (now > end) resolve({ frames: frames.slice(1), blank: 0 }); else requestAnimationFrame(tick); }; requestAnimationFrame(tick); })`);
  await call('engine.send', 'PLAY: slow LONG');
  at.writing = said(await frames);
  await until('m.idle() && last.done');
  for (let i = 0; i < 10; i += 1) {
    await call('engine.send', 'PLAY: hello');
    await until('m.idle() && last.done');
  }
  at.after = await held();
  console.log('Writing (ms a frame):', JSON.stringify(at.writing), JSON.stringify(at.save), JSON.stringify(at.after));

  // One long reply, and a wheel that goes several screens at a turn: what comes
  // into sight is drawn with the very picture it comes with.
  await call('createChat', { messages: [talk(1)[0], { ...talk(2)[1], id: 'long-one', blocks: [{ type: 'text', text: Array.from({ length: 900 }, (_, i) => `**${i}** boats leave at six and come back at nine, and nobody knows why the tables say otherwise.`).join('\n\n') }] }], title: 'One long reply' });
  await wait(500);
  const looks = js(`new Promise((resolve) => {
    const s = document.querySelector('.transcript-scroll');
    const out = { frames: 0, empty: 0, jumps: 0 }; let was = s.scrollTop; const end = performance.now() + 4000;
    const tick = (now) => {
      out.frames += 1;
      if (Math.abs(s.scrollTop - was) > s.clientHeight * 2) out.jumps += 1;
      was = s.scrollTop;
      const { top, bottom } = s.getBoundingClientRect();
      const parts = [...s.querySelectorAll('.md > p')].filter((p) => { const b = p.getBoundingClientRect(); return b.bottom > top + 1 && b.top < bottom - 1; });
      if (!parts.length || parts.some((p) => !p.firstElementChild.checkVisibility({ contentVisibilityAuto: true }))) out.empty += 1;
      if (now > end) resolve(out); else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  })`);
  const place = await js(`(() => { const b = document.querySelector('.transcript-scroll').getBoundingClientRect(); return { x: Math.round(b.x + b.width / 2), y: Math.round(b.y + b.height / 2) }; })()`);
  for (let i = 0; i < 38; i += 1) {
    cdp.sendCommand('Input.dispatchMouseEvent', { type: 'mouseWheel', ...place, deltaX: 0, deltaY: i < 19 ? -2600 : 2600 }).catch(() => {});
    await wait(90);
  }
  at.parts = await looks;
  console.log('Jumping through one long reply:', JSON.stringify(at.parts));
  check('a long reply is never empty where a jump ends', at.parts.jumps > 5 && !at.parts.empty, at.parts);
  cdp.detach();
  check('the fox of a chat that is left rests, and moves again when one is back', (fox.calm ? !fox.there && !fox.back : fox.there > 2 && fox.back > 2) && fox.left === 0 && fox.same, fox);
  check('and nothing of the chat is held once its reply is over', !fox.held, fox);
  check('two thousand messages open at once', middle(at.open) < 400, at.open);
  // Jumps count for the wheel only: the other two move by more than a screen, so nothing seen before is still there to compare.
  check('they scroll without a gap or a jump', ['wheel', 'fast', 'back'].every((n) => !at[n].blank) && !at.wheel.jumps, at);
  const pace = Math.max(25, at.plain.typical * 1.2);
  check('and smoothly, also while a reply is written', at.wheel.typical < pace && at.wheel.slow < 70 && at.writing.typical < pace && at.writing.slow < 70, [at.plain, at.wheel, at.writing]);
  check('only what is near the screen is held', at.scrolled.nodes < 25000 && at.after.nodes < 25000 && at.after.page - at.empty.page < 250, at);

  // Nothing of it is out of reach.
  await open();
  const all = await js(`(() => { const c = document.querySelector('.transcript-column'); const s = getSelection(); s.selectAllChildren(c); document.dispatchEvent(new ClipboardEvent('copy')); const text = s.toString(); s.removeAllRanges(); return [0, ${COUNT / 4}, ${COUNT / 2 - 1}].map((n) => text.includes('about harbor ' + n + '?') || text.includes('What of this?')); })()`);
  check('all of it can be copied', all.every(Boolean), all);
  await wait(1000);
  check('and is put away again', (await js(`document.querySelectorAll('.transcript-column *').length`)) < 25000);
  await js(`window.__meccha.runAction('chat.find'); 1`);
  /** From the letter in the field: ms to the first match on the screen, the count, and ms until all is counted. */
  const find = (words) => js(`new Promise((resolve) => {
    const f = document.querySelector('.find-bar input');
    const total = document.querySelector('.find-total');
    f.value = '';
    f.dispatchEvent(new Event('input'));
    requestAnimationFrame(() => setTimeout(() => {
      const from = performance.now();
      let shown = 0;
      let worst = 0;
      let last = from;
      f.value = ${JSON.stringify(words)};
      f.dispatchEvent(new Event('input'));
      const look = () => {
        const now = performance.now();
        worst = Math.max(worst, now - last);
        last = now;
        const range = [...(CSS.highlights.get('find-current') || [])][0];
        if (!shown && range) {
          const r = range.getBoundingClientRect();
          const s = document.querySelector('.transcript-scroll').getBoundingClientRect();
          if (r.height > 0 && r.top >= s.top && r.bottom <= s.bottom) shown = now - from;
        }
        if ((shown && total.getAttribute('aria-busy') !== 'true') || now - from > 20000) return resolve({ shown: Math.round(shown), all: Math.round(now - from), frame: Math.round(worst), total: total.textContent });
        requestAnimationFrame(look);
      };
      look();
    }));
  })`);
  // At once, before anything was read ahead; then a word that is nearly everywhere, and one that is far away again.
  at.find = [await find('about harbor 3?')];
  await js(`(() => { const s = document.querySelector('.transcript-scroll'); s.scrollTop = s.scrollHeight; })()`);
  for (const words of ['e', 'harbor', 'about harbor 7?']) at.find.push(await find(words));
  console.log('Finding in it (ms):', JSON.stringify(at.find));
  // The machines of the test runs have two or three cores and no graphics card.
  check('a word is found and shown in under 100 ms, wherever it is', at.find.every((f) => f.shown > 0 && f.shown < (process.env.CI ? 200 : 100)), at.find);
  await js(`(() => { const f = document.querySelector('.find-bar input'); f.value = 'about harbor 3?'; f.dispatchEvent(new Event('input')); return 1; })()`);
  const hit = `(() => { const h = CSS.highlights.get('find-current'); const r = h && [...h][0]; if (!r) return false; const b = r.getBoundingClientRect(); const s = document.querySelector('.transcript-scroll').getBoundingClientRect(); return b.height > 0 && b.top > s.top && b.bottom < s.bottom; })()`;
  check('a word at the beginning is found, and shown', await until(hit, 20000), await js(`document.querySelector('.find-total').textContent`));
  await js(`document.querySelector('.find-bar [data-tip=Close]').click(); 1`);
  // Opened by hand: it is still open after a walk to the end and back.
  const fold = `[...document.querySelectorAll('.msg.user .unfold')].find((b) => { const r = b.getBoundingClientRect(); return r.top > 0 && r.bottom < innerHeight; })`;
  await until(fold, 4000);
  await js(`${fold}.click(); 1`);
  await js(`document.querySelector('.transcript-scroll').scrollTop = 1e9; 1`);
  await wait(1200);
  check('what was opened by hand stays open', await js(`!!document.querySelector('.msg.user .unfold[aria-expanded=true]')`));
  check('the chat is whole', (await get('chat.messages.length')) === COUNT + 22, await get('chat.messages.length'));
}

module.exports = { long, talk };
