'use strict';

// npm run playtest: drives the real window with the real CLI, takes pictures
// and writes a report. By default the model is a small server on this computer
// that answers from a script (playtest-server.js), with a configuration of its
// own, so the run needs no model, touches none of the person's chats and says
// the same every time. `--real-model` talks to the configured model instead.
// A program that has no `meccha live` yet is stood in for by
// scripts/fake-live.js, which asks the same server.

const { app } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const http = require('node:http');

const { playtestDir, realModel } = require('./flags.js');
const { startModelServer } = require('./playtest-server.js');
const chat = require('./chat.js');

let work = null; // everything this run writes, removed at the end
let model = null;
let updates = null;
let copied = '';
let standIn = false; // for `meccha live`

const clipboard = { writeText: (text) => { copied = text; }, readText: () => copied };
const project = () => path.join(work, 'project');
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ── What the scripted model says ───────────────────────────────────────────

const BEAT = 'node beat.js';
const LONG = Array.from({ length: 400 }, (_, i) => `Line ${i + 1} of a long reply.`).join('\n');

function answer({ ask, results }) {
  const said = (name) => ask.includes(`PLAY: ${name}`);
  if (/Read the file word\.txt/.test(ask)) return results.length ? [{ text: `It says ${/harbor-\w+/.exec(results[0])}.` }] : [{ tool: 'Read', input: { file_path: 'word.txt' } }];
  if (said('hello')) return [{ think: 'A greeting. Short is right.' }, { text: 'HELLO-OK. **Bold**, `code` and a list:\n\n- one\n- two' }];
  if (said('long prompt')) return [{ text: `LENGTH-${ask.length}-${ask.trimEnd().endsWith('END') ? 'WHOLE' : 'CUT'}` }];
  if (said('work')) {
    if (!results.length) return [{ text: 'I will read the notes first.' }, { tool: 'Read', input: { file_path: path.join(project(), 'notes.txt') } }];
    if (results.length === 1) return [{ tool: 'Write', input: { file_path: path.join(project(), 'answer.txt'), content: 'forty-two\n' } }];
    return [{ text: /harbor/.test(results[0]) ? 'WORK-DONE: the notes speak of a harbor.' : `The notes were not there: ${results[0]}` }];
  }
  if (said('needs a yes')) {
    if (!results.length) return [{ text: 'This needs a folder.' }, { tool: 'Bash', input: { command: 'node make.js made-by-playtest', description: 'Make a folder' } }];
    return [{ text: /said no|not allowed|denied/i.test(results[0]) ? 'WAS-REFUSED' : 'WAS-ALLOWED' }];
  }
  if (said('question')) {
    if (results.length) return [{ text: `CHOSEN: ${/(Red|Blue|The old one)/.exec(results[0])[1]}` }];
    return [{ tool: 'AskUserQuestion', input: { questions: [{ header: 'Boat', question: 'Which boat goes first?', multiSelect: false, options: [{ label: 'Red', description: 'The fast one' }, { label: 'Blue', description: 'The big one' }] }] } }];
  }
  if (said('plan')) return results.length ? [{ text: 'PLAN-GOES' }] : [{ tool: 'ExitPlanMode', input: { plan: '# Paint the boats\n\n1. Sand\n2. Paint' } }];
  if (said('see')) return results.length ? [{ text: 'SEEN-OK' }] : [{ tool: 'Computer', input: { what: 'Look at the harbor' } }];
  if (said('steered')) return [{ text: 'STEERED-OK' }];
  if (said('next one')) return [{ text: 'NEXT-OK' }];
  if (said('crash')) return [{ text: 'CRASH-START and then' }, { crash: 9 }];
  if (said('helper')) {
    if (!results.length) return [{ tool: 'Agent', input: { description: 'Count the boats', prompt: 'PLAY: slow HELP', subagent_type: 'general-purpose' } }];
    return [{ text: `HELPER-BACK ${'and so on '.repeat(20)}`, pace: 60 }];
  }
  if (said('slow')) return [{ text: `${/slow (\w+)/.exec(ask)[1]}-START ${'and on it goes '.repeat(30)}${/slow (\w+)/.exec(ask)[1]}-END`, pace: 40 }];
  if (said('endless')) return results.length ? [{ text: LONG, pace: 60 }] : [{ text: 'STOP-ME: starting a command that runs for a minute.' }, { tool: 'Bash', input: { command: BEAT } }];
  if (said('after the stop')) return [{ text: 'AFTER-STOP-OK' }];
  if (said('no key')) return [{ status: 401, body: '{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}' }];
  return null;
}

// ── Before the app starts ──────────────────────────────────────────────────

/** A place of its own for everything, set before Electron asks where files go. */
function prepare() {
  // What earlier runs could not remove while they still had it open.
  for (const name of fs.readdirSync(os.tmpdir())) {
    if (!name.startsWith('meccha-playtest-')) continue;
    const old = path.join(os.tmpdir(), name);
    try {
      if (Date.now() - fs.statSync(old).mtimeMs > 3600e3) fs.rmSync(old, { recursive: true, force: true });
    } catch {}
  }
  work = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'meccha-playtest-'));
  if (!app.commandLine.hasSwitch('user-data-dir')) app.setPath('userData', path.join(work, 'app'));
  fs.mkdirSync(app.getPath('userData'), { recursive: true });
  if (realModel) return;
  for (const name of Object.keys(process.env)) {
    // Neither a key nor an address of the person's shell.
    if (/^(ANTHROPIC|OPENAI)_|^MECCHA_(PROTOCOL|MODEL|MAX_RETRY_TIME)$/.test(name)) delete process.env[name];
  }
  process.env.MECCHA_CONFIG_DIR = path.join(work, 'config');
  fs.mkdirSync(process.env.MECCHA_CONFIG_DIR);
  const dir = project();
  fs.mkdirSync(path.join(dir, 'src'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'notes.txt'), 'The boats leave the harbor at six.\n');
  fs.writeFileSync(path.join(dir, 'src', 'tide tables.js'), '// high at six\n');
  fs.writeFileSync(path.join(dir, 'beat.js'), "const fs = require('fs');\nsetInterval(() => fs.appendFileSync('beat.txt', '.'), 100);\nsetTimeout(() => process.exit(), 60000);\n");
  // Not one of the commands that need no yes when edits are accepted.
  fs.writeFileSync(path.join(dir, 'make.js'), "require('fs').mkdirSync(process.argv[2]);\n");
  // A window that was closed under version 0.22.5.
  fs.writeFileSync(
    path.join(app.getPath('userData'), 'desktop-state.json'),
    JSON.stringify({
      workspaces: [{ path: dir, name: 'project' }],
      activeWorkspace: dir,
      view: 'chat',
      permissionMode: 'acceptEdits',
      activeChat: {},
      chats: {
        old: { id: 'old', workspace: dir, title: 'A chat from before', sessionId: null, model: 'play-large', untrusted: false, updatedAt: 1, messages: [{ role: 'user', text: 'Hello' }, { role: 'assistant', blocks: [{ type: 'text', text: 'Hello there.' }], done: false, notes: [] }] },
      },
    })
  );
}

function configure(provider) {
  fs.writeFileSync(path.join(process.env.MECCHA_CONFIG_DIR, 'config.json'), JSON.stringify(provider ? { provider } : {}, null, 2));
}

const scripted = (fields = {}) => ({ protocol: 'anthropic', base_url: model.url, model: 'play-large', small_model: 'play-small', auth: 'x-api-key', api_key: 'play-key-0001', ...fields });

async function servers() {
  if (!realModel && !(await chat.hasLive())) {
    standIn = true;
    chat.useStandIn({ file: process.execPath, args: [path.join(__dirname, '..', 'scripts', 'fake-live.js')], env: { ELECTRON_RUN_AS_NODE: '1' } });
  }
  if (!realModel) {
    model = await startModelServer(answer);
    configure(scripted());
  }
  if (!process.env.MECCHA_PLAYTEST_REAL_UPDATE) {
    updates = await startFakeUpdateServer();
    process.env.MECCHA_UPDATE_URL = updates.url;
  }
}

// A release page like GitHub's, with a version newer than any.
function startFakeUpdateServer() {
  const fakeVersion = '9.9.9';
  const names = [
    `Meccha-${fakeVersion}-linux-x64.tar.gz`,
    `Meccha-${fakeVersion}-linux-x86_64.AppImage`,
    `Meccha-${fakeVersion}-win-x64.exe`,
    `Meccha-${fakeVersion}-win-x64.zip`,
    `Meccha-${fakeVersion}-mac-x64.zip`,
    `Meccha-${fakeVersion}-mac-x64.dmg`,
    `Meccha-${fakeVersion}-mac-arm64.zip`,
  ];
  const payload = Buffer.alloc(256 * 1024, 7);
  const digest = `sha256:${require('node:crypto').createHash('sha256').update(payload).digest('hex')}`;
  let base = '';
  const server = http.createServer((req, res) => {
    if (req.url === '/releases/latest') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          tag_name: `v${fakeVersion}`,
          body: 'Playtest release',
          html_url: 'https://example.test/release',
          assets: names.map((name) => ({
            name,
            size: payload.length,
            digest,
            url: `${base}/api/asset/${encodeURIComponent(name)}`,
            browser_download_url: `${base}/asset/${encodeURIComponent(name)}`,
          })),
        })
      );
      return;
    }
    if (req.url && req.url.startsWith('/api/asset/')) {
      // Like GitHub's API asset endpoint: JSON unless octet-stream is asked for.
      if (!String(req.headers.accept || '').includes('application/octet-stream')) {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ message: 'metadata only', url: `${base}${req.url}` }));
        return;
      }
      res.writeHead(302, { Location: `${base}/asset/${req.url.slice('/api/asset/'.length)}` });
      res.end();
      return;
    }
    if (req.url && req.url.startsWith('/asset/')) {
      res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Content-Length': String(payload.length) });
      res.end(payload);
      return;
    }
    res.writeHead(404);
    res.end('not found');
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      base = `http://127.0.0.1:${server.address().port}`;
      resolve({ server, url: `${base}/releases/latest` });
    });
  });
}

// ── The run ────────────────────────────────────────────────────────────────

async function run(win) {
  const dir = path.resolve(playtestDir);
  fs.mkdirSync(dir, { recursive: true });
  const started = Date.now();
  const checks = [];
  const problems = [];
  const check = (name, ok, detail) => {
    const text = typeof detail === 'string' ? detail : detail === undefined ? '' : JSON.stringify(detail);
    checks.push({ name, ok: !!ok, detail: text.slice(0, 2000) });
    console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${ok ? '' : `\n     ${text.slice(0, 600)}`}`);
  };
  win.webContents.on('console-message', (event) => {
    if (event.level === 'error') problems.push(event.message);
  });
  const js = (code) => win.webContents.executeJavaScript(code, true);
  /** call('engine.send', 'text'): a function of window.__meccha, with plain arguments. */
  const call = (name, ...args) => js(`window.__meccha.${name}(${args.map((a) => JSON.stringify(a)).join(', ')})`);
  const get = (expr) => js(`(() => { const m = window.__meccha; if (!m) return null; const chat = m.currentChat(); const last = chat && chat.messages[chat.messages.length - 1]; return ${expr}; })()`);
  const until = async (expr, ms = 20000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      try {
        if (await get(expr)) return true;
      } catch {}
      await wait(100);
    }
    return false;
  };
  const shot = async (name) => {
    await wait(350);
    // The graphics process sometimes has no picture for a moment.
    let image = null;
    for (let i = 0; i < 5 && !image; i += 1) image = await win.webContents.capturePage().catch(() => wait(400));
    if (!image) return void console.log(`no picture: ${name}`);
    if (!image.isEmpty()) fs.writeFileSync(path.join(dir, `${name}.png`), image.toPNG());
  };
  const t = { win, dir, js, call, get, until, shot, check, wait };
  try {
    check('the window starts', await until(`document.documentElement.dataset.ready !== undefined`, 30000), problems);
    await basics(t);
    if (realModel) await withRealModel(t);
    else await withScriptedModel(t);
    await updateFlow(t);
  } catch (err) {
    check('the playtest ran to its end', false, String((err && err.stack) || err));
  }
  check('nothing went wrong in the page', problems.length === 0, problems.join('\n'));
  const seconds = Math.round((Date.now() - started) / 1000);
  fs.writeFileSync(path.join(dir, 'report.json'), JSON.stringify({ checks, seconds, realModel, at: new Date().toISOString(), platform: process.platform }, null, 2));
  const failed = checks.filter((c) => !c.ok).length;
  console.log(`${checks.length - failed} of ${checks.length} checks passed in ${seconds} s${standIn ? ', with the stand-in for `meccha live`' : ''}. Report and pictures: ${dir}`);
  chat.stopAll();
  await chat.settled();
  await wait(300);
  if (updates) updates.server.close();
  if (model) model.close();
  try {
    fs.rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  } catch {}
  app.exit(failed ? 1 : 0);
}

async function basics({ js, call, get, check, shot }) {
  const info = await js('window.meccha.info()');
  check('the meccha program is found and says its version', info.binaryFound && !!info.cliVersion, info);
  check('the page has no way to the system', await js(`typeof require === 'undefined' && typeof process === 'undefined'`));

  // Clipboard: without a menu, Windows and Linux depend on our own shortcuts.
  if (process.platform !== 'darwin') {
    const press = (key) => `document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: '${key}', ctrlKey: true, bubbles: true, cancelable: true })); await new Promise((r) => setTimeout(r, 200));`;
    await call('startNewChat');
    clipboard.writeText('PASTED-TEXT');
    const pasted = await js(`(async () => { const i = document.getElementById('input'); i.focus(); ${press('v')} return i.value === undefined ? i.textContent : i.value; })()`);
    check('paste into the message box', String(pasted).includes('PASTED-TEXT'), pasted);
    await js(`(async () => { document.getElementById('input').focus(); ${press('a')} ${press('x')} })()`);
    check('cut out of the message box', copied === 'PASTED-TEXT' && !(await js(`document.getElementById('input').value`)), copied);
  }
  check('every shared action is there', (await call('actionIds')).includes('chat.new'), await call('actionIds'));
  check('home', (await get('m.currentChat()')) === null);
  await shot('01-home');
}

async function withScriptedModel(t) {
  const { win, js, call, get, until, shot, check } = t;
  const bridge = (name, ...args) => js(`window.meccha.${name}(${args.map((a) => JSON.stringify(a)).join(', ')})`);
  await call('notify.installNotify');
  const dir = project();
  /** Press a button of the conversation with the mouse, as a person does. */
  const click = async (label) => {
    const find = `[...document.querySelectorAll('#transcript button')].filter((b) => b.textContent.trim() === '${label}' && !b.disabled).pop()`;
    if (!(await until(find.concat(' !== undefined'), 5000))) return false;
    await js(`${find}.scrollIntoView({ block: 'center' })`);
    await wait(300);
    const at = await js(`(() => { const b = ${find}; const r = b.getBoundingClientRect(); const x = Math.round(r.x + r.width / 2); const y = Math.round(r.y + r.height / 2); return { x, y, free: b.contains(document.elementFromPoint(x, y)) }; })()`);
    if (!at.free) return false;
    for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, x: at.x, y: at.y, button: 'left', clickCount: 1 });
    return true;
  };

  // What an older version saved.
  check('chats of 0.22.5 are there', await get(`m.state.chats.old.messages[1].stopped === true && m.state.prefs.onboarded === true`), await get('m.state.chats.old'));

  // The model connection.
  const provider = await bridge('providerGet');
  check('the connection is shown without its key', provider.ok && provider.configured && provider.hasKey && !JSON.stringify(provider).includes('play-key'), provider);
  const models = await bridge('modelsList');
  check('the server lists its models', models.ok && models.current === 'play-large' && models.models.length === 2, models);

  // A message typed by hand.
  await js(`document.getElementById('input').focus()`);
  await win.webContents.insertText('PLAY: hello');
  await js(`document.getElementById('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))`);
  check('a reply is written', (await until(`last && last.done && m.replyText().includes('HELLO-OK')`)), await get('last'));
  check('thinking is kept apart', await get(`last.blocks[0].type === 'thinking' && last.blocks[0].endedAt >= last.blocks[0].startedAt && last.blocks.length === 2`), await get('last && last.blocks'));
  check('the reply is saved as a session', !!(await get('chat.sessionId')));
  await shot('02-reply');

  // Words that would have been options, or too long for a command line.
  await call('engine.send', `- PLAY: long prompt ${'word '.repeat(12000)}END`);
  check('a long message that starts with a dash arrives whole', await until(`last.done && /LENGTH-600\\d\\d-WHOLE/.test(m.replyText())`), await get('last'));

  // Tools: reading, writing.
  await call('engine.send', 'PLAY: work');
  check('it reads and writes files', (await until(`last.done && m.replyText().includes('WORK-DONE')`)) && fs.existsSync(path.join(dir, 'answer.txt')), await get('last'));
  await shot('03-tools');

  // Meccha asks before it acts.
  const made = path.join(dir, 'made-by-playtest');
  const asking = () => until('chat.asks.length === 1 && !chat.asks[0].answering', 10000);
  const answerIt = async (given) => call('engine.answer', await get('chat.id'), await get('chat.asks[0].id'), given);
  await call('engine.send', 'PLAY: needs a yes');
  check('a command waits for a yes', (await asking()) && !fs.existsSync(made) && (await get('chat.asks[0].input.command')) === 'node make.js made-by-playtest', await get('chat.asks'));
  await shot('04-asks');
  check('an answer that was not offered counts for nothing', !!(await answerIt({ choice: 'sure' })).error && (await get('chat.asks.length')) === 1);
  await answerIt({ choice: 'deny', note: 'Not now' });
  check('no means no', (await until(`last.done && m.replyText().includes('WAS-REFUSED')`)) && !fs.existsSync(made) && (await get('chat.asks.length')) === 0, await get('last'));
  await call('engine.send', 'PLAY: needs a yes');
  await asking();
  await answerIt({ choice: 'allow' });
  check('yes lets it happen', (await until(`last.done && m.replyText().includes('WAS-ALLOWED')`)) && fs.existsSync(made), await get('last'));
  await shot('05-allowed');
  fs.rmdirSync(made);
  await call('engine.send', 'PLAY: needs a yes');
  check('and the yes was for once', await asking(), await get('last'));
  await call('engine.stop');
  check('stop ends a question too', await until('last.done && last.stopped && chat.asks.length === 0', 8000), await get('last'));
  await call('engine.send', 'PLAY: question');
  await asking();
  check('a question has its options', (await get(`chat.asks[0].kind === 'question' && chat.asks[0].questions[0].options.map((o) => o.label).join()`)) === 'Red,Blue', await get('chat.asks'));
  await answerIt({ answers: [{ labels: ['Blue'] }] });
  check('and the answer arrives', await until(`last.done && m.replyText().includes('CHOSEN: Blue')`), await get('last'));

  await call('engine.send', 'PLAY: plan');
  await asking();
  check('a plan is there to read', (await get('chat.asks[0].kind')) === 'plan' && (await get('chat.asks[0].text')).includes('2. Paint'), await get('chat.asks'));
  await answerIt({ choice: 'allow' });
  check('and is worked on after a yes', await until(`last.done && m.replyText().includes('PLAN-GOES')`), await get('last'));
  await call('createChat');
  await call('engine.send', 'PLAY: needs a yes');
  await asking();
  const news = require('./notify.js').told;
  const chatNow = await get('chat.id');
  check('a question that waits is notified, once', win.isFocused() || news.filter((n) => n.chatId === chatNow && /Needs your yes: node make\.js/.test(n.body)).length === 1, news);
  await answerIt({ choice: 'always' });
  await until('last.done');
  fs.rmdirSync(made);
  await call('engine.send', 'PLAY: needs a yes');
  check('always means always', (await until(`last.done && last.blocks.at(-1).text === 'WAS-ALLOWED'`)) && fs.existsSync(made), await get('last'));
  if (standIn) {
    await call('engine.send', 'PLAY: see');
    await until('last.done');
    const view = await get(`(last.blocks.find((b) => b.type === 'tool').views || [])[0]`);
    check('what Meccha sees is kept with the step', !!view && view.source === 'computer' && fs.existsSync(view.path), await get('last'));
    // A key that was typed is nowhere but in the process.
    await call('engine.send', '/key');
    check('a command asks for a key', (await until('chat.asks.length === 1')) && (await get(`chat.asks[0].kind === 'input' && chat.asks[0].secret === true`)), await get('chat.asks'));
    await answerIt({ text: 'very-secret-0815' });
    check('and it stays out of the chat', (await until(`last.done && last.markdown.includes('16 characters')`)) && !(await get('JSON.stringify(m.state)')).includes('very-secret'), await get('last'));
  }

  // Commands.
  await call('engine.send', '/memory');
  check('a command prints into the chat', await until(`last.role === 'command' && last.done && last.ok && last.markdown.length > 5`), await get('last'));
  await call('engine.send', '!echo SHELL-$((40 + 2))-OK');
  check('and one for the shell', await until(`last.role === 'command' && last.done && last.markdown.includes('SHELL-')`), await get('last'));
  const known = await call('engine.get', null, 'commands', { cwd: dir });
  check('the commands are known', known.ok && known.data.some((c) => (c.name || c) === 'memory'), known);

  // The clearer prompt is shown first: changed, it is a draft again; sent, it is the message.
  if (standIn) {
    await call('createChat');
    await call('engine.send', 'PLAY: polish this');
    await until('chat.asks.length === 1');
    await call('engine.answer', await get('chat.id'), await get('chat.asks[0].id'), { answers: [{ labels: ['Edit polished'] }] });
    check('a polished prompt can be changed before it is sent', await until(`m.idle() && chat.messages.length === 0 && document.getElementById('input').value === 'PLAY: polished words'`), await get('chat'));
    await js(`(() => { const i = document.getElementById('input'); i.value = ''; i.dispatchEvent(new Event('input')); return 1; })()`);
    await call('engine.send', 'PLAY: polish this');
    await until('chat.asks.length === 1');
    await call('engine.answer', await get('chat.id'), await get('chat.asks[0].id'), { answers: [{ labels: ['Send as typed'] }] });
    check('and what was typed can go as it is', await until(`last.done && !last.error && chat.messages[0].text === 'PLAY: polish this'`), await get('chat'));
  }

  // Writing while it works.
  await call('createChat');
  await call('engine.send', 'PLAY: slow STEER');
  await until(`m.replyText().includes('STEER-START')`);
  await call('engine.send', 'PLAY: steered');
  await call('engine.send', 'PLAY: next one', { when: 'next' });
  check('one goes into the reply, one waits', await get(`chat.queue.map((q) => q.when).join() === 'now,next'`), await get('chat.queue'));
  check('and each comes where it belongs', (await until(`m.idle() && m.replyText().includes('NEXT-OK')`)) && (await get(`chat.messages.length === 4 && chat.messages[1].blocks.some((b) => b.type === 'user' && b.text === 'PLAY: steered') && chat.queue.length === 0`)), await get('chat.messages'));

  // Two chats at once.
  const one = await call('createChat').then((c) => c.id);
  await call('engine.send', 'PLAY: slow ONE');
  const two = await call('createChat').then((c) => c.id);
  await call('engine.send', 'PLAY: slow TWO');
  const reply = (id) => `m.state.chats['${id}'].messages[1].blocks.filter((b) => b.type === 'text').map((b) => b.text).join('')`;
  check('two replies are written at the same time', await until(`m.engine.runningChats().length === 2 && ${reply(one)}.includes('ONE-START') && ${reply(two)}.includes('TWO-START')`), await get('m.engine.runningChats()'));
  await shot('06-two-at-once');
  await js(`void (location.href = 'https://example.org/')`);
  await new Promise((r) => setTimeout(r, 300));
  check('a link that is not followed ends no reply', (await get('m.engine.runningChats().length')) === 2, await get('m.engine.runningChats()'));
  require('./window.js').outside.length = 0;
  check('both end, each in its own chat', (await until(`m.idle()`)) && (await get(`${reply(one)}.endsWith('ONE-END') && ${reply(two)}.endsWith('TWO-END')`)), await get(`[${reply(one)}, ${reply(two)}]`));
  check('the one that was not on screen is marked unread', await get(`m.state.chats['${one}'].unread === true && !m.state.chats['${two}'].unread`));
  const { told } = require('./notify.js');
  check('a notification says that it is ready', win.isFocused() || told.some((n) => n.chatId === one && /ONE-/.test(n.body)), told);

  if (standIn) {
    // The program breaks down in the middle of a reply.
    await call('createChat');
    await call('engine.send', 'PLAY: crash');
    check('a crash is said in the reply', (await until('last.done', 8000)) && (await get('last.failure.title')) === 'Meccha stopped unexpectedly' && (await get(`m.replyText().includes('CRASH-START')`)), await get('last'));
    await call('engine.send', 'PLAY: hello');
    check('and the next message goes on', await until(`last.done && !last.error && m.replyText().includes('HELLO-OK')`), await get('last'));
    const resumed = model.requests.filter((r) => r.ask.includes('PLAY: hello')).pop();
    check('with what was said before', resumed.all.includes('PLAY: crash'), resumed.all.slice(0, 800));
  }

  // Stop: the command ends, the session keeps what was said.
  await call('setPermissionMode', 'bypassPermissions');
  await call('createChat');

  // A helper is counted while it works, and not after its report.
  await call('engine.send', 'PLAY: helper');
  check('a helper at work is counted', await until('!last.done && last.agents && Object.keys(last.agents).length === 1'), await get('last'));
  check('and no longer once it has reported', await until(`!last.done && m.replyText().includes('HELPER-BACK') && Object.keys(last.agents || {}).length === 0`), await get('last'));
  await until('last.done');
  check('the helper did its work', await get(`last.blocks[0].status === 'ok' && last.blocks[0].result.includes('HELP-END')`), await get('last'));

  await call('createChat');
  await call('engine.send', 'PLAY: endless');
  const beats = () => {
    try {
      return fs.statSync(path.join(dir, 'beat.txt')).size;
    } catch {
      return 0;
    }
  };
  for (let i = 0; i < 100 && beats() < 3; i += 1) await wait(100);
  check('a command runs', beats() >= 3, await get('last'));
  const stopping = Date.now();
  await call('engine.stop');
  check('stop ends the reply', await until('last.done && last.stopped && !last.failure', 8000), await get('last'));
  const took = Date.now() - stopping;
  await wait(500);
  const after = beats();
  await wait(600);
  check('and the command it ran', beats() === after, `${after} then ${beats()}`);
  check('without being killed', took < 4500, `${took} ms`);
  await shot('07-stopped');
  await call('engine.send', 'PLAY: after the stop');
  await until(`last.done && m.replyText().includes('AFTER-STOP-OK')`);
  const request = model.requests.filter((r) => r.ask.includes('after the stop')).pop();
  check('the chat goes on where it was stopped', !!request && request.all.includes('STOP-ME'), request ? request.all.slice(0, 1500) : await get('last'));
  await call('setPermissionMode', 'acceptEdits');

  // Failures in words.
  await call('createChat');
  await call('engine.send', 'PLAY: no key');
  check('a refused key', (await until('last.done')) && (await get('last.failure.title')) === 'The key was refused', await get('last'));
  await shot('08-key-refused');
  configure(null);
  await call('engine.send', 'PLAY: hello');
  check('no model connected', (await until('last.done')) && (await get('last.failure.title')) === 'No model is connected yet', await get('last'));
  const closed = await startModelServer(answer);
  closed.close();
  configure(scripted({ base_url: closed.url }));
  await call('engine.send', 'PLAY: hello');
  check('a server that is not running', await until(`/not answering|cannot be reached/.test(last.status)`), await get('last'));
  await call('engine.stop');
  await until('m.idle()', 8000);
  const dead = await bridge('modelsList');
  check('its models: said in words', !dead.ok && dead.error.includes(`Nothing is running at ${closed.url}`), dead);

  // Settings write the connection; the key goes in, never out.
  const set = await bridge('providerSet', { protocol: 'openai', baseUrl: `${model.url}/v1`, model: 'play-large', smallModel: 'play-small', auth: 'bearer', apiKey: 'play-key-0002' });
  const saved = JSON.parse(fs.readFileSync(path.join(process.env.MECCHA_CONFIG_DIR, 'config.json'), 'utf8')).provider;
  check('a new connection is saved', set.ok && saved.protocol === 'openai' && saved.api_key === 'play-key-0002', set);
  await call('createChat');
  await call('engine.send', 'PLAY: hello');
  check('the other protocol works too', await until(`last.done && !last.error && m.replyText().includes('HELLO-OK')`), await get('last'));
  const tested = await bridge('providerTest');
  check('the connection test gives its steps', tested.checks.length >= 3 && tested.checks[0].ok && tested.checks[1].ok, tested);

  // A draft is tried without touching what is saved, and the saved key stays with its server.
  const before = fs.readFileSync(path.join(process.env.MECCHA_CONFIG_DIR, 'config.json'), 'utf8');
  const other = await startModelServer(answer);
  const draft = { baseUrl: `${other.url}/v1` };
  const drafts = [await bridge('modelsList', draft), await bridge('providerTest', { ...draft, model: 'play-small' }), await bridge('providerTest', { model: 'no-such-model' })];
  check('a draft is tried at its own address', drafts[0].ok && drafts[1].model === 'play-small' && drafts[1].checks[0].ok && other.requests.length > 0, drafts);
  check('and says what is wrong with it', !drafts[2].ok && /no-such-model/.test(drafts[2].error), drafts[2]);
  check('the saved key did not go there', other.keys.every((k) => !k), other.keys.length);
  const plain = await bridge('providerTest', { baseUrl: `${model.url}/plain/v1`, model: 'play-large' });
  check('without a list of models, the model itself has to answer', plain.ok && plain.checks.map((c) => c.name).join() === 'The server answers,The model replies,The model can use tools', plain);
  const broken = await bridge('providerTest', { baseUrl: `${model.url}/broken/v1`, model: 'play-large' });
  check('and a server that never does has failed', !broken.ok && broken.checks.some((c) => !c.ok), broken);
  check('and nothing was saved', fs.readFileSync(path.join(process.env.MECCHA_CONFIG_DIR, 'config.json'), 'utf8') === before);
  other.close();

  // Files.
  const found = await bridge('searchFiles', { cwd: dir, query: 'tide', limit: 5 });
  check('files are found by name', found.ok && found.files[0].rel === 'src/tide tables.js' && fs.existsSync(found.files[0].path), found);
  const picture = await js(`(async () => { const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='), (c) => c.charCodeAt(0)); const saved = await window.meccha.saveImage({ bytes, type: 'image/png' }); return { saved, thumb: await window.meccha.thumbnail({ path: saved.path, size: 64 }) }; })()`);
  check('a pasted picture is kept and shown', picture.saved.ok && fs.existsSync(picture.saved.path) && /^data:image\//.test(picture.thumb.dataUrl || ''), picture);
  const git = await bridge('gitInfo', { cwd: dir });
  check('a folder without git', git.ok && git.repo === false, git);
  const [skills, agents, connectors] = [await bridge('skillsList', dir), await bridge('agentsList', dir), await bridge('connectorsList', dir)];
  check('skills, agents and connectors', skills.ok && skills.items.length > 0 && agents.ok && agents.items.length > 0 && connectors.ok, { skills: skills.items.length, agents: agents.items.length, connectors });

  // The settings that come out of the Meccha program.
  const page = `(document.querySelector('.settings-page') || { innerText: '' }).innerText`;
  const chatsNow = await get('Object.keys(m.state.chats).length');
  await js(`window.__meccha.runAction('settings.open', 'memory'); 1`);
  await until(`document.querySelector('.with-act input')`);
  await js(`(() => { const i = document.querySelector('.with-act input'); i.value = 'Say what the tide does'; i.nextElementSibling.click(); return 1; })()`);
  check('something to remember is kept', await until(`[...document.querySelectorAll('.known-name')].some((n) => n.textContent === 'Say what the tide does')`), await js(page));
  await shot('settings-memory');
  await js(`window.__meccha.runAction('settings.open', 'security'); 1`);
  check('the security page is read', await until(`/The log is whole/.test(${page})`, 20000), await js(page));
  await shot('settings-security');
  await js(`window.__meccha.runAction('settings.open', 'checkup'); 1`);
  check('the check-up finds the server and the model', await until(`/The model server answers/.test(${page}) && /The model is there/.test(${page})`, 60000), await js(page));
  await shot('settings-checkup');
  await js(`document.querySelector('dialog.settings').close(); 1`);
  check('none of it became a chat', (await get('Object.keys(m.state.chats).length')) === chatsNow && !(await js(`!!document.querySelector('dialog[open]')`)));

  // Saved sessions, and a folder that brings its own instructions.
  const session = await get('chat.sessionId');
  await call('sessions.refreshSessions');
  check('sessions of the CLI are listed', (await call('sessions.allSessionsIn', dir)).some((s) => s.id === session));
  await call('removeChat', await get('chat.id'));
  await call('sessions.openSession', session);
  check('a session opens as a chat', await get(`chat && chat.fromCli && m.replyText().includes('HELLO-OK')`), await get('chat'));
  await trustFlow(t, 'PLAY: hello', 'HELLO-OK');
  await call('openWorkspace', dir);
  await call('engine.send', 'PLAY: hello');
  await until('last.done');

  await call('engine.send', 'PLAY: hello');
  check('the next message is answered there again', await until(`last.done && !last.error && m.replyText().includes('HELLO-OK')`), await get('last'));

  // Both themes, the smallest window, and what the disk and a reload keep.
  for (const theme of ['light', 'dark']) {
    await call('setPref', 'theme', theme);
    await wait(300);
    check(`${theme}: page and window buttons`, await js(`document.documentElement.dataset.theme === '${theme}'`));
    await shot(`11-${theme}`);
  }
  if (process.platform !== 'darwin') {
    const press = async (keyCode) => {
      win.webContents.sendInputEvent({ type: 'keyDown', keyCode, modifiers: ['control'] });
      win.webContents.sendInputEvent({ type: 'keyUp', keyCode, modifiers: ['control'] });
      await wait(250);
    };
    const caption = () => js(`getComputedStyle(document.documentElement).getPropertyValue('--caption').trim()`);
    await press('=');
    check('zoom in, and room for the window buttons', Math.abs(win.webContents.getZoomFactor() - 1.1) < 0.01 && (await caption()) === '126px', [win.webContents.getZoomFactor(), await caption()]);
    await press('0');
    check('and back', win.webContents.getZoomFactor() === 1 && (await caption()) === '138px', await caption());
  }
  win.setSize(720, 520);
  await shot('12-smallest');
  win.setSize(1320, 860);
  await js(`window.open('https://example.com/'); window.open('file:///C:/Windows/'); location.href = 'https://example.org/'; 0`);
  await wait(400);
  const { outside } = require('./window.js');
  check('links leave the window alone', outside.join() === 'https://example.com/,https://example.org/' && (await js('location.protocol')) === 'file:', outside);
  const count = await get('Object.keys(m.state.chats).length');
  const loaded = new Promise((resolve) => win.webContents.once('did-finish-load', resolve));
  win.webContents.reload();
  await loaded;
  await until('document.documentElement.dataset.ready !== undefined');
  check('a reload brings everything back', (await get('Object.keys(m.state.chats).length')) === count && (await get('m.state.prefs.theme')) === 'dark', count);
  const file = JSON.parse(fs.readFileSync(path.join(app.getPath('userData'), 'desktop-state.json'), 'utf8'));
  check('the chats are on disk', Object.keys(file.chats).length === count && file.version === 2);
}

async function trustFlow({ js, call, get, until, shot, check }, prompt, expected) {
  // A folder with its own skill is "restricted" until the person trusts it.
  const dir = path.join(work, 'untrusted');
  fs.mkdirSync(path.join(dir, '.meccha', 'skills', 'demo'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.meccha', 'skills', 'demo', 'SKILL.md'), '---\nname: demo\ndescription: playtest skill\n---\nSay hello.\n');
  await call('openWorkspace', dir);
  await call('createChat');
  await call('engine.send', prompt);
  await until(`last.done && m.replyText().includes('${expected}')`, 120000);
  check('a folder that is not trusted says so', await get('chat.untrusted === true'), await get('last'));
  await shot('09-not-trusted');
  const trusted = await js(`window.meccha.folderTrust(${JSON.stringify(dir)})`);
  check('it can be trusted', trusted.ok, trusted);
  if (realModel) await require('./cli.js').runCli(['trust', '--revoke', '--cwd', dir], 8000);
}

async function withRealModel(t) {
  const { call, get, until, shot, check } = t;
  await call('openWorkspace', process.cwd());
  await call('setPermissionMode', 'bypassPermissions');
  await call('engine.send', 'Reply with exactly: DESKTOP-CHAT-OK. No other words.');
  check('the model replies', await until(`last.done && m.replyText().includes('DESKTOP-CHAT-OK')`, 180000), await get('last'));
  await shot('02-reply');
  await call('engine.send', 'Reply with exactly: DESKTOP-SECOND-OK. No other words.');
  check('a second message continues the session', (await until(`last.done && m.replyText().includes('DESKTOP-SECOND-OK')`, 180000)) && !!(await get('chat.sessionId')), await get('last'));
  await call('engine.send', 'Use the Bash tool to run exactly: echo BYPASS-DESKTOP-OK . Then reply with only that output.');
  check('full access runs a command without asking', await until(`last.done && m.toolResultText().includes('BYPASS-DESKTOP-OK')`, 180000), await get('last'));
  await shot('03-tools');
  await call('setPermissionMode', 'acceptEdits');
  await trustFlow(t, 'Reply with exactly: TRUST-OK. No other words.', 'TRUST-OK');
  await call('openWorkspace', process.cwd());
}

async function updateFlow({ js, call, get, until, shot, check }) {
  await call('updates.checkForUpdates');
  check('a newer version is found', (await until(`m.updates.update.status === 'available'`)) && (await get('m.updates.update.latest')) === '9.9.9', await get('m.updates.update'));
  await call('updates.downloadUpdate');
  const state = await get('m.updates.update');
  check('it is downloaded whole', state.status === 'ready' && fs.existsSync(state.path) && fs.statSync(state.path).size === 256 * 1024, state);
  await shot('13-update-ready');
  // Voice answers from the CLI without opening a microphone.
  const voice = await js('window.meccha.voiceStatus()');
  check('voice says whether it is ready', !!voice && (voice.ready === true || ['ready', 'needs_model', 'unavailable'].includes(voice.state)), voice);
}

module.exports = { prepare, servers, run, clipboard };
