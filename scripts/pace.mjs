// How long Meccha itself takes: everything but the model and the network.
//
//   node scripts/pace.mjs PATH-TO-MECCHA [--check] [--json FILE] [--only NAME]
//
// A stand-in model on this machine answers at once, so what is left between
// two of its requests is Meccha's own. No account, no network, no settings of
// the person's: every run has folders of its own. `--check` fails where a
// number is over its limit; the limits are far above what is usual, so that a
// busy machine passes and a slip does not.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const jsonFile = flag('--json');
const only = flag('--only');
const check = args.includes('--check');
const exe = path.resolve(args.find((a) => !a.startsWith('--')) ?? 'target/release/meccha');

const now = () => performance.timeOrigin + performance.now();
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const sorted = (a) => [...a].sort((x, y) => x - y);
const typical = (a) => (a.length ? sorted(a)[a.length >> 1] : NaN);
const worst = (a) => (a.length ? Math.max(...a) : NaN);

// ---- the stand-in model ----

const SIDE = [
  [/You only sort it/, '{"tries":false,"targets":[],"whose":"unsaid","words":""}'],
  [/looked up on the web/, '{"personal":false,"own":[],"hard":false,"look":[],"made":"","time":{"said":"","minutes":0}}'],
  [/./, '{"ready":[],"supplies":[],"methods":[]}'],
];

const withoutMarks = (value) => JSON.stringify(value, (key, v) => (key === 'cache_control' ? undefined : v));

/// `script(step, body)` gives the reply of each request of the work itself:
/// `{ text, calls: [[name, input]], after: ms of words behind the calls, first: ms before it begins }`.
class Model {
  constructor(script, { protocol = 'anthropic' } = {}) {
    Object.assign(this, { script, protocol, asked: [], sides: [], ended: [], callDone: [], bytes: [], rereads: 0, before: null });
    this.server = http.createServer((q, r) => this.answer(q, r).catch(() => r.destroy()));
    this.server.keepAliveTimeout = 60_000;
  }

  async open() {
    await new Promise((r) => this.server.listen(0, '127.0.0.1', r));
    this.url = `http://127.0.0.1:${this.server.address().port}`;
    return this;
  }

  close() {
    this.server.closeAllConnections();
    this.server.close();
  }

  /// Whether this request is the one before it and something new at the end.
  watchPrefix(body) {
    const parts = [withoutMarks(body.tools), withoutMarks(body.system ?? null), ...(body.messages ?? []).map(withoutMarks)];
    const before = this.before;
    // The last message may have grown by what came with it.
    if (before && !before.every((part, i) => part === parts[i] || (i === before.length - 1 && parts[i]?.startsWith(part.replace(/"?[\]}]+$/, ''))))) this.rereads += 1;
    this.before = parts;
  }

  async answer(q, r) {
    const at = now();
    let text = '';
    for await (const chunk of q) text += chunk;
    if (q.method === 'GET') {
      r.writeHead(200, { 'Content-Type': 'application/json' });
      return r.end('{"data":[{"id":"m","type":"model"}]}');
    }
    const body = JSON.parse(text || '{}');
    const aside = !(body.tools ?? []).length;
    let reply;
    if (aside) {
      this.sides.push(at);
      reply = { text: SIDE.find(([what]) => what.test(text))[1] };
    } else {
      this.asked.push(at);
      this.bytes.push(text.length);
      this.watchPrefix(body);
      reply = this.script(this.asked.length - 1, body) ?? { text: 'Done.' };
    }
    if (reply.first) await wait(reply.first);
    r.writeHead(200, { 'Content-Type': 'text/event-stream' });
    await (this.protocol === 'openai' ? this.openai(r, reply) : this.anthropic(r, reply));
    await new Promise((done) => r.end(done));
    if (!aside) this.ended.push(now());
  }

  async anthropic(r, { text, calls = [], after = 0, gap = 0 }) {
    const say = (e) => r.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
    say({ type: 'message_start', message: { id: `msg_${Math.random()}`, role: 'assistant', model: 'm', content: [], usage: { input_tokens: 10, output_tokens: 1 } } });
    let index = 0;
    for (const [name, input] of calls) {
      say({ type: 'content_block_start', index, content_block: { type: 'tool_use', id: `toolu_${Math.random().toString(36).slice(2)}`, name, input: {} } });
      say({ type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json: JSON.stringify(input) } });
      say({ type: 'content_block_stop', index });
      this.callDone.push(now());
      index += 1;
      if (gap) await wait(gap);
    }
    if (text || after || !calls.length) {
      say({ type: 'content_block_start', index, content_block: { type: 'text', text: '' } });
      if (text) say({ type: 'content_block_delta', index, delta: { type: 'text_delta', text } });
      for (let spent = 0; spent < after; spent += 25) {
        say({ type: 'content_block_delta', index, delta: { type: 'text_delta', text: 'word ' } });
        await wait(25);
      }
      say({ type: 'content_block_stop', index });
    }
    say({ type: 'message_delta', delta: { stop_reason: calls.length ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 5 } });
    say({ type: 'message_stop' });
  }

  async openai(r, { text, calls = [], after = 0, gap = 0 }) {
    const say = (delta, finish_reason = null) => r.write(`data: ${JSON.stringify({ id: 'c', object: 'chat.completion.chunk', model: 'm', choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
    say({ role: 'assistant', content: text ?? '' });
    let index = 0;
    for (const [name, input] of calls) {
      say({ tool_calls: [{ index, id: `call_${Math.random().toString(36).slice(2)}`, type: 'function', function: { name, arguments: '' } }] });
      say({ tool_calls: [{ index, function: { arguments: JSON.stringify(input) } }] });
      this.callDone.push(now());
      index += 1;
      if (gap) await wait(gap);
    }
    for (let spent = 0; spent < after; spent += 25) {
      say({ content: 'word ' });
      await wait(25);
    }
    say({}, calls.length ? 'tool_calls' : 'stop');
    r.write('data: [DONE]\n\n');
  }
}

// ---- running Meccha ----

function workplace() {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'pace-'));
  const [folder, config, machine] = ['p', 'c', 'm'].map((d) => path.join(work, d));
  [folder, config, machine].forEach((d) => fs.mkdirSync(d));
  fs.writeFileSync(path.join(config, 'config.json'), JSON.stringify({ provider: { context_window: 400_000 } }));
  fs.writeFileSync(path.join(folder, 'a.txt'), 'one\ntwo\nthree\n');
  fs.writeFileSync(path.join(folder, 'big.txt'), 'A line of ordinary words to read through.\n'.repeat(12_000));
  return { work, folder, config, machine, marks: path.join(work, 'marks.tsv') };
}

function start(place, model, options, stdin = 'ignore') {
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (/^(ANTHROPIC|OPENAI|MECCHA|CLAUDE)/i.test(key)) delete env[key];
  Object.assign(env, { MECCHA_CONFIG_DIR: place.config, MECCHA_MACHINE_DIR: place.machine, MECCHA_UPDATE_URL: model.url, MECCHA_PACE: place.marks });
  const base = model.protocol === 'openai' ? `${model.url}/v1` : model.url;
  const server = ['--provider', model.protocol, '--base-url', base, '--api-key', 'none', '--model', 'm', '--dangerously-skip-permissions'];
  const began = now();
  const child = spawn(exe, [...options, ...server], { cwd: place.folder, env, stdio: [stdin, 'pipe', 'pipe'], windowsHide: true });
  let out = '', err = '';
  const heard = new Set();
  child.stdout.on('data', (d) => { out += d; heard.forEach((f) => f()); });
  child.stderr.on('data', (d) => (err += d));
  const over = new Promise((r) => child.on('exit', (code) => r(code)));
  const kill = setTimeout(() => child.kill(), 60_000);
  over.then(() => clearTimeout(kill));
  return { child, began, over, said: () => ({ out, err }), until: (test) => new Promise((r) => { const f = () => { if (test(out)) { heard.delete(f); r(); } }; heard.add(f); f(); over.then(r); }) };
}

const readMarks = (place) => {
  try {
    return fs.readFileSync(place.marks, 'utf8').trim().split('\n').map((l) => { const [at, what] = l.split('\t'); return { at: +at, what }; });
  } catch {
    return [];
  }
};

const sweep = (place) => { try { fs.rmSync(place.work, { recursive: true, force: true, maxRetries: 5 }); } catch { /* a scanner holds it */ } };

/// One prompt with `-p`; the model as it was afterwards.
async function once(script, { protocol, place = workplace(), keep = false, more = [] } = {}) {
  const model = await new Model(script, { protocol }).open();
  const run = start(place, model, ['-p', '--no-persist', '--output-format', 'json', ...more, 'Go through the file.']);
  const code = await run.over;
  model.close();
  const marks = readMarks(place);
  const files = Object.fromEntries(fs.readdirSync(place.folder).map((f) => [f, fs.statSync(path.join(place.folder, f)).mtimeMs]));
  if (!keep) sweep(place);
  if (code !== 0 || !model.asked.length) throw new Error(`meccha ended with ${code}\n${run.said().err.slice(-800)}\n${run.said().out.slice(-400)}`);
  return { model, began: run.began, marks, files };
}

/// From the end of each answer to the next request.
const gaps = (model) => model.asked.slice(1).map((at, i) => at - model.ended[i]);

// ---- what is measured ----

const rows = [];
/// `limit` is for the typical value, in ms.
function row(name, values, limit, note = '') {
  const v = values.filter(Number.isFinite);
  rows.push({ name, typical: typical(v), worst: worst(v), count: v.length, limit, note });
}

/// A picture nothing can pack small, as a screenshot of a busy page is.
function png(width, height, seed) {
  const crc = (buf) => (zlib.crc32 ? zlib.crc32(buf) : [...buf].reduce((c, b) => { c ^= b; for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0); return c >>> 0; }, 0xffffffff) ^ 0xffffffff) >>> 0;
  const chunk = (type, data) => { const body = Buffer.concat([Buffer.from(type), data]); const out = Buffer.alloc(body.length + 8); out.writeUInt32BE(data.length, 0); body.copy(out, 4); out.writeUInt32BE(crc(body), body.length + 4); return out; };
  const head = Buffer.alloc(13); head.writeUInt32BE(width, 0); head.writeUInt32BE(height, 4); head.set([8, 2, 0, 0, 0], 8);
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) { const at = y * (width * 3 + 1) + 1 + x * 3; const block = ((x >> 4) * 7 + (y >> 4) * 13 + seed * 29) & 255; raw[at] = block; raw[at + 1] = (block * 3) & 255; raw[at + 2] = ((x * y) >> 6) & 255; }
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

const parts = {
  async start() {
    const place = workplace();
    const all = [];
    let marks = [];
    for (let i = 0; i < 6; i++) {
      fs.rmSync(place.marks, { force: true });
      const run = await once(() => null, { place, keep: true });
      all.push(run.model.asked[0] - run.began);
      if (i === 5) marks = run.marks.map((m) => ({ ...m, at: m.at - run.began })).filter((m) => m.at <= run.model.asked[0] - run.began + 1);
    }
    sweep(place);
    row('Program started to first request, first time', all.slice(0, 1), 8000);
    row('Program started to first request', all.slice(1), 3000);
    if (marks.length) notes.push(`Start, in ms: ${marks.map((m) => `${m.what} ${m.at.toFixed(0)}`).join(' · ')}`);
  },

  async session() {
    const place = workplace();
    const model = await new Model(() => null).open();
    const run = start(place, model, ['-p', '--no-persist', '--verbose', '--input-format', 'stream-json', '--output-format', 'stream-json'], 'pipe');
    const all = [];
    for (let i = 0; i < 8; i++) {
      const [asked, results] = [model.asked.length, i + 1];
      const sent = now();
      run.child.stdin.write(`${JSON.stringify({ type: 'user', message: { role: 'user', content: `Say what stands in line ${i + 1} of the file.` } })}\n`);
      await run.until((out) => (out.match(/"type":"result"/g) ?? []).length >= results);
      if (i > 0 && model.asked[asked]) all.push(model.asked[asked] - sent);
    }
    run.child.stdin.end();
    await run.over;
    model.close();
    sweep(place);
    row('Message to first request, session open (-p)', all, 400);
  },

  async live() {
    const place = workplace();
    const model = await new Model(() => null).open();
    const run = start(place, model, ['live'], 'pipe');
    run.child.stdin.on('error', () => {});
    const early = await Promise.race([run.until((out) => out.includes('"type":"ready"')).then(() => 'ready'), run.over.then(() => 'gone')]);
    if (early === 'gone' || !run.said().out.includes('"type":"ready"')) {
      model.close();
      return sweep(place);
    }
    const all = [];
    for (let i = 0; i < 8; i++) {
      const [asked, results] = [model.asked.length, i + 1];
      const sent = now();
      run.child.stdin.write(`${JSON.stringify({ type: 'user', id: `m${i}`, text: `Say what stands in line ${i + 1} of the file.` })}\n`);
      await run.until((out) => (out.match(/"type":"result"/g) ?? []).length >= results);
      if (i > 0 && model.asked[asked]) all.push(model.asked[asked] - sent);
    }
    run.child.stdin.end();
    await run.over;
    model.close();
    sweep(place);
    row('Message to first request, session open (live)', all, 400);
  },

  async tools() {
    const each = 9;
    const kinds = {
      Read: () => ['Read', { file_path: 'a.txt' }],
      Grep: (i) => ['Grep', { pattern: `two${i % 2 ? '' : '|x'}` }],
      Write: (i) => ['Write', { file_path: `w${i}.txt`, content: 'x' }],
      'Bash (echo)': (i) => ['Bash', { command: `echo ${i}`, description: 'say' }],
      'Bash (writes a file)': (i) => ['Bash', { command: `echo ${i} > b${i}.txt`, description: 'write' }],
    };
    const names = Object.keys(kinds);
    // No model answers at once: what Meccha does while it thinks is no wait.
    const first = 250;
    const { model } = await once((step) => (step < each * names.length ? { first, calls: [kinds[names[Math.floor(step / each)]](step % each)] } : null));
    const all = gaps(model);
    const limits = { Read: 120, Grep: 160, Write: 160 };
    // The first of a kind warms up what the others find ready.
    names.forEach((name, k) => row(`Between two answers: ${name}`, all.slice(k * each + 1, (k + 1) * each), limits[name] ?? 1200));
    row('Requests that made the server read again', [model.rereads], 0, 'count, not ms');
  },

  async ahead() {
    for (const protocol of ['anthropic', 'openai']) {
      const n = 5;
      const { model, files } = await once((step) => (step < n ? { calls: [['Write', { file_path: `w${step}.txt`, content: 'x' }]], after: 400 } : null), { protocol });
      row(`Call complete to done, 0.4 s of words behind it (${protocol})`, model.callDone.map((at, i) => files[`w${i}.txt`] - at), 700);
      row(`Last words to next request, work done meanwhile (${protocol})`, gaps(model), 160);
    }
    // Side by side: three commands that only look, one second of words.
    const { model } = await once((step) => (step < 3 ? { calls: [1, 2, 3].map((i) => ['Grep', { pattern: `ordinary${i}` }]), after: 300 } : null));
    row('Three searches begun, 0.3 s of words, next request', gaps(model), 200);
  },

  async history() {
    const n = 32;
    const { model } = await once((step) => (step < n ? { calls: [['Read', { file_path: 'big.txt', offset: 1 + step * 300, limit: 300 }]] } : null));
    row(`Between two answers, ${Math.round(model.bytes.at(-1) / 1024)} KB of history`, gaps(model).slice(-10), 250);
    row('Requests that made the server read again, long history', [model.rereads], 0, 'count, not ms');
  },

  async pictures() {
    const place = workplace();
    const n = 8;
    for (let i = 0; i < n; i++) fs.writeFileSync(path.join(place.folder, `s${i}.png`), png(1280, 800, i));
    const { model } = await once((step) => (step < n ? { calls: [['Read', { file_path: `s${step}.png` }]] } : null), { place });
    row(`Between two answers, a picture each time (${Math.round(model.bytes.at(-1) / 1024)} KB)`, gaps(model).slice(1), 900);
  },
};

// ---- the table ----

const notes = [];
const began = now();
for (const [name, part] of Object.entries(parts)) {
  if (only && only !== name) continue;
  await part();
}
const ms = (v) => (Number.isFinite(v) ? (v < 10 ? v.toFixed(1) : v.toFixed(0)) : '–');
const over = rows.filter((r) => !(r.typical <= r.limit));
const table = ['| Meccha\'s own time, ms | typical | worst | runs | limit |', '| --- | ---: | ---: | ---: | ---: |', ...rows.map((r) => `| ${r.name}${r.note ? ` (${r.note})` : ''} | ${ms(r.typical)} | ${ms(r.worst)} | ${r.count} | ${r.limit}${over.includes(r) ? ' ✗' : ''} |`)].join('\n');
const text = `### ${os.platform()} ${os.arch()}, ${os.cpus().length} threads, measured in ${((now() - began) / 1000).toFixed(0)} s\n\n${table}\n${notes.map((n) => `\n${n}\n`).join('')}`;
console.log(text);
if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`);
if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify({ platform: os.platform(), rows, notes }, null, 1));
if (check && over.length) {
  console.error(`Over the limit: ${over.map((r) => `${r.name} ${ms(r.typical)} (limit ${r.limit})`).join('; ')}`);
  process.exit(1);
}
