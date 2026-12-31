'use strict';

// The memory part of the playtest: the view over a stand-in memory of 5, 300
// and 5,000 entries and the brain of a work, by mouse and by keys alone, in
// both themes, and how quick it is on this computer's graphics.

const fs = require('node:fs');
const path = require('node:path');

async function memory({ win, js, call, until, shot, check, wait, project, numbers }) {
  const view = 'window.__play';
  const shown = (expr) => js(`(() => { const v = ${view}; const el = document.getElementById('memory-view'); return ${expr}; })()`).catch(() => null);
  const holds = async (expr, ms = 8000) => { for (const end = Date.now() + ms; Date.now() < end; await wait(60)) if (await shown(expr)) return true; return false; };
  const key = async (keyCode, modifiers = []) => {
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode, modifiers });
    if (keyCode === 'Enter' || keyCode === 'Space') win.webContents.sendInputEvent({ type: 'char', keyCode: keyCode === 'Enter' ? '\r' : ' ', modifiers });
    win.webContents.sendInputEvent({ type: 'keyUp', keyCode, modifiers });
    await wait(90);
  };
  const type = async (text) => { await win.webContents.insertText(text); await wait(90); };
  const mouse = async (event, x, y, more = {}) => { win.webContents.sendInputEvent({ type: event, x: Math.round(x), y: Math.round(y), button: 'left', clickCount: 1, ...more }); await wait(12); };
  const press = (label, inside = '#memory-view') => js(`(() => { const b = [...document.querySelectorAll('${inside} button, dialog[open] button')].filter((x) => x.getClientRects().length && (x.textContent.trim() === ${JSON.stringify(label)} || x.getAttribute('aria-label') === ${JSON.stringify(label)})).pop(); if (b) b.click(); return !!b; })()`);
  const focus = () => js(`(() => { const a = document.activeElement; return a ? (a.getAttribute('aria-label') || a.textContent || a.tagName).trim().slice(0, 80) : ''; })()`);
  /** Tab until what has the focus is called so. */
  const tabTo = async (label, back = false) => { for (let i = 0; i < 90; i += 1) { if ((await focus()).startsWith(label)) return true; await key('Tab', back ? ['shift'] : []); } return false; };
  const theme = (value) => js(`window.__meccha.setPref('theme', '${value}'); 1`);
  const open = async (options = {}) => { await js(`window.__meccha.openMemory && (window.__play = window.__meccha.openMemory(${JSON.stringify(options)})); 1`); return holds('v.model && v.pic.stats.frames > 0'); };
  const close = async () => { await js('window.__play && window.__play.close(); 1'); await wait(200); };
  const answer = (line) => js(`(async () => { const m = await import('./js/settings/session.js'); const r = await m.runLine(${JSON.stringify(line)}, { inChat: true }); return r.ok; })()`);
  const said = () => js(`[...document.querySelectorAll('.toast')].map((x) => x.textContent).join(' | ')`);

  win.focus();
  await call('openWorkspace', project());
  await call('createChat');
  await call('engine.send', 'PLAY: hello');
  await until(`m.idle() && m.replyText().includes('HELLO-OK')`);

  // ── A handful ──
  await key('G', process.platform === 'darwin' ? ['meta', 'shift'] : ['control', 'shift']);
  check('the memory opens with its key', await holds('!!el', 3000));
  await js(`window.__play = window.__meccha.openMemory({}); 1`);
  check('a new memory shows its five', await holds('v.model && v.model?.nodes.length === 5 && !el.querySelector(".mem-grows").classList.contains("hidden")'), await shown('v.model && v.model?.nodes.length'));
  await wait(1500);
  await shot('memory-1-five');

  // By keys alone: search, list, choose, change, take back, forget.
  await js(`document.querySelector('.mem-search input').focus(); 1`);
  await tabTo('Picture', true);
  await key('Right');
  check('keys lead to the list', await holds('el.dataset.shape === "list"'), await focus());
  await tabTo('Answer in short sentences');
  await key('Enter');
  check('Enter opens an entry and goes to it', await holds('v.node && v.node.text.startsWith("Answer in short")') && (await focus()).startsWith('You asked'), await focus());
  await tabTo('Change');
  await key('Enter');
  await wait(300);
  await key('A', process.platform === 'darwin' ? ['meta'] : ['control']);
  await type('Answer in whole sentences');
  await key('Enter', process.platform === 'darwin' ? ['meta'] : ['control']);
  check('changed by keys', await holds('v.model?.nodes.some((n) => n.text === "Answer in whole sentences")'), await shown('v.model?.nodes.map((n) => n.text)'));
  check('what was done is said, with a way back', /Changed\..*Undo/.test(await said()), await said());
  check('what it said before is there', await holds('el.querySelector(".mem-before") && el.querySelector(".mem-before").textContent.includes("Answer in short sentences")'), await shown('el.querySelector(".mem-card").textContent'));
  const there = await tabTo('This folder only');
  check('after a change the keys go on in the card', there, await focus());
  await key('Enter');
  check('its reach changes with one press', await holds('v.model?.nodes.some((n) => n.text === "Answer in whole sentences" && n.reach === "folder") && el.querySelector(".mem-facts").textContent.includes("In atlas")'), await shown('el.querySelector(".mem-facts").textContent'));
  await tabTo('Forget');
  await key('Enter');
  check('forgotten', await holds('v.model?.nodes.length === 4 && !v.node'), await shown('v.model?.nodes.length'));
  await js(`[...document.querySelectorAll('.toast button')].filter((b) => b.textContent.startsWith('Undo')).pop()?.click(); 1`);
  check('and back again', await holds('v.model?.nodes.length === 5'), await shown('v.model?.nodes.length'));
  await key('Escape');
  check('Escape closes it, and the chat is as it was', (await holds('!el')) && !(await js(`[...document.getElementById('main').children].some((c) => c.inert)`)), await focus());

  // Add, link, merge, sort.
  await open();
  await press('Add');
  await wait(250);
  await type('I use metric units');
  await press('Everywhere', 'dialog[open]');
  await press('Remember');
  check('added for everywhere', await holds('v.model?.nodes.some((n) => n.text === "I use metric units" && n.reach === "everywhere")'), await said());
  const pickBoth = async (action, second) => {
    await js(`${view}.choose([...${view}.model.nodes].find((n) => n.text === 'I use metric units')); 1`);
    await press(action);
    await js(`[...document.querySelectorAll('.mem-row-go')].find((b) => b.textContent.includes(${JSON.stringify(second)})).click(); 1`);
  };
  await press('List');
  await pickBoth('Link to…', 'small screen');
  check('two are linked', await holds('v.model.links.some((l) => l.kind === "linked")'), await said());
  check('the card says so', await holds('/Linked by you/.test(el.querySelector(".mem-card").textContent)'));
  await pickBoth('Merge with…', 'small screen');
  await wait(300);
  await press('Merge', 'dialog[open]');
  check('two are made one', await holds('v.model?.nodes.length === 5'), await said());
  await press('What is about me?');
  await wait(700);
  await shot('memory-2-offer');
  const before = await shown('v.model?.nodes.filter((n) => n.reach === "everywhere").length');
  await press('Everywhere', 'dialog[open]');
  check('what is about the person is offered, and moves with a yes', await holds(`v.model?.nodes.filter((n) => n.reach === "everywhere").length > ${before}`), [before, await said()]);

  // This chat's own.
  await press('This chat');
  check('this chat has its own', await holds('v.model?.scope === "chat" && v.model?.nodes.length === 2'));
  await js(`${view}.choose(${view}.model.nodes[0]); 1`);
  await press('Remember for good');
  check('one of them is kept for good', await holds('v.model?.nodes.length === 1') && /Kept for good/.test(await said()), await said());
  await close();

  // ── What came by itself since yesterday, by keys ──
  await answer('/memory play 8');
  await open();
  check('what is new since yesterday is counted', await holds('el.querySelector(".mem-new")?.textContent.includes("3 new")'), await shown('el.querySelector(".mem-filters").textContent'));
  await js(`document.querySelector('.mem-new').focus(); 1`);
  await key('Enter');
  check('and stands there in one glance, the merged one with both wordings', await holds('el.querySelectorAll(".mem-fresh").length === 3 && /Also said: Use metres/.test(el.querySelector(".mem-card").textContent)'));
  await shot('memory-9-new');
  await tabTo('Forget: Berta');
  await key('Enter');
  check('one is forgotten there, and the glance stays', await holds('el.querySelectorAll(".mem-fresh").length === 2'), await said());
  await js(`[...document.querySelectorAll('.toast button')].filter((b) => b.textContent.startsWith('Undo')).pop()?.click(); 1`);
  check('with a way back', await holds('el.querySelectorAll(".mem-fresh").length === 3'), await said());
  await tabTo('Change: Anything');
  await key('Enter');
  await wait(300);
  await type(' and polite');
  await key('Enter', process.platform === 'darwin' ? ['meta'] : ['control']);
  check('one is changed there', await holds('/ and polite/.test(el.querySelector(".mem-card").textContent)'), await said());
  await press('Take apart');
  check('the merged one is taken apart there', await holds('el.querySelectorAll(".mem-fresh").length === 2'), await said());
  await key('Escape');
  check('Escape closes the glance, not the memory', await holds('el.querySelector(".mem-card").hidden && !!v.model'));
  await close();

  // ── Hundreds ──
  // The view opens as it was left, and that was the list.
  await open();
  await press('Picture');
  await close();
  for (const count of [300, 2000, 5000]) {
    await answer(`/memory play ${count}`);
    const began = Date.now();
    await js(`window.__play = window.__meccha.openMemory({}); 1`);
    await holds('v.model && v.model?.nodes.length > 100 && v.pic.stats.first > 0', 15000);
    const opened = Date.now() - began;
    const facts = await shown('({ first: Math.round(v.pic.stats.first), with: v.pic.drawnWith, nodes: v.model?.nodes.length, links: v.model.links.length })');
    if (count === 300) check('it is drawn by the graphics card', facts.with === 'webgl', facts);
    // It turns slowly while its window has the focus, and nobody knows whether this one has it.
    await js(`${view}.pic.turn(false); 1`);
    await holds('v.pic.resting', 30000);
    const settled = Date.now() - began;
    // Turned by hand for a second and a half: what a picture costs, and how many come.
    const box = await js(`(() => { const r = document.querySelector('.mem-stage').getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; })()`);
    const work = await js(`(async () => {
      const el = document.querySelector('.mem-stage'); const s = ${view}.pic.stats;
      const send = (type, x, y) => el.dispatchEvent(new PointerEvent(type, { pointerId: 1, button: 0, clientX: x, clientY: y, bubbles: true, shiftKey: false }));
      el.setPointerCapture = () => {};
      const x0 = ${box.x} + 14, y0 = ${box.y} + 14;
      send('pointerdown', x0, y0);
      const at = [s.frames, s.ms]; s.worst = 0; const gaps = []; let last = performance.now(); const start = last;
      await new Promise((done) => { const step = (t) => { const now = performance.now(); gaps.push(now - last); last = now; if (now - start > 1500) return done(); send('pointermove', x0 + (now - start) * 0.2, y0 + (now - start) * 0.05); requestAnimationFrame(step); }; requestAnimationFrame(step); });
      send('pointerup', x0 + 300, y0 + 75);
      gaps.sort((a, b) => a - b);
      return { pictures: s.frames - at[0], perSecond: Math.round((s.frames - at[0]) / ((last - start) / 1000)), msEach: +((s.ms - at[1]) / Math.max(1, s.frames - at[0])).toFixed(2), worst: +s.worst.toFixed(1), slowest5of100: +gaps[Math.floor(gaps.length * 0.95)].toFixed(1) };
    })()`);
    numbers[`memory${count}`] = { ...facts, opened, settled, ...work };
    console.log(`     ${count}: ${JSON.stringify(numbers[`memory${count}`])}`);
    check(`${count}: the first picture comes at once`, facts.first < 300, facts);
    check(`${count}: at rest nothing is drawn`, await holds('v.pic.resting', 30000) && await js(`(async () => { const a = ${view}.pic.stats.frames; await new Promise((r) => setTimeout(r, 600)); return ${view}.pic.stats.frames === a; })()`));
    await js(`${view}.pic.fit(); 1`);
    await shot(`memory-3-${count}`);
    if (count === 300) await byHand();
    await close();
  }

  async function byHand() {
    const spot = await shown('(() => { const n = [...v.model?.nodes].filter((x) => x.reach).sort((a, b) => b.links.length - a.links.length)[0]; return { id: n.id, ...v.pic.where(n) }; })()');
    await mouse('mouseMove', spot.x, spot.y);
    await mouse('mouseDown', spot.x, spot.y);
    await mouse('mouseUp', spot.x, spot.y);
    check('a click on a stone opens its card', await holds('v.node && !el.querySelector(".mem-card").hidden'), spot);
    await wait(700);
    await shot('memory-4-chosen');
    const parts = await shown('[...el.querySelectorAll(".mem-rels h4")].map((h) => h.textContent)');
    check('with what it hangs together with', parts.length > 0, parts);
    await js(`document.querySelector('.mem-rel-go').click(); 1`);
    check('a connection leads on', await holds(`v.node && v.node.id !== ${JSON.stringify(spot.id)}`));
    await key('Escape');
    await js(`document.querySelector('.mem-search input').focus(); 1`);
    await type('importer');
    check('a search leaves what fits', await holds('v.left && v.left.size > 0 && v.left.size < 80 && [...v.left].every((n) => n.words.includes("importer"))'));
    await wait(900);
    await shot('memory-5-search');
    await key('Escape');
    check('Escape empties the search first', await holds('!v.left && !!el'));
    await js(`document.querySelector('.mem-key[data-group="fact"]').click(); 1`);
    check('a kind is hidden in the legend', await holds('v.left && ![...v.left].some((n) => n.group === "fact")'));
    await js(`document.querySelector('.mem-key[data-group="fact"]').click(); 1`);
    for (const name of ['Flat', 'Sphere', 'Rings', '3D']) await press(name);
    await js(`document.querySelector('.mem-stage').focus(); 1`);
    const zoomed = await shown('v.pic.stats.frames');
    await key('+');
    await key('Left');
    check('the picture follows the keys', await holds(`v.pic.stats.frames > ${zoomed}`));
    await theme('light');
    await wait(900);
    await shot('memory-6-light');
    await press('List');
    await wait(200);
    await js(`[...document.querySelectorAll('.mem-row input')].slice(0, 3).forEach((b) => b.click()); 1`);
    await shot('memory-7-list');
    const had = await shown('v.model?.nodes.length');
    await press('Forget', '#memory-view .mem-many');
    check('three at once are forgotten', await holds(`v.model?.nodes.length === ${had} - 3`), await said());
    await press('Picture');
    await theme('dark');
  }

  // ── The brain of a work ──
  await open({ scope: 'brain' });
  check('a brain stands around its goal', await holds('v.model?.scope === "brain" && v.model?.nodes[0].kind === "goal"'));
  await wait(1200);
  await shot('memory-8-brain');
  // Two that say the same: made one by hand, and taken apart again.
  const inBrain = (id) => `v.model?.nodes.find((n) => n.id === '${id}')`;
  await js(`${view}.choose(${view}.model.byId.get('E7'), true); 1`);
  check('what was merged says from how many, with each wording', await holds('/Merged from 3/.test(el.querySelector(".mem-card").textContent) && /leaves out 4j/.test(el.querySelector(".mem-card").textContent)'));
  await press('Take apart');
  check('and is taken apart', await holds(`${inBrain('E7')} && !${inBrain('E7')}.drawn`), await said());
  await press('Merge with…');
  await press('List');
  await js(`[...document.querySelectorAll('.mem-row-go')].find((b) => b.textContent.includes('Every multiple of 4')).click(); 1`);
  check('two are made one by hand, and the other steps into it', await holds(`${inBrain('E7')}?.drawn?.length === 1 && !${inBrain('E6')}`), await said());
  await js(`[...document.querySelectorAll('.toast button')].filter((b) => b.textContent.startsWith('Undo')).pop()?.click(); 1`);
  check('and that is taken back', await holds(`!!${inBrain('E6')}`), await said());
  await press('Picture');
  await js(`${view}.choose(${view}.model.byId.get('E1')); 1`);
  await press('How it stands');
  await wait(200);
  await js(`[...document.querySelectorAll('[role^="menuitem"]')].find((b) => b.textContent.trim().startsWith('Refuted')).click(); 1`);
  await wait(300);
  await type('counted wrong');
  await press('Refute', 'dialog[open]');
  check('what rests on a refuted one is doubtful', await holds('v.model.byId.get("E1").state === "refuted" && !!v.model.byId.get("E2").doubtful'), await said());
  await js(`${view}.choose(${view}.model.byId.get('E15')); 1`);
  await press('Strike');
  check('struck', await holds('v.model.byId.get("E15").gone'), await said());
  await js(`${view}.choose(${view}.model.byId.get('E15')); 1`);
  await press('Bring back');
  check('and brought back', await holds('!v.model.byId.get("E15").gone'), await said());
  // What the agent adds appears by itself.
  await answer('/memory brain odd-sums-1a2b add It also holds for 0');
  await js(`(async () => { const { emit } = await import('./js/bus.js'); const c = window.__meccha.currentChat(); for (const rev of [41, 42]) { c.live.brain = { id: 'odd-sums-1a2b', name: 'Sums of odd numbers', rev }; emit('live', c.id); } })(); 1`);
  check('what the agent adds appears', await holds('v.model?.nodes.some((n) => n.text === "It also holds for 0")'));
  await close();

  // ── All of it gone, by keys alone, while the memory lies open ──
  await answer('/memory play 300');
  await open();
  const dialog = (expr) => js(`(() => { const d = document.querySelector('dialog.clear-memory[open]'); return ${expr}; })()`);
  const says = async (expr, ms = 5000) => { for (const end = Date.now() + ms; Date.now() < end; await wait(60)) if (await dialog(expr)) return true; return false; };
  await js(`document.querySelector('.mem-search input').focus(); 1`);
  await tabTo('Clear memory');
  await key('Enter');
  check('clearing the memory first says how much there is, and Cancel has the focus', await says('!!d && !d.querySelector(".danger").disabled') && (await focus()) === 'Cancel', [await focus(), await dialog('d && d.textContent')]);
  await shot('memory-10-clear');
  await key('Enter');
  check('Enter alone clears nothing', (await dialog('!d')) && (await shown('v.model?.nodes.length > 100')));
  // Only one kind, from the legend: nothing but notes is shown, so the button means those.
  await js(`[...document.querySelectorAll('.mem-key')].filter((b) => b.dataset.group !== 'note').forEach((b) => b.click()); document.querySelector('.mem-clear').focus(); 1`);
  check('with only notes shown the button is for the notes', (await focus()) === 'Clear notes', await focus());
  await key('Enter');
  await says('/^Clear \\d+ notes$/.test(d.querySelector(".danger").textContent)');
  check('and just those are ticked', (await dialog('[...d.querySelectorAll(".clear-row input")].filter((b) => b.checked).length')) === 1, await dialog('d.querySelector(".danger").textContent'));
  await shot('memory-10-notes');
  await key('Tab');
  check('the button says what goes', /^Clear \d+ notes$/.test(await focus()), await focus());
  await key('Enter');
  check('the notes are gone, the rest stays', await holds('v.model?.nodes.length > 100 && !v.model.nodes.some((n) => n.kind === "note" && n.reach === "folder")') && /Cleared: \d+ notes/.test(await said()), await said());
  await js(`document.querySelector('.mem-clear').focus(); 1`);
  await key('Enter');
  await says('!!d && !d.querySelector(".danger").disabled');
  await key('Tab', ['shift']);
  await tabTo('Clear everything');
  await key('Enter');
  check('then it is cleared, and the picture is empty at once', await holds('v.model?.nodes.length === 0 && !el.querySelector(".mem-empty").classList.contains("hidden")') && /Cleared: /.test(await said()), await said());
  await press('Brains');
  check('the brains too', await holds('/No work has a brain yet/.test(el.textContent)'));
  await press('This chat');
  check('and what this chat kept', await holds('v.model?.scope === "chat" && v.model.nodes.length === 0'));
  await shot('memory-11-cleared');
  await close();
}

/** With the real program, in the folders of this run: something is remembered, all is cleared, nothing is left on the disk. */
async function clearing({ js, call, until, shot, check, project }) {
  const own = process.env.MECCHA_CONFIG_DIR || '';
  // It deletes: never in anybody's own folder.
  if (!/^meccha-playtest-/.test(path.basename(path.dirname(own)))) return void check('the memory is cleared in a folder of this run only', false, own);
  const words = 'The ferry to Wrenhaven has a green funnel';
  const holding = () => fs.readdirSync(own, { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => path.join(f.parentPath, f.name))
    // The chat itself stays, and with it what was typed there.
    .filter((f) => !/[\\/](sessions|projects)[\\/].*\.jsonl$/.test(f) && fs.readFileSync(f).includes(words)).map((f) => path.relative(own, f));
  const line = (text) => js(`(async () => { const m = await import('./js/settings/session.js'); const r = await m.runLine(${JSON.stringify(text)}, { inChat: true }); return { ok: r.ok, markdown: r.markdown, data: r.data }; })()`);
  await call('createChat');
  await call('engine.send', 'PLAY: hello');
  await until('m.idle()');
  const kept = await line(`/memory add everywhere ${words}`);
  const there = holding();
  check('something is remembered on the disk', kept.ok && there.length > 0, [kept, there]);
  await js(`window.__meccha.runAction('memory.clear'); 1`);
  const dialog = (expr) => js(`(() => { const d = document.querySelector('dialog.clear-memory[open]'); return ${expr}; })()`);
  const holds = async (expr) => { for (const end = Date.now() + 10000; Date.now() < end; await new Promise((r) => { setTimeout(r, 80); })) if (await dialog(expr)) return true; return false; };
  check('the program counts it', await holds('!!d && !d.querySelector(".danger").disabled'), await dialog('d && d.textContent'));
  await shot('25-clear-memory');
  await js(`document.querySelector('dialog.clear-memory .danger').click(); 1`);
  await holds('!d || !!d.querySelector("[role=alert]")');
  check('all of it is cleared, and nothing says it could not be', await dialog('!d'), await dialog('d && d.textContent'));
  check('it is in no file any more, old versions and lists for searching included', holding().length === 0, holding());
  const undo = await line('/memory undo');
  check('and undo does not bring it back', holding().length === 0, undo);
  await js(`document.querySelector('dialog.clear-memory')?.closeWith(); 1`);
  await call('engine.send', 'PLAY: hello');
  await until('m.idle()');
  check('the chat goes on', await until(`m.replyText().includes('HELLO-OK')`, 3000));
}

module.exports = { memory, clearing };
