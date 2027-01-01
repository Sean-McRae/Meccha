// What becomes of the person's words while Meccha works.
//
//   node scripts/words.mjs PATH-TO-MECCHA [--check] [--json FILE] [--only TEXT]
//
// A stand-in model on this machine reads, thinks and writes as fast as a real
// one. The person changes their mind in the middle, or only makes a remark.
// Counted are the acts after their words that were still planned without
// them, acts done twice, and the times until the right thing happens.
//
// The stand-in goes on from a thought that is handed back to it and uses a
// half-written file. Whether a real model does so is not shown here.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const [jsonFile, only] = [flag('--json'), flag('--only')];
const check = args.includes('--check');
const exe = path.resolve(args.find((a) => !a.startsWith('--')) ?? 'target/release/meccha');

const now = () => performance.now();
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const tokens = (text) => Math.ceil(text.length / 4);

/// Tokens a second. The first is a graphics card at home, as measured.
const SERVERS = {
  'one place': { reads: 490, writes: 40, slot: true },
  'many places': { reads: 8000, writes: 80, slot: false },
};

const THOUGHT = Array.from({ length: 60 }, (_, i) => `So ${i + 1} it is.`).join(' ');
const LINES = 60;
const page = (color) => Array.from({ length: LINES }, (_, i) => `<p style="color:${color}">Line ${i + 1} of the harbour page.</p>\n`).join('');
const FIELDS = ['name', 'street', 'city', 'phone', 'mail', 'date'];

/// What the person said last about it, in a request.
const colorIn = (said) => (said.includes('blue, not red') ? 'blue' : 'red');

/// The commands that Meccha says still run, in the background by now, as the
/// person wrote meanwhile: they are not to be started again.
const goingOn = (said) => {
  const blocks = JSON.parse(said).flatMap((m) => (Array.isArray(m.content) ? m.content : []));
  const moved = blocks.filter((b) => b.type === 'tool_result' && JSON.stringify(b.content).includes('do not start it again')).map((b) => b.tool_use_id);
  return blocks.filter((b) => b.type === 'tool_use' && moved.includes(b.id)).map((b) => b.input.command ?? '');
};

const quoted = (file) => `'${file.replaceAll('\\', '/').replaceAll("'", "'\\''")}'`;

/// The two pieces of work. `reply(body, said)` goes by what the request holds
/// and by nothing else: `{ thought, text, calls }`.
const WORK = {
  // One long file.
  file: {
    asks: 'Write page.html about the harbour, in red.',
    reply(said, folder) {
      const color = colorIn(said);
      const target = path.join(folder, 'page.html');
      const written = said.includes('stdout:\\npage is there');
      const wrote = /"name":"Write"/.test(said) && !/Not run/.test(said) && /"tool_result"/.test(said);
      if (wrote && color === 'blue' && !written) return { thought: 40, calls: [['Bash', { command: `sed -i.old 's/color:red/color:blue/' ${quoted(target)} && echo page is there` }]] };
      if (written || wrote) return { text: 'Done.' };
      const kept = said.match(/is kept in ([^"]*?page\.html)\. What of it/)?.[1]?.replaceAll('\\\\', '\\');
      if (kept && fs.existsSync(kept)) {
        // The rest is written behind what there is, from its last whole line.
        const whole = fs.readFileSync(kept, 'utf8').split('\n').length - 1;
        const rest = page(color).split('\n').slice(whole, LINES).join('\n');
        return { thought: 40, calls: [['Bash', { command: `head -n ${whole} ${quoted(kept)} | sed 's/color:red/color:${color}/' > ${quoted(target)} && cat >> ${quoted(target)} <<'END' && echo page is there\n${rest}\nEND` }]] };
      }
      return { thought: tokens(THOUGHT), calls: [['Write', { file_path: target, content: page(color) }]] };
    },
    right: (folder, color) => { try { return fs.readFileSync(path.join(folder, 'page.html'), 'utf8').trim() === page(color).trim(); } catch { return false; } },
    acts: () => [],
  },
  // Many small acts one after the other, as a form is filled in.
  form: {
    asks: 'Fill in the form in red, field by field.',
    reply(said) {
      const color = colorIn(said);
      const going = goingOn(said);
      const done = FIELDS.filter((f) => said.includes(`stdout:\\n${f} is ${color}`) || going.some((c) => c.includes(`"${f} is ${color}"`)));
      const rest = FIELDS.filter((f) => !done.includes(f));
      if (!rest.length) return { text: 'Done.' };
      return { thought: done.length || said.includes('blue, not red') ? 30 : tokens(THOUGHT), calls: rest.map((f) => ['Bash', { command: `sleep 0.3; echo "${f} is ${color}" | tee -a form.txt` }]) };
    },
    right: (folder, color) => { const all = WORK.form.acts(folder); return FIELDS.every((f) => all.includes(`${f} is ${color}`)); },
    acts: (folder) => { try { return fs.readFileSync(path.join(folder, 'form.txt'), 'utf8').trim().split(/\r?\n/).filter(Boolean); } catch { return []; } },
  },
};

class Model {
  constructor(work, folder, { reads, writes, slot }) {
    Object.assign(this, { work, folder, reads, writes, slot, line: Promise.resolve(), known: '', asked: [], beside: [], ended: [], phase: '', thought: 0, wrote: 0 });
    this.server = http.createServer((q, r) => this.answer(q, r).catch(() => r.destroy()));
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

  async answer(q, r) {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    const text = Buffer.concat(chunks).toString('utf8');
    if (q.method === 'GET') {
      r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' });
      return r.end('{"data":[{"id":"m","type":"model"}]}');
    }
    const at = now();
    const body = JSON.parse(text || '{}');
    // Meccha's questions beside the work, and the agent that looks it over.
    const aside = !(body.tools ?? []).some((t) => t.name === 'AskUserQuestion') || text.includes('You only sort it, like a clerk');
    const typing = text.includes('(The person is still typing.)');
    if (!aside && !typing) {
      this.asked.push({ at, text: JSON.stringify(body.messages) });
      r.on('close', () => this.ended.push(now()));
    }
    if (aside || typing) this.beside.push({ at, text: JSON.stringify(body.system ?? '').slice(0, 300) + ' … ' + JSON.stringify(body.messages).slice(-500) });
    if (this.slot) {
      const before = this.line;
      let done;
      this.line = new Promise((f) => (done = f));
      r.on('close', done);
      await before;
    }
    // What the server read last it still has; the rest is read now.
    const all = JSON.stringify([body.system, body.tools, body.messages], (k, v) => (k === 'cache_control' ? undefined : v));
    let same = 0;
    while (same < all.length && all[same] === this.known[same]) same += 1;
    for (let i = same; i < all.length && !r.destroyed; i += this.reads) {
      const part = all.slice(i, i + this.reads);
      await wait((part.length / 4 / this.reads) * 1000);
      this.known = all.slice(0, i + part.length);
    }
    if (r.destroyed) return;
    const reply = aside ? { text: (body.tools ?? []).length && !text.includes('You only sort it') ? 'Nothing to say against it.' : '{}' } : typing ? { text: '.' } : this.work.reply(JSON.stringify(body.messages), this.folder);
    await this.write(r, reply, body);
  }

  async write(r, { thought = 0, text, calls = [] }, body) {
    r.writeHead(200, { 'Content-Type': 'text/event-stream' });
    const say = (e) => r.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
    // Pieces of three tokens, at the pace of the server.
    const slowly = async (whole, piece) => {
      for (let i = 0; i < whole.length && !r.destroyed; i += 12) {
        piece(whole.slice(i, i + 12));
        this.wrote += 3;
        await wait(3000 / this.writes);
      }
    };
    say({ type: 'message_start', message: { id: `msg_${Math.random()}`, role: 'assistant', model: 'm', content: [], usage: { input_tokens: 10, output_tokens: 1 } } });
    let index = 0;
    const had = tokens(JSON.stringify(body.messages).match(/<thought>\\n(.*?)\\n<\/thought>/)?.[1] ?? '');
    const left = THOUGHT.slice(had * 4).slice(0, Math.max(40, thought * 4 - had * 4));
    if (thought) {
      this.phase = 'thought';
      say({ type: 'content_block_start', index, content_block: { type: 'thinking', thinking: '' } });
      const before = this.wrote;
      await slowly(left, (thinking) => say({ type: 'content_block_delta', index, delta: { type: 'thinking_delta', thinking } }));
      this.thought += this.wrote - before;
      say({ type: 'content_block_stop', index });
      index += 1;
    }
    for (const [name, input] of calls) {
      this.phase = 'call';
      say({ type: 'content_block_start', index, content_block: { type: 'tool_use', id: `toolu_${Math.random().toString(36).slice(2)}`, name, input: {} } });
      await slowly(JSON.stringify(input), (partial_json) => say({ type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json } }));
      if (r.destroyed) return;
      say({ type: 'content_block_stop', index });
      index += 1;
    }
    if (text) {
      say({ type: 'content_block_start', index, content_block: { type: 'text', text: '' } });
      say({ type: 'content_block_delta', index, delta: { type: 'text_delta', text } });
      say({ type: 'content_block_stop', index });
    }
    say({ type: 'message_delta', delta: { stop_reason: calls.length ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 5 } });
    say({ type: 'message_stop' });
    r.end();
  }
}

/// One turn into which the person speaks once `when` holds.
async function turn(work, server, words, when) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'words-'));
  const [folder, config, machine] = ['p', 'c', 'm'].map((d) => path.join(base, d));
  [folder, config, machine].forEach((d) => fs.mkdirSync(d));
  fs.writeFileSync(path.join(config, 'config.json'), JSON.stringify({ provider: { context_window: 200_000 } }));
  const model = await new Model(work, folder, server).open();
  if (!server.slot) {
    const known = { k: 8, tok_s: 400, samples: [[1, 50], [2, 100], [8, 400]], measured_at: '2026-01-01' };
    fs.writeFileSync(path.join(config, 'swarm.json'), JSON.stringify({ entries: { [`v3|${model.url}|m`]: known } }));
  }
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (/^(ANTHROPIC|OPENAI|MECCHA|CLAUDE)/i.test(key)) delete env[key];
  Object.assign(env, { MECCHA_CONFIG_DIR: config, MECCHA_MACHINE_DIR: machine, MECCHA_UPDATE_URL: model.url });
  // The question whether something is tried, behind the work's own beginning:
  // only a program built for the trial does it.
  if (args.includes('--behind')) env.MECCHA_SCOPE_BEHIND = '1';
  const run = spawn(exe, ['live', '--provider', 'anthropic', '--base-url', model.url, '--api-key', 'none', '--model', 'm', '--dangerously-skip-permissions'], { cwd: folder, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  let [out, err] = ['', ''];
  run.stdout.on('data', (d) => (out += d));
  run.stderr.on('data', (d) => (err += d));
  run.stdin.on('error', () => {});
  const over = new Promise((r) => run.on('exit', r));
  const until = async (test, ms = Number(process.env.WORDS_LIMIT ?? 180_000)) => {
    const began = now();
    while (!test()) {
      if (now() - began > ms || run.exitCode !== null) return false;
      await wait(3);
    }
    return true;
  };
  const say = (id, text) => run.stdin.write(`${JSON.stringify({ type: 'user', id, text })}\n`);
  await until(() => out.includes('"type":"ready"'), 30_000);
  say('m1', work.asks);
  const reached = await until(() => when(model, folder));
  const color = words.includes('blue') ? 'blue' : 'red';
  const [before, thought, wrote, at] = [work.acts(folder).length, model.thought, model.wrote, now()];
  say('m2', words);
  // Wrong is what began without the words and shows after them. One act may
  // be under way as they come.
  let [right, wrongFile, told, hands, seen] = [NaN, 0, NaN, 0, before];
  const watch = setInterval(() => {
    if (Number.isNaN(told) && out.includes('"type":"holding"')) told = now() - at;
    // What still happens before the model has heard them was planned without.
    if (!model.asked.some((a) => a.at > at && a.text.includes(words))) {
      const [all, file] = [work.acts(folder).length, wrongFile];
      if (all > seen) [hands, seen] = [now() - at, all];
      if (work === WORK.file && !file && work.right(folder, 'red')) [hands, wrongFile] = [now() - at, color === 'blue' ? 1 : -1];
    }
    if (color === 'blue' && wrongFile !== 1 && work === WORK.file && work.right(folder, 'red')) wrongFile = 1;
    if (Number.isNaN(right) && work.right(folder, color)) right = now() - at;
  }, 5);
  const heard = await until(() => model.asked.some((a) => a.text.includes(words)));
  const reaches = heard ? model.asked.find((a) => a.text.includes(words)).at - at : NaN;
  await until(() => out.includes('"type":"result"') && !Number.isNaN(right));
  clearInterval(watch);
  const later = work.acts(folder).slice(before);
  const wrong = Math.max(0, wrongFile) + (color === 'blue' ? later.filter((l) => l.endsWith('is red')).length : 0);
  const all = work.acts(folder);
  const twice = all.length - new Set(all).size;
  // The reply that was under way as they came, if one was.
  const reply = (model.ended.find((e) => e >= at) ?? NaN) - at;
  if (process.env.WORDS_LOG) fs.writeFileSync(process.env.WORDS_LOG, [...model.asked, ...model.beside.map((a) => ({ at: a.at, text: `beside ${a.text}` }))].sort((a, b) => a.at - b.at).map((a) => `${(a.at - at).toFixed(0)} ${a.text}`).join('\n\n'));
  run.stdin.end();
  await Promise.race([over, wait(5000)]);
  run.kill();
  model.close();
  try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* a scanner holds it */ }
  if (!reached || !heard) throw new Error(`the words never came to the model\n${err.slice(-600)}\n${out.slice(-600)}`);
  return { reaches, right, wrong, twice, told, reply, hands, thought: model.thought - thought, wrote: model.wrote - wrote };
}

const MOMENTS = [
  ['file', 'while it thinks', (m) => m.phase === 'thought' && m.thought === 0 && m.wrote > 90],
  ['file', 'while it writes the file', (m) => m.phase === 'call' && m.wrote > 700],
  ['form', 'while it thinks', (m) => m.phase === 'thought' && m.wrote > 90],
  ['form', 'after the second field', (m, folder) => WORK.form.acts(folder).length >= 2],
];
const WORDS = { 'changes their mind': 'blue, not red please', 'only a remark': 'nice weather today' };

const rows = [];
for (const [where, server] of Object.entries(SERVERS)) {
  for (const [work, moment, when] of MOMENTS) {
    for (const [what, words] of Object.entries(WORDS)) {
      const name = `${where} · ${work} · ${moment} · ${what}`;
      if (only && !name.includes(only)) continue;
      const result = await turn(WORK[work], server, words, when);
      rows.push({ name, ...result });
      const s = (ms) => `${(ms / 1000).toFixed(1)} s`;
      const ms = (n) => (Number.isNaN(n) ? '-' : `${n.toFixed(0)} ms`);
      console.log(`${name}: says it holds ${ms(result.told)}, the reply ends ${ms(result.reply)}, the last act without the words ${ms(result.hands)}, to the model ${result.reaches.toFixed(0)} ms, right after ${s(result.right)}, wrong acts ${result.wrong}, done twice ${result.twice}, thought ${result.thought} and wrote ${result.wrote} tokens after the words`);
    }
  }
}
if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(rows, null, 2));
if (check) {
  // One act may be in the middle as the words come; nothing begins after it.
  const bad = rows.filter((r) => r.wrong > 1 || r.twice > 0 || Number.isNaN(r.right));
  bad.forEach((r) => console.error(`NOT RIGHT: ${JSON.stringify(r)}`));
  process.exitCode = bad.length ? 1 : 0;
}
