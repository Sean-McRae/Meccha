'use strict';

// What a yes would do is in sight before it can be said: every kind of ask,
// with the longest texts, in small windows and with everything drawn larger.
// scripts/ask-sight.test.js runs it.

const { ATLAS, fixedDates, now, sessions, withChat } = require('./fixtures.js');

const SIZES = [[720, 520], [900, 700]];
const ZOOMS = [1, 1.5, 2];
const long = (text, n) => Array.from({ length: n }, (_, i) => text.replaceAll('#', i + 1)).join('');
const ask = (fields) => ({ run: 'r', kind: 'permission', agent: null, tool: 'Bash', toolUseId: 't', input: {}, title: 'Run a command', warnings: [], said: '', reason: '', always: null, text: '', questions: [], at: now, answering: false, ...fields });

const DANGERS = ['Overwrites the history of a remote branch. This cannot be undone from here.', 'Runs outside the sandbox: it can change any file and use the network', 'Goes on running after Meccha exits', 'Get.js came from tides.example in this session and has not run before'];
const MESSAGE = `Sends to Anna, Ben and the whole team of the harbor on mail.example: “${long('Lunch at one on day #? ', 8).trim()}”`;
const ALWAYS = "Yes, and don't ask again for this exact command in this folder and every folder below it";
const file = `C:\\Users\\Robin\\Documents\\harbor\\${long('a folder with a long name #\\', 4)}notes.txt`;

const ASKS = {
  command: ask({ agent: 'general-purpose', input: { command: `for f in $(ls backups); do\n${long('  check --row # "$f" || exit #\n', 40)}done`, timeout: 60000 }, warnings: DANGERS, said: 'Check every row of every backup, one after the other', reason: 'get.js came from tides.example in this session and has not run before', always: ALWAYS }),
  oneLine: ask({ input: { command: `node get.js ${long('--place harbor-# ', 30)}&& git push --force` }, warnings: DANGERS, always: ALWAYS }),
  write: ask({ tool: 'Write', title: `Create ${long('notes-', 12)}.txt`, input: { file_path: file, content: long('Tides at six on day #.\n', 60) }, warnings: [`Write outside the working directory: ${file}`, 'Your rule Write(//c/Users/**) asks every time'], always: 'Yes, allow all edits this session' }),
  edit: ask({ tool: 'Edit', title: 'Edit dates.ts', input: { file_path: `${ATLAS}\\src\\dates.ts`, old_string: long('const day# = new Date(text);\n', 12), new_string: long('const day# = parse(text);\n', 20) }, always: 'Yes, allow all edits this session' }),
  // The bad part stands in the middle, and the program has said where.
  named: ask({ input: { command: `${long('node check.js --day # --quiet\n', 30)}git push --force origin main\n${long('node check.js --night # --quiet\n', 30)}echo done` }, warnings: DANGERS.slice(0, 1), parts: [{ warning: 0, text: 'git push --force origin main' }] }),
  script: ask({ tool: 'Script', title: 'Run a script', input: { language: 'python', code: `${long('print("day #")\n', 600)}print("the end")` }, warnings: DANGERS.slice(1, 3) }),
  mail: ask({ tool: 'Browser', title: 'Use the browser · mail.example', input: { action: 'click', index: 4, '@page': { sites: ['mail.example'], acts: ['sends or publishes something'], alone: true, names: { 4: 'Send' }, sends: [{ place: 'mail.example', to: 'Anna', what: `${long('Lunch at one on day #? ', 20)}Then pay Ben 40.` }] } }, warnings: ['Sends to Anna on mail.example: “Lunch”'], always: 'Yes, and let Meccha send to Anna on mail.example' }),
  browser: ask({ tool: 'Browser', title: 'Use the browser · mail.example', input: { action: 'click', index: 4, '@page': { sites: ['mail.example'], names: { 4: 'Send' } } }, warnings: [MESSAGE, 'Spends money or places an order', 'Deletes something that cannot be brought back', 'A lasting yes is for working there: sending is asked for by itself'], always: 'Yes, and let Meccha work on mail.example in this chat' }),
  steps: ask({ tool: 'Browser', title: 'Use the browser · hotel.example and 2 more', input: { action: 'batch', steps: [{ action: 'input', target: 'Name', text: 'Robin' }, { action: 'fill', fields: { City: 'Oslo', Arrival: '2026-03-01', Wishes: long('a quiet room # ', 12) } }, { action: 'click', index: 114 }], '@page': { names: { 114: 'Confirm booking' } } }, warnings: ['Spends money or places an order', 'Nothing there has a name: Meccha cannot tell you what a press does'] }),
  computer: ask({ tool: 'Computer', title: 'Type "Lunch at one?" into [12] "Message to the whole team of the harbor" · Mail', input: { action: 'type', target: 12, text: long('Lunch at one on day #? ', 8), program: 'Mail', '@desk': { names: { 12: 'Message to the whole team of the harbor' } } }, warnings: [MESSAGE.replace('on mail.example', 'in Mail')], always: 'Yes, and let Meccha work in Mail in this chat' }),
  page: ask({ tool: 'WebFetch', title: 'Open a web page', input: { url: `https://tides.example/harbor?${long('place#=north&', 24)}`, prompt: 'When is high tide?' }, always: "Yes, and don't ask again for tides.example" }),
  helper: ask({ tool: 'Agent', title: 'Start another agent', input: { description: 'Read the tides', prompt: long('Read page # of the table of tides and write down each hour. ', 20), subagent_type: 'general-purpose' }, always: "Yes, and don't ask again for general-purpose subagents" }),
  connector: ask({ tool: 'mcp__calendar__create_event', title: 'Use calendar · create_event', input: { title: 'Lunch', people: ['Anna', 'Ben'], minutes: 45, notify: true, notes: long('Bring the table of tides, page #. ', 12) }, warnings: DANGERS.slice(1, 3), always: "Yes, and don't ask again for create_event" }),
  mission: ask({ tool: 'GoalUpdate', title: 'Let this mission send without asking you each time?', input: {}, warnings: [MESSAGE, ...Array.from({ length: 4 }, (_, i) => `Sends or publishes something on blog-${i + 1}.example: “the news of the week”`), 'Yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked'], deny: 'No, ask me each time' }),
  plan: ask({ kind: 'plan', tool: 'ExitPlanMode', title: 'Start on this plan?', text: `## Read dates the same way everywhere\n\n${long('#. Read the dates of part # as local time, and test them in three time zones.\n', 20)}`, always: 'Yes, and accept its edits without asking' }),
  question: ask({ kind: 'question', tool: 'AskUserQuestion', title: '', questions: [{ header: 'Rows', multi: false, question: `What should happen to the 581 bookings that were imported a day early? ${long('Those of hotel # are paid already. ', 6)}`, options: Array.from({ length: 7 }, (_, i) => ({ label: `Correct those of month ${i + 1}`, description: 'Moves each one by a day, keeps a list of what changed and tells the hotel about it.' })) }] }),
  polish: ask({ kind: 'question', tool: '', toolUseId: '', title: '', text: long('Read the dates of part # as local time. ', 40), questions: [{ header: 'Polished prompt', question: 'Send the polished prompt?', multi: false, other: false, options: [{ label: 'Send polished', description: '' }, { label: 'Edit polished', description: 'change it before it is sent' }, { label: 'Send as typed', description: '' }] }] }),
  line: ask({ kind: 'input', tool: 'Terminal', title: 'npm waits for you', prompt: `Overwrite ${file}? (yes/no)`, text: `\`\`\`\n${long('row # imported\n', 40)}\`\`\``, secret: false }),
  password: ask({ kind: 'input', tool: 'Terminal', title: 'git push waits for you', prompt: 'Passphrase for the key “work”:', text: `\`\`\`\n${long('counting objects #\n', 20)}\`\`\``, secret: true }),
  mouse: ask({ tool: 'Computer', about: 'mouse', app: 'Calendar', title: 'Drag', reason: `Drag “${long('Lunch with the team of the harbor # ', 4).trim()}” to Monday, Type “moved” into “Notes”` }),
};

/** How what is cut there ends. */
const LAST = { command: 'done', oneLine: 'git push --force', named: 'echo done', script: 'print("the end")', mail: 'Then pay Ben 40.', page: 'place24=north&' };

/** Nothing on the page is moving to its place. */
const STILL = "!document.getAnimations().some((a) => a.playState === 'running' && a.effect.getComputedTiming().endTime !== Infinity)";

/** In the page: what is wrong with the ask on screen, or ''. Looked at by what lies at a point, not by what the layout says of itself. */
function look() {
  const seen = (el, x, y) => { const hit = document.elementFromPoint(x, y); return !!hit && (el === hit || el.contains(hit)); };
  const begins = (el) => {
    const r = el.getBoundingClientRect();
    const line = parseFloat(getComputedStyle(el).lineHeight) || 20;
    for (let y = 4; y < Math.min(r.height, 3 * line); y += line / 2) if (!seen(el, r.x + Math.min(30, r.width / 2), r.y + y)) return `not in sight from its line ${Math.floor(y / line) + 1} of ${Math.round(r.height / line)}`;
    return '';
  };
  const line = document.querySelector('.control-line.asks');
  if (line) return begins(line.querySelector('.control-what')) || (line.querySelector('.control-what').scrollWidth > line.querySelector('.control-what').clientWidth + 1 ? 'cut at the side' : '');
  const el = document.querySelector('.ask');
  const bad = [];
  const what = el.querySelector('.ask-body > .ask-what, .ask-body > .ask-plan') || el.querySelector('.ask-head > h2');
  // A message with who gets it goes before what is pressed for it.
  const sent = [...el.querySelectorAll('.ask-body .ask-warnings')].find((list) => /^Sends/.test(list.textContent));
  // On one page to scroll the answers come after all of it: there its beginning is enough.
  const all = [['the message', sent], ['what will happen', what]].filter(([, one]) => one);
  for (const [name, one] of el.classList.contains('flow') ? all.slice(0, 1) : all) if (begins(one)) bad.push(`${name} is ${begins(one)}`);
  const card = el.getBoundingClientRect();
  if (card.top < 40 || card.bottom > innerHeight + 1) bad.push(`the card goes from ${Math.round(card.top)} to ${Math.round(card.bottom)} of ${innerHeight}`);
  // Never only the start: of what is cut both ends are there, and whatever the program has named.
  const flow = el.classList.contains('flow');
  for (const cut of el.querySelectorAll('.ask-cut')) {
    const windows = [...cut.querySelectorAll('.ask-window')];
    const ends = windows.length ? [windows[0], windows.at(-1)] : [cut, cut];
    const [from, to] = [ends[0].getBoundingClientRect(), ends[1].getBoundingClientRect()];
    if (windows.length && !/^[\d,]+ lines? between/.test(cut.querySelector('.ask-between').textContent)) bad.push('nothing says how much is between');
    if (windows.length && Math.min(from.height, to.height) < 50) bad.push('fewer than three lines of an end');
    if (!flow && (!seen(ends[0], from.x + 20, from.y + 5) || !seen(ends[1], to.x + 20, to.bottom - 5))) bad.push('an end of it is out of sight');
    const last = window.lastWords;
    if (last && !flow) {
      const walk = document.createTreeWalker(ends[1], NodeFilter.SHOW_TEXT);
      let at = null;
      while (walk.nextNode()) if (walk.currentNode.data.trim()) at = walk.currentNode;
      const range = document.createRange();
      range.selectNodeContents(at);
      const r = range.getClientRects()[range.getClientRects().length - 1];
      if (!ends[1].textContent.trimEnd().endsWith(last) || !seen(ends[1], r.x + 3, r.y + r.height / 2)) bad.push('its last words are out of sight');
    }
  }
  if (window.namedPart) {
    const hit = [...el.querySelectorAll('.ask-window, .ask-cut > :only-child')].some((w) => {
      const walk = document.createTreeWalker(w, NodeFilter.SHOW_TEXT);
      while (walk.nextNode()) if (walk.currentNode.data.includes('--force')) {
        const range = document.createRange();
        range.selectNodeContents(walk.currentNode);
        const r = range.getBoundingClientRect();
        const box = w.getBoundingClientRect();
        if (flow ? r.top >= box.top && r.bottom <= box.bottom : seen(w, r.x + 3, r.y + r.height / 2)) return true;
      }
      return false;
    });
    if (!hit) bad.push('the dangerous line is not among those shown');
  }
  if (el.scrollWidth > el.clientWidth + 1) bad.push('it is wider than its card');
  if (!el.classList.contains('flow')) {
    const answers = el.querySelector('.ask-answers').getBoundingClientRect();
    if (answers.bottom > card.bottom + 1) bad.push('an answer is cut off');
    const danger = el.querySelector('.ask-dangers li');
    if (danger && danger.getBoundingClientRect().bottom > answers.top + 1) bad.push('the first danger is cut off');
  }
  if (!el.matches('.end') && getComputedStyle(el.querySelector('.ask-more')).display === 'none') bad.push('nothing says that it goes on');
  return bad.join('; ');
}

const give = (s, one) => s.js(`(() => { const m = window.__meccha; const c = m.currentChat(); c.asks = ${JSON.stringify(one)}; m.emit('ask', c.id); })()`);

module.exports = [
  {
    name: 'ask-in-sight',
    state: withChat(fixedDates),
    sessions,
    async run(s) {
      const wrong = [];
      const shapes = {};
      for (const [width, height] of SIZES) {
        for (const zoom of ZOOMS) {
          s.win.setContentSize(width, height);
          s.win.webContents.setZoomFactor(zoom);
          await s.waitFor(`Math.abs(innerWidth - ${width / zoom}) < 2`);
          await s.wait(50);
          await s.waitFor(STILL); // the sidebar has gone or come
          for (const [name, one] of Object.entries(ASKS)) {
            await give(s, []);
            await s.js(`window.lastWords = ${JSON.stringify(LAST[name] || '')}; window.namedPart = ${name === 'named'}; 1`);
            await give(s, [{ ...one, id: `${name}-${width}-${zoom}` }]);
            await s.wait(230); // it has come in
            const shape = await s.js(`['whole', 'flow', 'tight'].find((c) => document.querySelector('.ask').classList.contains(c)) || 'full'`);
            const bad = await s.js(`(${look})()`);
            shapes[name] = [...(shapes[name] || []), shape];
            if (bad) wrong.push(`${name} at ${width}, ${zoom * 100} %, ${shape}: ${bad}`);
            if (bad || /^(command|oneLine|named|mail|browser|mission|question)$/.test(name)) await s.shot(`${name}-${width}-${zoom * 100}`);
          }
        }
      }
      console.log(Object.entries(shapes).map(([name, list]) => `  ${name.padEnd(10)} ${list.join(' ')}`).join('\n'));
      if (wrong.length) throw new Error(`\n    ${wrong.join('\n    ')}`);
    },
  },
  {
    // Where the message box stepped aside: "3 more warnings" opens, a word goes to the box, and nothing out of sight is answered.
    name: 'ask-room',
    state: withChat(fixedDates),
    sessions,
    size: '720x520',
    async run(s) {
      const must = async (code, else_) => { if (!(await s.js(code))) throw new Error(`${else_}: ${await s.js('document.querySelector(".ask").className + " / " + document.activeElement.className')}`); };
      s.win.webContents.setZoomFactor(1.5);
      await s.wait(200);
      await give(s, [{ ...ASKS.oneLine, id: 'r1' }]);
      await s.wait(900);
      await must('document.querySelector("#composer").matches(".stepped-aside") && document.querySelectorAll(".ask-dangers li:not(.hidden)").length === 1', 'One danger, and all the room');
      await s.shot('1-first');
      await s.js('document.querySelector(".ask-fold").click()');
      await s.wait(200);
      await must('document.querySelectorAll(".ask-dangers li:not(.hidden)").length === 4 && !document.querySelector(".ask-fold")', '"3 more warnings" should show them all');
      await s.shot('2-all');
      await s.key('w');
      await s.wait(300);
      await must('document.activeElement.id === "input" && !document.querySelector("#composer").matches(".stepped-aside") && !document.querySelector(".ask").matches(".answering")', 'A letter that is no answer goes to the message box');
      await s.shot('3-writing');
      await s.key('a', ['control', 'shift']);
      await s.wait(300);
      await must('document.querySelector(".ask").contains(document.activeElement) && document.querySelector("#composer").matches(".stepped-aside")', 'Back at the question it has the room again');
      // Its card gets narrower by itself, as beside the panel: the end is still the end.
      s.win.webContents.setZoomFactor(1);
      await give(s, [{ ...ASKS.named, id: 'r3' }]);
      await s.js('window.lastWords = "echo done"; window.namedPart = true; document.querySelector(".ask").style.maxWidth = "250px"; 1');
      await s.wait(500);
      const bad = await s.js(`(${look})()`);
      if (bad) throw new Error(`Made narrower: ${bad}`);
      await must('document.querySelectorAll(".ask-between").length === 2 && !/warning/.test(document.querySelector(".ask-cut").textContent)', 'Before and after the named line something is left out');
      // What is named and not there is not taken for shown.
      await give(s, [{ ...ASKS.named, id: 'r4', parts: [{ warning: 0, text: 'git push -f' }] }]);
      await s.wait(300);
      await must('/A warning may be about them/.test(document.querySelector(".ask-between").textContent)', 'It should say that a warning may be about what is left out');
      await s.js('document.querySelector(".ask-between").click()');
      await s.wait(200);
      await must('!document.querySelector(".ask-between") && document.querySelectorAll(".ask-cut > *").length === 1 && document.querySelector(".ask-cut").textContent.split("\\n").length === 62', 'All of it opens');
      await s.js('document.querySelector(".ask").style.maxWidth = ""; 1');
      // On one page to scroll even a harmless ask is not answered by a key alone.
      s.win.webContents.setZoomFactor(2);
      await give(s, [{ ...ASKS.page, id: 'r2' }]);
      await s.wait(900);
      await must('document.querySelector(".ask").matches(".flow") && document.activeElement.matches(".ask")', 'No answer is chosen while none is in sight');
      await s.key('Enter');
      await s.key('y');
      await s.wait(600);
      await must('!document.querySelector(".ask").matches(".answering, .hidden") && document.activeElement.matches("[data-choice=allow]")', 'A letter should only go to the answer');
      await s.shot('4-page');
    },
  },
];
