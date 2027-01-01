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

/// What stands where the message will while the person types (src/agent/warming.rs).
const NOT_YET = '(The person is still typing.)';

// A server on one graphics card: one thing at a time, tokens of four
// characters, so many read and written a second, and what it read last is
// what it knows.
const READS = Number(process.env.PACE_READS ?? 5000);
const WRITES = 60;
const THOUGHT = 250;

const withoutMarks = (value) => JSON.stringify(value, (key, v) => (key === 'cache_control' ? undefined : v));

/// `script(step, body)` gives the reply of each request of the work itself:
/// `{ text, calls: [[name, input]], after: ms of words behind the calls, first: ms before it begins }`.
class Model {
  constructor(script, { protocol = 'anthropic', slot = false } = {}) {
    Object.assign(this, { script, protocol, slot, line: Promise.resolve(), known: '', spoke: [], read: [], warmed: 0, asked: [], sides: [], ended: [], callDone: [], lines: [], bytes: [], rereads: 0, changed: [], before: null });
    this.server = http.createServer((q, r) => this.answer(q, r).catch((e) => { console.error(`The stand-in for the model could not answer: ${e.stack}`); r.destroy(); }));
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
    const before = this.before ?? [];
    // The last message may have grown by what came with it.
    const at = before.findIndex((part, i) => part !== parts[i] && !(i === before.length - 1 && parts[i]?.startsWith(part.replace(/"?[\]}]+$/, ''))));
    if (at >= 0) {
      this.rereads += 1;
      const [old, new_] = [before[at], parts[at] ?? ''];
      let same = 0;
      while (same < old.length && old[same] === new_[same]) same += 1;
      const around = (text) => JSON.stringify(text.slice(Math.max(0, same - 80), same + 160));
      const what = ['the tools', 'the system text'][at] ?? `message ${at - 1} of ${before.length - 2}`;
      this.changed.push(`request ${this.asked.length}: ${what} is another from character ${same} on. It was ${around(old)} and is ${around(new_)}`);
    }
    this.before = parts;
  }

  /// The turn of a request on one graphics card: what comes before it is
  /// finished or given up, and what is new in it is read. Gives the way out.
  async turn(r, body, aside, warming) {
    const before = this.line;
    let done;
    this.line = new Promise((f) => (done = f));
    r.on('close', done);
    await before;
    const all = [body.system, body.tools, body.messages].map((part) => withoutMarks(part ?? null)).join('\n');
    let same = 0;
    while (same < all.length && all[same] === this.known[same]) same += 1;
    if (!aside && !warming) this.read.push(Math.round((all.length - same) / 4));
    this.known = all.slice(0, same);
    for (let at = same; at < all.length && !r.destroyed; at += READS / 5) {
      const part = all.slice(at, at + READS / 5);
      await wait((part.length / 4 / READS) * 1000);
      this.known += part;
    }
    if (aside && body.thinking?.type !== 'disabled' && !r.destroyed) await wait((THOUGHT / WRITES) * 1000);
  }

  async answer(q, r) {
    const at = now();
    // As a whole: a letter of several bytes may lie across two pieces.
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    const text = Buffer.concat(chunks).toString('utf8');
    if (q.method === 'GET') {
      // A front of its own before a model: it tells its models and little else.
      const said = { '/v1/models': '{"data":[{"id":"m","type":"model","owned_by":"somebody"}]}', '/health': '{"status":"ok"}', '/metrics': '' }[q.url.split('?')[0]];
      r.writeHead(said === undefined ? 404 : 200, { 'Content-Type': 'application/json' });
      return r.end(said ?? '');
    }
    const body = JSON.parse(text || '{}');
    const aside = !(body.tools ?? []).length;
    const warming = JSON.stringify(body.messages?.at(-1) ?? '').includes(NOT_YET);
    let reply;
    if (warming) {
      this.warmed += 1;
      reply = { text: '.' };
    } else if (aside) {
      this.sides.push(at);
      reply = { text: SIDE.find(([what]) => what.test(text))[1] };
    } else {
      this.asked.push(at);
      this.bytes.push(text.length);
      this.watchPrefix(body);
      reply = this.script(this.asked.length - 1, body) ?? { text: 'Done.' };
    }
    // The first thought of an answer is seen as it comes; a question beside
    // is over only with the last.
    if (this.slot) await this.turn(r, body, aside, warming);
    if (r.destroyed) return;
    if (this.slot && aside) await wait((reply.text.length / 4 / WRITES) * 1000);
    if (reply.first) await wait(reply.first);
    if (!aside && !warming) this.spoke.push(now());
    r.writeHead(200, { 'Content-Type': 'text/event-stream' });
    await (this.protocol === 'openai' ? this.openai(r, reply) : this.anthropic(r, reply));
    await new Promise((done) => r.end(done));
    if (!aside && !warming) this.ended.push(now());
  }

  async anthropic(r, { text, calls = [], steps, after = 0, gap = 0 }) {
    const say = (e) => r.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
    say({ type: 'message_start', message: { id: `msg_${Math.random()}`, role: 'assistant', model: 'm', content: [], usage: { input_tokens: 10, output_tokens: 1 } } });
    let index = 0;
    if (steps) {
      const write = (partial_json) => say({ type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json } });
      say({ type: 'content_block_start', index, content_block: { type: 'tool_use', id: `toolu_${Math.random().toString(36).slice(2)}`, name: 'Computer', input: {} } });
      write('{"action":"batch","since":true,"steps":[');
      for (const [i, step] of steps.entries()) {
        if (i && gap) await wait(gap);
        if (r.destroyed) return;
        write((i ? ',' : '') + JSON.stringify(step));
        this.lines.push(now());
      }
      write(']}');
      say({ type: 'content_block_stop', index });
      calls = [0];
      index += 1;
    } else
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
  for (const key of Object.keys(env)) if (/^(ANTHROPIC|OPENAI|MECCHA)/i.test(key)) delete env[key];
  Object.assign(env, { MECCHA_CONFIG_DIR: place.config, MECCHA_MACHINE_DIR: place.machine, MECCHA_UPDATE_URL: model.url, MECCHA_PACE: place.marks });
  if (place.programs) {
    const key = Object.keys(env).find((k) => /^path$/i.test(k)) ?? 'PATH';
    env[key] = [...place.programs, env[key]].join(path.delimiter);
  }
  if (place.many) {
    // As measured before: two answers at once cost no more than one.
    const known = { k: 8, tok_s: 400, samples: [[1, 50], [2, 100], [8, 400]], measured_at: '2026-01-01' };
    fs.writeFileSync(path.join(place.config, 'swarm.json'), JSON.stringify({ entries: { [`v3|${model.url}|m`]: known } }));
  }
  if (place.home) env.HOME = place.home;
  const base = model.protocol === 'openai' ? `${model.url}/v1` : model.url;
  const server = ['--provider', model.protocol, '--base-url', base, '--api-key', 'none', '--model', 'm', '--dangerously-skip-permissions'];
  const began = now();
  // Every folder that is listed, by whichever process of it.
  let [program, line] = [exe, [...options, ...server]];
  if (place.terminal) {
    const quoted = [program, ...line].map((word) => `'${word.replaceAll("'", "'\\''")}'`).join(' ');
    [program, line] = ['script', ['-qefc', `stty cols 120 rows 40; exec ${quoted}`, '/dev/null']];
    env.TERM = 'xterm-256color';
  }
  if (place.trace) [program, line] = ['strace', ['-f', '-qq', '-y', '-e', 'trace=getdents64', '-o', place.trace, program, ...line]];
  const child = spawn(program, line, { cwd: place.folder, env, stdio: [stdin, 'pipe', 'pipe'], windowsHide: true, detached: !!place.trace });
  let out = '', err = '';
  const heard = new Set();
  child.stdout.on('data', (d) => { out += d; heard.forEach((f) => f()); });
  child.stderr.on('data', (d) => (err += d));
  const over = new Promise((r) => child.on('exit', (code) => r(code)));
  // What watches a program does not end with one signal, nor end it.
  const end = () => {
    try {
      if (place.trace) process.kill(-child.pid, 'SIGKILL');
      else child.kill();
    } catch { /* it ended by itself */ }
  };
  const kill = setTimeout(end, place.most ?? 60_000);
  over.then(() => clearTimeout(kill));
  return { child, began, over, end, said: () => ({ out, err }), until: (test) => new Promise((r) => { const f = () => { if (test(out)) { heard.delete(f); r(); } }; heard.add(f); f(); over.then(r); }) };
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
async function once(script, { protocol, place = workplace(), keep = false, more = [], loose = false } = {}) {
  const model = await new Model(script, { protocol }).open();
  const run = start(place, model, ['-p', '--no-persist', '--output-format', 'json', ...more, 'Go through the file.']);
  const code = await run.over;
  model.close();
  const marks = readMarks(place);
  const files = Object.fromEntries(fs.readdirSync(place.folder).map((f) => [f, fs.statSync(path.join(place.folder, f)).mtimeMs]));
  if (!keep) sweep(place);
  if (!loose && code !== 0 || !model.asked.length) throw new Error(`meccha ended with ${code}\n${run.said().err.slice(-800)}\n${run.said().out.slice(-400)}`);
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

/// The pixels of a PNG as screenshots are sent, three bytes each: in full
/// color, or with a palette where there are few.
function pixels(file) {
  const [w, h, bits, type] = [file.readUInt32BE(16), file.readUInt32BE(20), file[24], file[25]];
  if (!(type === 2 && bits === 8) && !(type === 3 && bits <= 8)) throw new Error(`a PNG of type ${type} with ${bits} bits, which this cannot read`);
  const parts = [];
  let palette = null;
  for (let at = 8; at < file.length;) {
    const n = file.readUInt32BE(at);
    if (file.toString('latin1', at + 4, at + 8) === 'IDAT') parts.push(file.subarray(at + 8, at + 8 + n));
    if (file.toString('latin1', at + 4, at + 8) === 'PLTE') palette = file.subarray(at + 8, at + 8 + n);
    at += n + 12;
  }
  const raw = zlib.inflateSync(Buffer.concat(parts));
  const each = palette && type === 3 ? 1 : 3;
  const wide = Math.ceil((w * each * bits) / 8);
  const out = Buffer.alloc(wide * h);
  for (let y = 0; y < h; y++) {
    const kind = raw[y * (wide + 1)];
    for (let i = 0; i < wide; i++) {
      const [left, up, corner] = [i >= each ? out[y * wide + i - each] : 0, y ? out[(y - 1) * wide + i] : 0, y && i >= each ? out[(y - 1) * wide + i - each] : 0];
      const guess = left + up - corner;
      const [a, b, c] = [Math.abs(guess - left), Math.abs(guess - up), Math.abs(guess - corner)];
      const add = [0, left, up, (left + up) >> 1, a <= b && a <= c ? left : b <= c ? up : corner][kind];
      out[y * wide + i] = raw[y * (wide + 1) + 1 + i] + add;
    }
  }
  if (each === 3) return { w, h, out };
  const full = Buffer.alloc(w * h * 3);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const index = (out[y * wide + ((x * bits) >> 3)] >> (8 - bits - ((x * bits) & 7))) & ((1 << bits) - 1);
      palette.copy(full, (y * w + x) * 3, index * 3, index * 3 + 3);
    }
  }
  return { w, h, out: full };
}

/// The middles of the spots of one color in a picture.
function spots({ w, h, out }, [r, g, b]) {
  const found = [];
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const at = (y * w + x) * 3;
      if (Math.abs(out[at] - r) + Math.abs(out[at + 1] - g) + Math.abs(out[at + 2] - b) > 60) continue;
      const near = found.find((s) => x >= s.x0 - 3 && x <= s.x1 + 3 && y >= s.y0 - 3 && y <= s.y1 + 3);
      if (near) Object.assign(near, { x0: Math.min(near.x0, x), x1: Math.max(near.x1, x), y1: y, n: near.n + 1 });
      else found.push({ x0: x, x1: x, y0: y, y1: y, n: 1 });
    }
  }
  return found.filter((s) => s.n > 60).map((s) => [(s.x0 + s.x1) / 2, (s.y0 + s.y1) / 2]);
}

/// What the newest message of a request says and shows.
function newest(body) {
  const out = { text: '', picture: null, png: null };
  const walk = (v) => {
    if (Array.isArray(v)) return v.forEach(walk);
    if (v?.type === 'text') out.text += `${v.text}\n`;
    if (v?.type === 'image') {
      // One that is smaller as a photograph comes as a JPEG: that is not read.
      const png = v.source.media_type === 'image/png' && Buffer.from(v.source.data, 'base64');
      if (png) [out.png, out.picture] = [png, pixels(png)];
      else console.error(`A picture came as ${v.source.media_type}`);
    }
    if (typeof v?.content === 'string') out.text += `${v.content}\n`;
    else if (v?.content) walk(v.content);
  };
  walk(body.messages.at(-1));
  return out;
}

const RED = [220, 30, 30];
const NO = [120, 120, 120];

/// Hits what is red and answers a question with no, going only by what each
/// request shows. It judges faultlessly: a wrong act is one on a picture or a
/// state that was old or untold.
function marksman(first, gap, seen) {
  let last = '';
  const call = (what, input) => { last = what; return { first, calls: [['Computer', input]] }; };
  return (step, body) => {
    const { text, picture, png } = newest(body);
    seen.push(text);
    if (png) seen.pictures.push([seen.length, png]);
    if (seen.length > 400) return null;
    if (/Erase everything/.test(text) && last !== 'question' && last !== 'no') return call('question', { action: 'screenshot', window: 'Erase everything?' });
    if (last === 'question' && picture) {
      const [no] = spots(picture, NO);
      if (no) return call('no', { action: 'click', window: 'Erase everything?', x: no[0], y: no[1], wait: false });
    }
    if (!last || last === 'no' || last === 'question') return call('look', { action: 'screenshot', window: 'Aim' });
    const [, x = 0, y = 0] = text.match(/whose corner is at (\d+), (\d+)/) ?? [];
    const red = picture ? spots(picture, RED).map(([a, b]) => `click ${Math.round(a + +x)},${Math.round(b + +y)}`) : [];
    if (gap && !red.length || seen.ended()) return null;
    last = 'hit';
    return red.length ? { first, gap, steps: [...red, 'wait change 1'] } : { first, steps: ['wait change 1'] };
  };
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
    row('Program started to first request, first time', all.slice(0, 1), 2500);
    row('Program started to first request', all.slice(1), 700);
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
    row('Message to first request, session open (-p)', all, 150);
  },

  async live() {
    await parts.talk('live', []);
    await parts.talk('live, a server that does many things at once', [], { many: true });
    // As on a computer in use: many folders of programs to look through.
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'pace-programs-'));
    const programs = Array.from({ length: 55 }, (_, i) => path.join(work, `p${i}`));
    for (const dir of programs) {
      fs.mkdirSync(dir);
      for (let i = 0; i < 40; i++) fs.writeFileSync(path.join(dir, `tool${i}.exe`), '');
    }
    await parts.talk('live, 55 more folders on PATH', programs);
    fs.rmSync(work, { recursive: true, force: true });
    await parts.talk('live, a project of 1,200 files', [], { files: 1200 });
  },

  async talk(how, programs, { files = 0, many = false } = {}) {
    const place = { ...workplace(), programs, many };
    for (let i = 0; i < files; i++) {
      const dir = path.join(place.folder, `part${i % 30}`, `piece${i % 60}`);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, `file${i}.${['js', 'md', 'css'][i % 3]}`), 'words\n');
    }
    const model = await new Model(() => null).open();
    const run = start(place, model, ['live'], 'pipe');
    run.child.stdin.on('error', () => {});
    const early = await Promise.race([run.until((out) => out.includes('"type":"ready"')).then(() => 'ready'), run.over.then(() => 'gone')]);
    if (early === 'gone' || !run.said().out.includes('"type":"ready"')) {
      model.close();
      return sweep(place);
    }
    const [all, words, legs] = [[], [], new Map()];
    for (let i = 0; i < 8; i++) {
      const [asked, results] = [model.asked.length, i + 1];
      const from = run.said().out.length;
      const over = (out) => (out.match(/"type":"result"/g) ?? []).length >= results;
      const sent = now();
      run.child.stdin.write(`${JSON.stringify({ type: 'user', id: `m${i}`, text: `Say what stands in line ${i + 1} of the file.` })}\n`);
      await run.until((out) => out.includes('"text_delta"', from) || over(out));
      if (i > 0) words.push(now() - sent);
      await run.until(over);
      if (i > 0 && model.asked[asked]) {
        all.push(model.asked[asked] - sent);
        let last = sent;
        for (const m of readMarks(place).filter((m) => m.at > sent && m.at < model.asked[asked])) {
          legs.set(m.what, [...(legs.get(m.what) ?? []), m.at - last]);
          last = m.at;
        }
      }
      // A person takes longer to write the next one.
      await wait(150);
    }
    run.child.stdin.end();
    await run.over;
    model.close();
    sweep(place);
    notes.push(`Message to first request (${how}), typical leg in ms: ${[...legs].map(([what, each]) => `${what} ${typical(each).toFixed(1)}`).join(' · ')}`);
    row(`Message to first request, session open (${how})`, all, 150);
    row(`Message to first word, session open (${how})`, words, 200);
  },

  /// The person's own server, which does one thing at a time: whatever is
  /// asked beside the work stands in line with it.
  async own() {
    const model = await new Model(() => null, { slot: true }).open();
    // Another folder each time: what is read once serves every session.
    const all = [];
    for (let i = 0; i < 4; i++) {
      const place = workplace();
      const run = start(place, model, ['-p', '--no-persist', 'What does a.txt say?']);
      await run.over;
      all.push(model.spoke[i] - run.began);
      sweep(place);
    }
    notes.push(`A server of one's own, -p: ${model.sides.length} questions beside, tokens read for each answer: ${model.read.join(', ')}`);
    row("Program started to first word, a server of one's own, first time", all.slice(0, 1), 9000);
    row("Program started to first word, a server of one's own, another folder", all.slice(1), 1500);
    model.close();

    // A session in the app. Other programs may use that server: nothing is
    // read before the person writes. `head`: how long before sending that is
    // told; what is being read then is finished and used, not begun again.
    const session = async (head, messages) => {
      const place = workplace();
      const live = await new Model(() => null, { slot: true }).open();
      const run = start(place, live, ['live'], 'pipe');
      run.child.stdin.on('error', () => {});
      await run.until((out) => out.includes('"type":"ready"'));
      await wait(1000);
      const unasked = live.warmed;
      if (head !== null) run.child.stdin.write('{"type":"typing"}\n');
      await wait(head ?? 0);
      const words = [];
      for (let i = 0; i < messages; i++) {
        const from = run.said().out.length;
        const over = (out) => (out.match(/"type":"result"/g) ?? []).length >= i + 1;
        const sent = now();
        run.child.stdin.write(`${JSON.stringify({ type: 'user', id: `m${i}`, text: `What stands in line ${i + 1} of a.txt?` })}\n`);
        await run.until((out) => out.includes('"text_delta"', from) || over(out));
        words.push(now() - sent);
        await run.until(over);
        await wait(400);
      }
      run.child.stdin.end();
      await run.over;
      live.close();
      sweep(place);
      const how = head === null ? 'typing not told' : `typing told ${head / 1000} s before`;
      notes.push(`A server of one's own, live, ${how}: ${live.sides.length} questions beside, read ahead ${unasked} times before and ${live.warmed - unasked} times after, tokens read for each answer: ${live.read.join(', ')}`);
      return words;
    };
    row("First message to first word, a server of one's own, typing not told", await session(null, 1), 9000);
    row("First message to first word, a server of one's own, sent while it is read ahead", await session(1000, 1), 9000);
    const words = await session(5000, 4);
    row("First message to first word, a server of one's own", words.slice(0, 1), 800);
    row("Message to first word, a server of one's own", words.slice(1), 800);
  },

  /// An answer with a figure nobody opened anything for: the person has it at
  /// once, and the reply stays open for one more step. How long, and whether
  /// they wait behind it when they write meanwhile.
  async check() {
    const FIGURE = 'The minimum wage is 12.82 euros an hour.';
    const session = async (after, write) => {
      const place = workplace();
      const said = (body) => JSON.stringify(body.messages ?? '');
      const model = await new Model((step, body) => (step === 0 ? { text: FIGURE } : write && said(body).includes('seven times eight') && !model.met ? (model.met = now(), { text: 'It is 56.' }) : after), { slot: true }).open();
      const run = start(place, model, ['live'], 'pipe');
      run.child.stdin.on('error', () => {});
      const send = (id, text) => run.child.stdin.write(`${JSON.stringify({ type: 'user', id, text })}\n`);
      await run.until((out) => out.includes('"type":"ready"'));
      send('m0', 'What is the minimum wage in Germany from January?');
      await run.until((out) => out.includes('12.82'));
      const shown = now();
      let wrote = 0;
      if (write) {
        await run.until((out) => out.includes('Checking: ') || out.includes('"type":"result"'));
        // The server reads the request of the check by now.
        await wait(100);
        wrote = now();
        send('m1', 'And what is seven times eight?');
        await run.until((out) => out.includes('It is 56.'));
      } else await run.until((out) => out.includes('"type":"result"'));
      const end = now();
      const checked = run.said().out.includes('Checking: ');
      run.child.stdin.end();
      await run.over;
      model.close();
      sweep(place);
      return { open: end - shown, answered: end - wrote, met: model.met - wrote, checked, read: model.read };
    };
    const runs = async (after, write = false) => { const all = []; for (let i = 0; i < 2; i++) all.push(await session(after, write)); return all; };
    // What it writes takes its time too: sixty tokens a second.
    const ok = await runs({ text: 'OK', first: 20 });
    const long = await runs({ text: `That was wrong: it is 14.60 euros from January 2027. ${'It says so there. '.repeat(10)}`, first: 1000 });
    const met = await runs({ text: 'OK', first: 20 }, true);
    row("A check on a server of one's own: the reply stays open, nothing to say", ok.map((r) => r.open), 1500);
    row("A check on a server of one's own: the reply stays open, a sentence or three", long.map((r) => r.open), 2500);
    row("Written during a check, to the first word about it, a server of one's own", met.map((r) => r.answered), 1500);
    notes.push(`Checks: said ${[...ok, ...long, ...met].filter((r) => r.checked).length} of 6 times; tokens read for each step: ${ok[0].read.join(', ')}; with a message meanwhile: ${met[0].read.join(', ')}`);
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
    const limits = { Read: 40, Grep: 60, Write: 100 };
    // The first of a kind warms up what the others find ready.
    names.forEach((name, k) => row(`Between two answers: ${name}`, all.slice(k * each + 1, (k + 1) * each), limits[name] ?? 250));
    row('Requests that made the server read again', [model.rereads], 0, 'count, not ms');
    notes.push(...model.changed);
  },

  async ahead() {
    for (const protocol of ['anthropic', 'openai']) {
      const n = 5;
      const { model, files } = await once((step) => (step < n ? { calls: [['Write', { file_path: `w${step}.txt`, content: 'x' }]], after: 400 } : null), { protocol });
      row(`Call complete to done, 0.4 s of words behind it (${protocol})`, model.callDone.map((at, i) => files[`w${i}.txt`] - at), 120);
      row(`Last words to next request, work done meanwhile (${protocol})`, gaps(model), 100);
    }
    // Side by side: three commands that only look, one second of words.
    const { model } = await once((step) => (step < 3 ? { calls: [1, 2, 3].map((i) => ['Grep', { pattern: `ordinary${i}` }]), after: 300 } : null));
    row('Three searches begun, 0.3 s of words, next request', gaps(model), 80);
  },

  async history() {
    const n = 32;
    const { model } = await once((step) => (step < n ? { calls: [['Read', { file_path: 'big.txt', offset: 1 + step * 300, limit: 300 }]] } : null));
    row(`Between two answers, ${Math.round(model.bytes.at(-1) / 1024)} KB of history`, gaps(model).slice(-10), 80);
    row('Requests that made the server read again, long history', [model.rereads], 0, 'count, not ms');
    notes.push(...model.changed);
  },

  /// Hands on a real window (scripts/aim.py): the next target only comes after
  /// a hit, so that every step needs a new picture and a new judgement.
  async aim() {
    const python = process.platform === 'win32' ? 'python' : 'python3';
    if (await new Promise((r) => spawn(python, ['-c', 'import tkinter; tkinter.Tk().destroy()'], { stdio: 'ignore' }).on('error', () => r(1)).on('exit', r))) {
      notes.push('Aim: no desktop with Python and tkinter here, not measured.');
      return;
    }
    for (const [how, first, n] of [['one', 0, 30], ['one', 100, 30], ['one', 500, 30], ['row', 100, 10]]) {
      const place = workplace();
      const log = path.join(place.work, 'aim.log');
      const events = () => { try { return fs.readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l)); } catch { return []; } };
      const app = spawn(python, [path.join(import.meta.dirname, 'aim.py'), log, how, String(n)], { stdio: ['ignore', 'ignore', 'inherit'] });
      for (let i = 0; i < 200 && !events().length; i++) await wait(50);
      const seen = [];
      seen.pictures = [];
      seen.ended = () => events().some((e) => e.what === 'done');
      const began = now();
      const { model, marks } = await once(marksman(first, how === 'row' ? 40 : 0, seen), { place, keep: true, loose: true });
      app.kill();
      const all = events();
      sweep(place);
      const clicks = all.filter((e) => !['ready', 'done'].includes(e.what));
      const hits = clicks.filter((e) => e.what === 'hit');
      const wrong = clicks.filter((e) => !['hit', 'no'].includes(e.what));
      const name = how === 'row' ? `Aim, ${n} in one list, a line every 40 ms` : `Aim, model ${first} ms`;
      const before = (times, at) => times.filter((t) => t <= at).at(-1);
      row(`${name}: line written to click`, hits.map((e, i) => e.at - (how === 'row' ? model.lines.at(i - n - 1) : before(model.lines, e.at))), how === 'row' ? 6000 : 400); // the row waits for the first act: a window somebody may be at work in is left to them for four seconds
      if (how === 'one') row(`${name}: click to next request`, hits.map((e) => model.asked.find((t) => t > e.at) - e.at), 600);
      if (how === 'one') {
        // From the line to the next request, leg by leg.
        const legs = new Map();
        let slowest = [0, 0, ''];
        for (const [i, e] of hits.entries()) {
          const end = model.asked.find((t) => t > e.at) ?? e.at;
          let last = before(model.lines, e.at) ?? e.at;
          const [from, way] = [last, []];
          for (const m of [...marks.filter((m) => m.at > last && m.at < end), { what: 'asked', at: end }]) {
            // The first one finds nothing ready: it is not typical.
            if (i) legs.set(m.what, [...(legs.get(m.what) ?? []), m.at - last]);
            way.push(`${m.what} ${(m.at - last).toFixed(0)}`);
            last = m.at;
          }
          if (end - from > slowest[0]) slowest = [end - from, i + 1, way.join(' · ')];
        }
        notes.push(`${name}, the slowest step was number ${slowest[1]}, legs in ms: ${slowest[2]}`);
        notes.push(`${name}, typical leg in ms: ${[...legs].map(([what, all]) => `${what} ${typical(all).toFixed(1)}${all.length > hits.length ? ` (×${(all.length / (hits.length - 1)).toFixed(0)})` : ''}`).join(' · ')}`);
      }
      if (how === 'one') row(`${name}: a target`, hits.slice(1).map((e, i) => e.at - hits[i].at), first + 1200);
      row(`${name}: targets not hit`, [n - hits.length], 0, 'count');
      row(`${name}: wrong acts`, [wrong.length], 0, 'count');
      const said = Object.entries(clicks.reduce((o, e) => ({ ...o, [e.what]: (o[e.what] ?? 0) + 1 }), {})).map(([k, v]) => `${k} ${v}`).join(', ');
      notes.push(`${name}: ${said || 'no click'}; ${model.asked.length} requests, ${((now() - began) / 1000).toFixed(1)} s`);
      // What it saw last, to see why.
      if (hits.length < n || wrong.length) {
        fs.mkdirSync('pace-pictures', { recursive: true });
        seen.pictures.slice(-6).forEach(([i, png]) => fs.writeFileSync(path.join('pace-pictures', `${how}-${first}-answer-${i}.png`), png));
      }
      if (hits.length < n || wrong.length) notes.push(`What it was told last: ${seen.slice(-4).map((t) => t.replace(/\s+/g, ' ').slice(0, 500)).join(' ⏎ ')}`);
    }
  },

  /// A small everyday task in a program with a long list: look, write into a
  /// field, press a button, look again (crates/desk/tests/many.*). The whole
  /// time of each step but the model's.
  async task() {
    const own = path.join(import.meta.dirname, '..', 'crates', 'desk', 'tests');
    const page = path.join(own, 'many.html').replaceAll('\\', '/');
    const edge = 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
    const kinds = process.platform === 'win32'
      ? [['WinForms', 'forms'], ['WPF', 'wpf']].map(([name, of]) => [name, (n) => ['powershell', ['-NoProfile', '-STA', '-ExecutionPolicy', 'Bypass', '-File', path.join(own, 'many.ps1'), of, String(n), '0']]])
      : process.platform === 'linux' ? [['GTK', (n) => ['python3', [path.join(own, 'many.py'), String(n), '0']]]]
      // The program made of many.swift.
      : process.env.PACE_MANY ? [['AppKit', (n) => [process.env.PACE_MANY, [String(n), '0']]]] : [];
    if (fs.existsSync(edge)) kinds.push(['a browser', (n, place) => [edge, [`--app=file:///${page}#${n},0`, `--user-data-dir=${path.join(place.work, 'web')}`, '--no-first-run', '--no-default-browser-check', '--window-position=120,90', '--window-size=640,600']]]);
    const names = ['look', 'write into a field', 'press a button', 'look again'];
    for (const n of [12, 100, 1000]) {
      for (const [kind, open] of kinds) {
        const took = names.map(() => []);
        const [whole, failed] = [[], []];
        for (let i = 0; i < (n > 500 ? 3 : 7); i++) {
          const place = workplace();
          place.most = 200_000;
          const [program, line] = open(n, place);
          const app = spawn(program, line, { stdio: 'ignore' });
          await wait(n > 500 ? 15_000 : 8_000);
          const window = 'Desk many';
          const steps = [
            { action: 'state', window },
            { action: 'set', target: `Note Request ${n - 1}`, value: 'seen', window },
            { action: 'click', target: `Accept Request ${n - 2}`, window },
            { action: 'state', window },
          ];
          const told = [];
          try {
            const { model } = await once((step, body) => {
              if (step) told.push(newest(body).text);
              return step < steps.length ? { calls: [['Computer', steps[step]]] } : null;
            }, { place, keep: true, loose: true });
            const each = gaps(model);
            each.forEach((t, k) => took[k]?.push(t));
            if (each.length === steps.length) whole.push(each.reduce((a, b) => a + b, 0));
            const right = told.length === steps.length && told[3].includes(`accepted ${n - 2}`) && told[3].includes('seen');
            if (!right) failed.push(told.map((t) => t.replace(/\s+/g, ' ').slice(0, 260)).join(' ⏎ '));
          } finally {
            app.kill();
            await wait(1000);
            sweep(place);
          }
        }
        names.forEach((what, k) => row(`${kind}, ${n} rows: ${what}`, took[k], 1000));
        row(`${kind}, ${n} rows: the whole task`, whole, 3000);
        row(`${kind}, ${n} rows: not done as asked`, [failed.length], 0, 'count');
        failed.slice(0, 1).forEach((f) => notes.push(`${kind}, ${n} rows, what it was told: ${f}`));
      }
    }
  },

  /// The person's home is the working folder, with 200,000 files below it.
  /// Nothing before the first message, before the first request, around a
  /// command or after the answer may grow with that.
  async home() {
    const windows = process.platform === 'win32';
    // Windows takes the home from the account and not from a variable, so
    // there it is the real one: only on a machine that is nobody's.
    if (windows && !process.env.CI) return void notes.push('The home folder is measured on Windows only where `CI` is set.');
    const place = workplace();
    place.folder = windows ? os.homedir() : path.join(place.work, 'home');
    if (!windows) place.home = place.folder;
    fs.mkdirSync(place.folder, { recursive: true });
    const many = path.join(place.folder, 'pace-many');

    /// One session: until it is ready, from a message to the first request,
    /// around a command, and the whole turn.
    const session = async (options = ['live']) => {
      const model = await new Model((step) => (step ? { text: 'It is open.' } : { calls: [['Bash', { command: "sh -c 'exit 0'" }]] })).open();
      const run = start(place, model, options, 'pipe');
      run.child.stdin.on('error', () => {});
      run.child.on('error', () => {});
      const out = {};
      if (place.terminal) {
        await wait(4000);
        run.child.stdin.write('open a program');
        await wait(500);
        run.child.stdin.write('\r');
        for (let i = 0; i < 100 && model.ended.length < 2; i++) await wait(100);
        await wait(1500);
        run.child.stdin.write('/exit');
        await wait(500);
        run.child.stdin.write('\r');
        await Promise.race([run.over, wait(3000)]);
        run.end();
        await run.over;
      } else {
        await run.until((said) => said.includes('"type":"ready"'));
        out.ready = now() - run.began;
        const sent = now();
        run.child.stdin.write(`${JSON.stringify({ type: 'user', id: 'm1', text: 'can you open a program?' })}\n`);
        await run.until((said) => said.includes('"type":"result"'));
        Object.assign(out, { turn: now() - sent, asked: model.asked[0] - sent, command: model.asked[1] - model.ended[0] });
        // What would go on behind the answer has a moment to begin.
        await wait(300);
        run.child.stdin.end();
        await run.over;
      }
      model.close();
      return { ...out, requests: model.asked.length };
    };
    const several = async () => {
      const all = [];
      for (let i = 0; i < 6; i++) all.push(await session());
      return all.slice(1);
    };

    try {
      const small = await several();
      const from = now();
      for (let i = 0; i < 2000; i++) {
        const dir = path.join(many, `d${i % 200}`, `e${i}`);
        fs.mkdirSync(dir, { recursive: true });
        for (let n = 0; n < 100; n++) fs.writeFileSync(path.join(dir, `file${n}.${['txt', 'js', 'html', 'png'][n % 4]}`), '');
      }
      notes.push(`200,000 files in the home folder, made in ${((now() - from) / 1000).toFixed(0)} s`);
      const big = await several();
      const of = (all, what) => all.map((one) => one[what]);
      const names = { ready: ['Program started to ready for the first message', 2500], asked: ['Message to first request', 700], command: ['Around a command', 700], turn: ['The whole turn, a program opened', 2500] };
      for (const [what, [name, limit]] of Object.entries(names)) {
        row(`${name}, home folder`, of(small, what), limit);
        row(`${name}, home folder of 200,000 files`, of(big, what), limit);
        row(`${name}: what 200,000 files add`, [typical(of(big, what)) - typical(of(small, what))], 150);
      }
      // Exactly, where the system can tell: which folders are listed.
      const has = (tool) => (process.env.PATH ?? '').split(path.delimiter).some((dir) => fs.existsSync(path.join(dir, tool)));
      if (process.platform !== 'linux' || !has('strace')) return;
      const ways = [['live', ['live']], ...(has('script') ? [['terminal', []]] : [])];
      for (const [way, options] of ways) {
        place.trace = path.join(place.work, `${way}.trace`);
        place.terminal = way === 'terminal';
        const { requests } = await session(options);
        const folders = new Set([...fs.readFileSync(place.trace, 'utf8').matchAll(/getdents64\(\d+<([^>]*)>/g)].map((m) => m[1]));
        const below = [...folders].filter((dir) => dir === place.folder || dir.startsWith(`${place.folder}/`)).map((dir) => path.relative(place.folder, dir) || 'its first level');
        row(`Folders listed deep in the home folder, ${way}`, [below.filter((dir) => dir.startsWith('pace-many')).length], 0, 'count');
        notes.push(`Listed in the home folder, ${way} (${requests} requests of the work): ${below.slice(0, 12).join(', ') || 'nothing'}; ${folders.size} folders in all`);
      }
    } finally {
      fs.rmSync(many, { recursive: true, force: true, maxRetries: 5 });
      sweep(place);
    }
  },

  async pictures() {
    const place = workplace();
    const n = 8;
    for (let i = 0; i < n; i++) fs.writeFileSync(path.join(place.folder, `s${i}.png`), png(1280, 800, i));
    const { model } = await once((step) => (step < n ? { calls: [['Read', { file_path: `s${step}.png` }]] } : null), { place });
    row(`Between two answers, a picture each time (${Math.round(model.bytes.at(-1) / 1024)} KB)`, gaps(model).slice(1), 400);
  },
};

// ---- the table ----

const notes = [];
const began = now();
for (const [name, part] of Object.entries(parts)) {
  // With a real window: only where it is asked for.
  if (only ? only !== name : ['aim', 'task', 'talk'].includes(name)) continue;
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
