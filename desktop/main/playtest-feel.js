'use strict';

// How it feels while Meccha is at work: a long reply is being written the
// whole time, and a person types, opens things, goes to another chat, writes
// into the work, ends it. Every number is the time from their hand to the
// picture that answers it. They go into report.json.

const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const worst = (list) => Math.max(...list);

// A tenth of a second is felt as at once. The bounds leave room for a busy computer.
const LIMIT = { typical: 60, worst: 200 };

/** What a person opens, and where it is then. */
const OPENS = ['palette.open', 'settings.open', 'memory.open', 'shortcuts.show', 'help.show', 'context.show', 'changes.show', 'team.show', 'needs.show', 'model.pick', 'mode.pick', 'chat.search', 'rewind.show', 'chat.removed', 'panel.toggle', 'sidebar.toggle'];

async function feel({ win, js, call, get, until, check, wait, project, model, numbers }) {
  const at = {};
  numbers.feel = at;
  await call('openWorkspace', project());
  await call('setPermissionMode', 'bypassPermissions');

  // A chat with something in it, to go to and come back from.
  await call('createChat');
  const other = await get('chat.id');
  for (let i = 0; i < 12; i += 1) {
    await call('engine.send', i % 3 ? 'PLAY: hello' : 'PLAY: work');
    await until('m.idle() && last.done', 30000);
  }

  await js(`(() => {
    const painted = () => new Promise((r) => requestAnimationFrame(() => setTimeout(r)));
    window.__feel = {
      long: [], keys: [],
      /** ms from \`act\` to the next picture, and to the last thing that was added to the page outside the chat. */
      async after(act, quiet = 350) {
        let last = 0; let added = '';
        const from = performance.now();
        const seen = new MutationObserver((list) => {
          for (const m of list) {
            const of = m.target.nodeType === 1 ? m.target : m.target.parentElement;
            if (!of || of.closest('#transcript, .topbar, .reply-foot, .panel-live') || !m.addedNodes.length) continue;
            last = performance.now() - from; added = (of.className || of.tagName).toString().slice(0, 60);
          }
        });
        seen.observe(document.body, { childList: true, subtree: true });
        act();
        await painted();
        const shown = performance.now() - from;
        await new Promise((r) => setTimeout(r, quiet));
        seen.disconnect();
        return { shown: Math.round(shown), whole: Math.round(Math.max(shown, last)), added };
      },
    };
    new PerformanceObserver((list) => window.__feel.long.push(...list.getEntries().map((e) => Math.round(e.duration)))).observe({ type: 'longtask' });
    new PerformanceObserver((list) => window.__feel.keys.push(...list.getEntries().filter((e) => e.name === 'keydown' || e.name === 'keypress' || e.name === 'input').map((e) => [e.name, e.duration]))).observe({ type: 'event', durationThreshold: 16 });
    return 1;
  })()`);

  await call('createChat');
  const busy = await get('chat.id');
  await call('engine.send', 'PLAY: stream');
  check('a long reply is being written', await until(`m.replyText().length > 2000`, 15000));
  const still = async () => {
    if (await get(`m.engine.runningChats().includes('${busy}')`)) return;
    if ((await get('chat.id')) !== busy) await js(`window.__meccha.openChat('${busy}')`);
    await call('engine.send', 'PLAY: stream');
    await until(`!last.done && m.replyText().length > 2000`, 15000);
  };

  // Writing, with real keys.
  await js(`document.getElementById('input').focus()`);
  await js(`window.__feel.long.length = window.__feel.keys.length = 0`);
  const words = 'the next thing that I would like you to look at is the harbor';
  for (const c of words) {
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode: c });
    win.webContents.sendInputEvent({ type: 'char', keyCode: c });
    win.webContents.sendInputEvent({ type: 'keyUp', keyCode: c });
    await wait(40);
  }
  await wait(300);
  const typed = await js(`({ text: document.getElementById('input').value, keys: window.__feel.keys.filter(([n]) => n !== 'input').map(([, ms]) => ms), long: window.__feel.long })`);
  // Those that took less than a picture are not listed: they count as one.
  const keys = [...typed.keys, ...Array(Math.max(0, words.length - typed.keys.length)).fill(16)];
  at.typing = { typical: middle(keys), worst: worst(keys), of: words.length, late: keys.filter((ms) => ms > 50).length, long: typed.long };
  console.log('Writing while it works (ms to the picture):', JSON.stringify(at.typing));
  check('every letter arrives while it works', typed.text === words, typed.text);

  // Opening things, each twice: the first time it has to be made.
  const known = await js('window.__meccha.actionIds()');
  at.opens = {};
  for (const id of OPENS.filter((one) => known.includes(one))) {
    await still();
    const times = [];
    for (let i = 0; i < 2; i += 1) {
      times.push(await js(`window.__feel.after(() => window.__meccha.runAction(${JSON.stringify(id)}))`));
      // The same again closes what is a switch, and the key what is a window.
      if (id.endsWith('.toggle')) await js(`window.__meccha.runAction(${JSON.stringify(id)})`);
      else for (const type of ['keyDown', 'keyUp']) win.webContents.sendInputEvent({ type, keyCode: 'Escape' });
      await wait(250);
    }
    at.opens[id] = times;
  }
  // What the search shows first stays: every row, also under a press that
  // begins early and ends when the saved chats have been read once more.
  await still();
  at.search = await js(`(async () => {
    const list = () => [...document.querySelectorAll('.palette-row')];
    window.__meccha.runAction('palette.open');
    const rows = list(); const first = rows.map((r) => r.textContent);
    await new Promise((r) => setTimeout(r, 120));
    rows.at(-1).scrollIntoView({ block: 'nearest' });
    const box = rows.at(-1).getBoundingClientRect();
    return { first, x: Math.round(box.x + 40), y: Math.round(box.y + box.height / 2) };
  })()`);
  const press = (type) => win.webContents.sendInputEvent({ type, x: at.search.x, y: at.search.y, button: 'left', clickCount: 1 });
  press('mouseDown');
  await js(`(window.__rows = [...document.querySelectorAll('.palette-row')]).length`);
  await wait(700);
  const later = await js(`({ texts: [...document.querySelectorAll('.palette-row')].map((r) => r.textContent), stayed: window.__rows.filter((r) => r.isConnected).length })`);
  press('mouseUp');
  await wait(300);
  const went = await js(`({ closed: !document.querySelector('.palette'), opened: !!document.querySelector('.shortcuts') })`);
  for (const type of ['keyDown', 'keyUp']) win.webContents.sendInputEvent({ type, keyCode: 'Escape' });
  await wait(250);
  await js('delete window.__rows');
  Object.assign(at.search, later, went);
  console.log('The search as it opens, and with a press that is held:', JSON.stringify(at.search));
  check('what the search shows first stays, also under a press', at.search.first.length > 2 && at.search.stayed === at.search.first.length && went.closed && went.opened, at.search);

  for (const [id, times] of Object.entries(at.opens)) console.log(`Opening ${id} (ms):`, times.map((t) => `${t.shown} / ${t.whole} ${t.whole > t.shown + 30 ? t.added : ''}`.trim()).join(', '));

  // To another chat and back.
  await still();
  at.switch = { away: [], back: [] };
  for (let i = 0; i < 5; i += 1) {
    at.switch.away.push((await js(`window.__feel.after(() => window.__meccha.openChat('${other}'), 200)`)).shown);
    at.switch.back.push((await js(`window.__feel.after(() => window.__meccha.openChat('${busy}'), 200)`)).shown);
  }
  console.log('To another chat and back (ms):', JSON.stringify(at.switch));

  // What is skipped far from the screen looks the same once it is near.
  const moved = await js(`(() => {
    const parts = [...document.querySelectorAll('#transcript .md > *')];
    const style = document.head.appendChild(document.createElement('style'));
    const sizes = (rule) => {
      style.textContent = '.md > * { content-visibility: visible !important; contain: ' + rule + ' !important; }';
      return parts.map((e) => { const b = e.getBoundingClientRect(); return [b.height, b.left, e.scrollWidth - e.clientWidth > 4 && !e.matches('.code-block, .table-wrap, pre')]; });
    };
    const open = sizes('none'); const kept = sizes('layout style paint');
    style.remove();
    return { of: parts.length, kinds: [...new Set(parts.map((e) => e.className || e.tagName))], other: parts.filter((_, i) => Math.abs(open[i][0] - kept[i][0]) > 0.5 || open[i][1] !== kept[i][1]).map((e) => e.outerHTML.slice(0, 80)).slice(0, 5), wide: parts.filter((_, i) => open[i][2]).map((e) => e.outerHTML.slice(0, 80)).slice(0, 5) };
  })()`);
  console.log('Parts of replies:', JSON.stringify(moved));
  check('skipping what is far away moves and cuts nothing', moved.of > 20 && !moved.other.length && !moved.wide.length, JSON.stringify(moved));

  /** From Enter to the words on screen, and to the model. */
  const writes = async (text, press) => {
    const before = model.requests.length;
    const from = Date.now();
    const shown = await js(`(async () => {
      const input = document.getElementById('input'); const from = performance.now();
      input.value = ${JSON.stringify(text)}; input.dispatchEvent(new Event('input'));
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
      const there = () => [...document.querySelectorAll('.queue-row, #transcript .msg, #transcript .said')].some((e) => e.textContent.includes(${JSON.stringify(text)}));
      while (!there() && performance.now() - from < 8000) await new Promise((r) => setTimeout(r, 4));
      return Math.round(performance.now() - from);
    })()`);
    const pressed = (press && await press(text)) || from;
    const over = press ? await js(`(async () => { const m = window.__meccha; const reply = m.currentChat().messages[1]; const by = Date.now() + 9000; while (!reply.done && Date.now() < by) await new Promise((r) => setTimeout(r, 3)); return Date.now(); })()`) - pressed : undefined;
    let got = null;
    for (let i = 0; i < 4000 && !got; i += 1) {
      got = model.requests.slice(before).find((r) => r.ask.includes(text) || r.all.includes(text));
      if (!got) await wait(5);
    }
    return { shown, over, toModel: got ? got.at - pressed : null };
  };

  // Words into work that is at a command: read with the next step.
  // And into a reply that is being written, ended for them.
  at.into = [];
  at.ended = [];
  for (let i = 0; i < 3; i += 1) {
    await call('createChat');
    await call('engine.send', 'PLAY: endless');
    await until(`m.replyText().includes('STOP-ME') && last.blocks.some((b) => b.type === 'tool')`, 15000);
    await wait(800);
    at.into.push(await writes(`PLAY: steered ${i}`));
    await call('engine.stop');
    await until('last.done', 9000);

    await call('createChat');
    await call('engine.send', 'PLAY: stream');
    await until(`m.replyText().length > 1000`, 15000);
    // The button, or nothing where the work has taken it in by then.
    at.ended.push(await writes(`PLAY: steered now ${i}`, (text) => js(`new Promise((go) => { const by = Date.now() + 6000; const look = () => { const b = document.querySelector('.queue-jump'); if (b) { b.click(); return go(Date.now()); } const waits = [...document.querySelectorAll('.queue-row')].some((r) => r.textContent.includes(${JSON.stringify(text)})); if (!waits || Date.now() > by) return go(0); setTimeout(look, 5); }; look(); })`)));
    await until('m.idle()', 9000);
  }
  console.log('Words into a running command (ms to the screen, to the model):', JSON.stringify(at.into));
  check('what is written into a reply reaches the model at once', at.ended.every((t) => t.toModel !== null && t.toModel >= 0 && t.toModel < 4000), at.ended);
  console.log('A reply ended for them (ms to the screen, from the button to the model):', JSON.stringify(at.ended));

  // Stop: what the button says, and when it is over.
  at.stop = [];
  for (const play of ['stream', 'stream', 'endless', 'endless']) {
    await call('createChat');
    await call('engine.send', `PLAY: ${play}`);
    await until(play === 'endless' ? `last.blocks.some((b) => b.type === 'tool')` : `m.replyText().length > 1000`, 15000);
    await wait(700);
    at.stop.push({ play, ...(await js(`(async () => {
      const m = window.__meccha; const from = performance.now(); const last = () => m.currentChat().messages.at(-1); const had = m.replyText().length;
      m.runAction('chat.stop');
      await new Promise((r) => requestAnimationFrame(() => setTimeout(r)));
      const shown = Math.round(performance.now() - from);
      let grew = 0; let size = had;
      while (!last().done && performance.now() - from < 9000) { await new Promise((r) => setTimeout(r, 4)); const now = m.replyText().length; if (now > size) { size = now; grew = Math.round(performance.now() - from); } }
      return { shown, grew, over: Math.round(performance.now() - from) };
    })()`)) });
  }
  console.log('Stop (ms to the picture, until nothing more came, until it was over):', JSON.stringify(at.stop));

  const firsts = Object.values(at.opens).map((t) => t[0].shown);
  const again = Object.values(at.opens).map((t) => t[1].shown);
  const within = (list) => middle(list) < LIMIT.typical && worst(list) < LIMIT.worst;
  check('letters are there at once while it works', at.typing.typical < LIMIT.typical && at.typing.worst < LIMIT.worst, at.typing);
  check('what is opened while it works is there at once', within(firsts) && within(again), at.opens);
  check('so is another chat', within(at.switch.away) && within(at.switch.back), at.switch);
}

module.exports = { feel };
