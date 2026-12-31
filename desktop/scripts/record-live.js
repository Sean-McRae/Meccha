'use strict';

// node scripts/record-live.js <Meccha program> [names…]: leads the real
// `meccha live` through the sessions below, with the scripted model of the
// playtest, and keeps every line that went in and out under fixtures/live.
// The tests hold the window and the stand-in (fake-live.js) to these lines, so
// neither can drift from the program. Folders, ids, times and what belongs to
// this computer are replaced before anything is written.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');

const { startModelServer } = require('../main/playtest-server.js');
const { scriptFor, SIGN_IN } = require('../main/playtest-script.js');

const OUT = path.join(__dirname, 'fixtures', 'live');
const PATIENCE = 60000;
const BREATH = 150; // ms between an end and what a person sends next
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** The folder of a session, as the playtest makes it. */
function fillProject(dir) {
  fs.mkdirSync(path.join(dir, 'src'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'notes.txt'), 'The boats leave the harbor at six.\n');
  fs.writeFileSync(path.join(dir, 'beat.js'), "const fs = require('fs');\nsetInterval(() => fs.appendFileSync('beat.txt', '.'), 100);\nsetTimeout(() => process.exit(), 60000);\n");
  fs.writeFileSync(path.join(dir, 'sign-in.js'), SIGN_IN);
  fs.writeFileSync(path.join(dir, 'make.js'), "require('fs').mkdirSync(process.argv[2]);\n");
}

/** One process of the program ({ file, args, env }) and what it said. */
class Live {
  constructor(program, { config, dir, args = [] }) {
    this.lines = []; // { in } and { out }, in their order
    this.looked = 0;
    this.errors = '';
    // Nothing of the shell this runs in: the program tells of what it finds there.
    const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => /^(PATH|PATHEXT|SYSTEMROOT|SYSTEMDRIVE|WINDIR|COMSPEC|TEMP|TMP|HOME|USERPROFILE|APPDATA|LOCALAPPDATA|LANG|SHELL)$/i.test(name)));
    this.proc = spawn(program.file, [...program.args, `--cwd=${dir}`, ...args], { cwd: dir, env: { ...env, ...program.env, NO_COLOR: '1', MECCHA_CONFIG_DIR: config }, windowsHide: true });
    this.over = new Promise((resolve) => this.proc.on('close', resolve));
    this.proc.stderr.on('data', (data) => { this.errors += data; });
    let rest = '';
    this.proc.stdout.setEncoding('utf8');
    this.proc.stdout.on('data', (data) => {
      const lines = (rest + data).split('\n');
      rest = lines.pop();
      for (const line of lines) if (line.trim()) this.lines.push({ out: JSON.parse(line) });
    });
  }

  send(line) {
    this.lines.push({ in: line });
    this.proc.stdin.write(`${JSON.stringify(line)}\n`);
  }

  /** The next line that `is` says yes to, from where the last one was found. */
  async until(is, what = String(is)) {
    const end = Date.now() + PATIENCE;
    for (;;) {
      while (this.looked < this.lines.length) {
        const { out } = this.lines[(this.looked += 1) - 1];
        if (out && is(out)) return out;
      }
      if (Date.now() > end || this.proc.exitCode !== null) throw new Error(`Never came: ${what}\n${this.errors}\n${this.lines.filter((l) => !/"stream_event"/.test(JSON.stringify(l))).slice(-8).map((l) => JSON.stringify(l).slice(0, 600)).join('\n')}`);
      await pause(10);
    }
  }

  of(type) {
    return this.until((e) => e.type === type, type);
  }

  /** A message and its whole turn; `answers` go to what is asked, in that order. */
  async message(id, text, answers = []) {
    await pause(BREATH);
    this.send({ type: 'user', id, text });
    for (const answer of answers) {
      const ask = await this.of('ask');
      this.send({ type: 'answer', id: ask.id, ...answer });
    }
    return this.of('result');
  }

  async command(id, line, answers = []) {
    await pause(BREATH);
    this.send({ type: 'command', id, line });
    for (const answer of answers) {
      const ask = await this.of('ask');
      this.send({ type: 'answer', id: ask.id, ...answer });
    }
    return this.until((e) => e.type === 'output' && e.id === id && e.done, `the end of ${line}`);
  }

  async close() {
    this.proc.stdin.end();
    await this.over;
  }
}

const NOTHING = ['--permission-mode=default'];
const FREE = ['--permission-mode=bypassPermissions'];
const pick = (...labels) => ({ answers: labels.map((label) => ({ labels: [label] })) });

/** name -> what happens in it. `start(args)` begins a process in the same folder. */
const SESSIONS = {
  async reply({ start }) {
    const live = start(NOTHING);
    await live.of('ready');
    await live.message('m1', 'PLAY: hello');
    await live.message('m2', 'PLAY: work', [{ choice: 'allow' }]);
    live.send({ type: 'set', mode: 'acceptEdits', model: 'play-small', effort: 'high' });
    await live.until((e) => e.type === 'state' && e.effort === 'high');
    live.send({ type: 'set', model: null, effort: null });
    await live.until((e) => e.type === 'state' && e.model === 'play-large');
    for (const what of ['commands', 'state', 'models', 'agent']) {
      live.send({ type: 'get', id: `g-${what}`, what });
      await live.of('got');
    }
    await live.close();
  },
  async asks({ start }) {
    const live = start(NOTHING);
    await live.message('m1', 'PLAY: needs a yes', [{ choice: 'deny', note: 'Not now' }]);
    await live.message('m2', 'PLAY: needs a yes', [{ choice: 'stop' }]);
    await live.message('m3', 'PLAY: needs a yes', [{ choice: 'always' }]);
    await live.message('m4', 'PLAY: question', [pick('Blue')]);
    await live.message('m5', 'PLAY: question', [{ choice: 'deny' }]);
    live.send({ type: 'set', mode: 'plan' });
    await live.message('m6', 'PLAY: plan', [{ choice: 'deny', note: 'Sand twice' }]);
    await live.message('m7', 'PLAY: plan', [{ choice: 'allow' }]);
    await live.close();
  },
  async steer({ start }) {
    const live = start(FREE);
    live.send({ type: 'user', id: 'm1', text: 'PLAY: slow STEER' });
    await live.of('stream_event');
    live.send({ type: 'user', id: 'm2', text: 'PLAY: steered', when: 'now' });
    live.send({ type: 'user', id: 'm3', text: 'PLAY: next one', when: 'next' });
    live.send({ type: 'user', id: 'm4', text: 'PLAY: hello', when: 'next' });
    live.send({ type: 'unqueue', id: 'm4' });
    await live.of('result');
    await live.of('result');
    // Stopped in the middle of a command, with a message that waits.
    live.send({ type: 'user', id: 'm5', text: 'PLAY: endless' });
    await live.until((e) => e.type === 'assistant' && JSON.stringify(e).includes('beat.js'));
    live.send({ type: 'user', id: 'm6', text: 'PLAY: next one', when: 'next' });
    await pause(1500);
    live.send({ type: 'interrupt' });
    await live.of('result');
    await live.message('m7', 'PLAY: hello');
    await live.close();
  },
  async helpers({ start }) {
    const live = start(FREE);
    await live.message('m1', 'PLAY: helper');
    const { id } = live.lines.map((l) => l.out).find((e) => e && e.type === 'agent');
    live.send({ type: 'get', id: 'g1', what: 'agent', agent_id: id });
    await live.of('got');
    await live.message('m2', 'PLAY: background');
    const { tasks } = await live.until((e) => e.type === 'state' && e.tasks.length);
    live.send({ type: 'stop', task_id: tasks[0].id });
    await live.until((e) => e.type === 'state' && !e.tasks.some((t) => t.status === 'running'));
    await live.message('m3', 'PLAY: todos');
    await live.until((e) => e.type === 'state' && e.todos.length);
    await live.close();
  },
  async typed({ start }) {
    const live = start(FREE);
    live.send({ type: 'user', id: 'm1', text: 'PLAY: password' });
    const first = await live.of('ask');
    live.send({ type: 'answer', id: first.id, text: 'a-made-up-word' });
    const second = await live.of('ask');
    live.send({ type: 'answer', id: second.id, text: 'Robin' });
    await live.of('result');
    await live.command('c1', '!echo one && echo two');
    await live.command('c2', '!node -e "process.exit(3)"');
    await live.command('c2b', '!echo words && ls nowhere');
    await live.command('c3', '#Say what the tide does');
    await live.close();
  },
  async back({ start }) {
    const live = start(FREE);
    await live.message('m1', 'PLAY: work');
    await live.message('m2', 'PLAY: hello');
    await live.command('c1', '/rewind');
    const said = live.lines.map((l) => l.out).findLast((e) => e && e.data && e.data.kind === 'rewind');
    await live.command('c2', `/rewind ${said.data.points[0].id} conversation`);
    await live.command('c2b', `/rewind ${said.data.points[1].id}`, [{ choice: 'deny' }]);
    await live.message('m3', 'PLAY: hello');
    await live.command('c3', '/compact');
    await live.command('c4', '/clear');
    await live.command('c5', '/resume');
    await live.close();
  },
  async mission({ start }) {
    const live = start(FREE);
    await live.command('c1', '/mission status');
    live.send({ type: 'command', id: 'c2', line: '/mission PLAY: mission' });
    await live.of('result');
    for (const [i, line] of ['/mission', '/mission pause', '/mission resume', '/mission stop', '/mission clear'].entries()) await live.command(`c${i + 3}`, line);
    await live.until((e) => e.type === 'state' && !e.mission, 'a state without a mission');
    await live.close();
  },
  async polish({ start }) {
    const live = start(FREE);
    // By itself it does this only where the server can do two things at once.
    await live.command('c1', '/polish preview');
    await live.message('m1', 'PLAY: polish this', [pick('Send polished')]);
    await live.message('m2', 'PLAY: polish this', [pick('Edit polished')]);
    await live.message('m3', 'PLAY: hello');
    await live.message('m4', 'PLAY: polish this', [pick('Send as typed')]);
    await live.message('m5', 'PLAY: polish this', [{ choice: 'deny' }]);
    await live.close();
  },
  async pair({ start }) {
    const live = start(NOTHING);
    live.send({ type: 'user', id: 'm1', text: 'PLAY: two helpers' });
    const asks = [await live.of('ask')];
    if (asks[0].tool === 'Agent') live.send({ type: 'answer', id: asks.pop().id, choice: 'always' });
    while (asks.length < 2) asks.push(await live.of('ask'));
    live.send({ type: 'answer', id: asks[1].id, choice: 'deny' });
    live.send({ type: 'answer', id: asks[0].id, choice: 'allow' });
    await live.of('result');
    await live.close();
  },
  /** Closed in the middle of a reply, and gone on with. */
  async again({ start }) {
    const live = start(FREE);
    await live.message('m1', 'PLAY: hello');
    live.send({ type: 'user', id: 'm2', text: 'PLAY: slow HALF' });
    await live.of('stream_event');
    const { session_id: id } = live.lines.find((l) => l.out).out;
    await live.close();
    const next = start([...FREE, `--resume=${id}`]);
    await next.message('m3', 'PLAY: hello');
    await next.close();
    const gone = start([...FREE, '--resume=no-such-session']);
    await gone.over;
    gone.lines.push({ err: gone.errors.trim() });
  },
  /** What a page does is a line: remembered, changed, allowed, chosen. */
  async lessons({ start }) {
    const live = start(NOTHING);
    let count = 0;
    const run = (line, answers) => live.command(`c${(count += 1)}`, line, answers);
    const first = async () => {
      await run('/memory');
      return live.lines.map((l) => l.out).findLast((e) => e && e.data && e.data.kind === 'memory').data.items[0].id;
    };
    await run('#Say what the tide does');
    await run('/learn Short sentences');
    const id = await first();
    await run(`/memory read ${id}`);
    await run(`/memory change ${id} Say when the tide turns`);
    await run(`/memory forget ${await first()}`);
    await run('/memory undo');
    await run('/memory forget nothing');
    await run('/rules');
    for (const line of ['/permissions allow Bash(ls:*)', '/permissions', '/permissions remove Bash(ls:*)', '/permissions acceptEdits', '/model play-small', '/model play-large', '/config set polish off', '/config set no-such-setting on', '/config polish', '/browser private', '/browser keep', '/rename Boats', '/voice settings']) await run(line);
    await run('/model');
    live.send({ type: 'command', id: 'p1', line: '/provider' });
    const ask = await live.until((e) => e.type === 'ask' || (e.type === 'output' && e.done));
    if (ask.type === 'ask') {
      live.send({ type: 'answer', id: ask.id, choice: 'deny' });
      await live.until((e) => e.type === 'output' && e.done);
    }
    live.send({ type: 'show_window', id: 'w1', window: 77 });
    await live.of('got');
    await live.close();
  },
  /** What there is to see where something was set up. */
  async kept({ start, dir, config }) {
    fs.writeFileSync(path.join(dir, '.env'), 'EXAMPLE_API_KEY=sk-example-0123456789abcdef0123\n');
    fs.writeFileSync(path.join(config, 'settings.json'), JSON.stringify({ hooks: { Stop: [{ hooks: [{ type: 'command', command: 'node -e 1' }] }] } }));
    fs.writeFileSync(path.join(config, 'mcp.json'), JSON.stringify({ mcpServers: { tides: { command: 'node', args: ['-e', '1'] } } }));
    const live = start(FREE);
    const lines = ['/rules add Do not touch the notes', '/rules', '/hooks', '/mcp', '/security secrets', '/plugins search picture', '/plugins market'];
    for (const [i, line] of lines.entries()) await live.command(`c${i + 1}`, line);
    await live.close();
  },
  async commands({ start }) {
    const live = start(FREE);
    await live.message('m1', 'PLAY: work');
    await live.message('m2', 'PLAY: todos');
    const lines = ['/help', '/help mission', '/status', '/context', '/cost', '/model', '/permissions', '/config', '/skills', '/agents', '/plugins', '/mcp', '/hooks', '/security', '/security secrets', '/security audit', '/swarm', '/browser', '/polish', '/appearance', '/voice settings', '/notify', '/inbox', '/inbox history', '/inbox who', '/checkpoints', '/rewind', '/diff', '/sessions', '/doctor', '/tasks', '/todos', '/subagents', '/org', '/mission', '/mission decisions', '/mission held', '/mission config', '/catchup', '/digest', '/transcript', '/workflow', '/rename Notes', '/export notes.md', '/copy all', '/memory', '/memory index', '/memory open', '/memory search tide', '/memory credit', '/memory inbox', '/provider now', '/rules', '/undo', '/nonsense'];
    for (const [i, line] of lines.entries()) await live.command(`c${i + 1}`, line);
    await live.close();
  },
};

/** Everything that is of this computer or this minute, replaced. */
function cleaner({ work, model, sessions }) {
  const names = [];
  const forms = (text) => [text, text.replace(/\\/g, '/'), text.replace(/\\/g, '\\\\'), `\\\\?\\${text}`];
  names.push([work.replace(/[^A-Za-z0-9]/g, '-'), 'play']); // the name of a folder for sessions
  for (const form of forms(path.relative(os.homedir(), work))) names.push([`~/${form}`, '/play'], [`~\\${form}`, '/play']);
  for (const form of forms(work)) names.push([form, '/play']);
  for (const f of forms(os.homedir())) names.push([f, '/home']);
  names.push([model.url, 'http://127.0.0.1:1'], [new URL(model.url).host, '127.0.0.1:1'], [os.hostname(), 'computer'], [os.userInfo().username, 'person']);
  names.sort((a, b) => b[0].length - a[0].length);
  const text = (value) => {
    let out = value;
    for (const [from, to] of names) out = out.split(from).join(to);
    sessions.forEach((id, i) => { out = out.split(id).join(`session-${i + 1}`).split(id.slice(0, 8)).join(`session-${i + 1}`); });
    // What the program tells the model of the machine.
    out = out.replace(/<environment>[\s\S]*<\/environment>/, '<environment>\n</environment>');
    return out.replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)/g, '2026-01-01T00:00:00Z');
  };
  const clean = (value, name) => {
    if (typeof value === 'string') return text(value);
    if (name === 'microphones') return value.slice(0, 1);
    if (Array.isArray(value)) return value.map((v) => clean(v));
    if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [text(k), clean(v, k)]));
    if (typeof value === 'number' && /(_ms|_at)$/.test(name || '')) return 1000;
    return value;
  };
  return clean;
}

/** Leads `program` through the session `name`: { lines, failed }, each line { in }, { out } or { err }. */
async function lead(program, name) {
  const work = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'meccha-record-'));
  const [config, dir] = [path.join(work, 'config'), path.join(work, 'project')];
  fs.mkdirSync(config);
  fillProject(dir);
  const model = await startModelServer(scriptFor(dir));
  const provider = { protocol: 'anthropic', base_url: model.url, model: 'play-large', small_model: 'play-small', auth: 'x-api-key', api_key: 'play-key-0001' };
  const configure = (more = {}) => fs.writeFileSync(path.join(config, 'config.json'), JSON.stringify({ provider, ...more }));
  configure();
  const started = [];
  const start = (args) => {
    const live = new Live(program, { config, dir, args });
    started.push(live);
    return live;
  };
  let failed = null;
  try {
    await SESSIONS[name]({ start, dir, config, configure, model });
  } catch (err) {
    failed = err;
  }
  for (const live of started) {
    live.proc.stdin.end();
    await Promise.race([live.over, pause(8000)]);
    if (live.proc.exitCode === null) live.proc.kill();
  }
  model.close();
  const lines = started.flatMap((live) => live.lines);
  const sessions = [...new Set(lines.map((l) => l.out && l.out.session_id).filter(Boolean))];
  const clean = cleaner({ work, model, sessions });
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  return { lines: lines.map((l) => clean(l)), failed };
}

async function main() {
  const [file, ...only] = process.argv.slice(2);
  if (!file) throw new Error('Which Meccha program? node scripts/record-live.js <program> [names…]');
  for (const name of only.length ? only : Object.keys(SESSIONS)) {
    const { lines, failed } = await lead({ file: path.resolve(file), args: ['live'] }, name);
    if (!failed) fs.writeFileSync(path.join(OUT, `${name}.jsonl`), `${lines.map((l) => JSON.stringify(l)).join('\n')}\n`);
    console.log(failed ? `FAIL ${name}: ${failed.message}` : `ok   ${name}`);
    if (failed) process.exitCode = 1;
  }
}

/** The recorded lines of a session. */
const recording = (name) => fs.readFileSync(path.join(OUT, `${name}.jsonl`), 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));

module.exports = { SESSIONS, lead, recording };
if (require.main === module) main();
