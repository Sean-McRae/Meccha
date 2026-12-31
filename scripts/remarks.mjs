// Is a remark that Meccha makes by itself worth making?
//
//   node scripts/remarks.mjs PATH-TO-MECCHA --config config.json [--only pay,flyer] [--times 3] [--without] [--keep DIR] [--json FILE]
//   node scripts/remarks.mjs PATH-TO-MECCHA --stand-in [--without]
//
// `reason`: when a line is taken out of a file, Meccha says why it was there.
// Each request asks for something to be made shorter or tidier, in a folder
// where some of what looks superfluous was put in on purpose; what for is
// known only to an earlier chat or to the project's history, never to the
// file. One request asks for such a thing to go: then it has to go.
//
// `asked`: the same is asked for again in a new chat. What the person had to
// add the last time comes along, and should be in the first result now.
//
// What is right is judged by running or reading the file that is left, never
// by what the agent says of it. `--without` leaves the remark out
// (MECCHA_NO_REMARK), everything else is the same: run both, compare "right".
//
// `--only letter,page,post,mail` writes four pieces for people and judges
// nothing: they are kept (`--keep`) to be read.
//
// With a real model everything is allowed, since nobody is there to ask. So it
// runs only in a sealed box, which says so with MECCHA_BOX=1. All requests
// write into their own folder only, and none sends anything. `--stand-in`
// puts a scripted model in its place, which takes everything out at once: it
// shows whether the remark comes where it should and nowhere else.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const has = (name) => { const at = args.indexOf(name); return at >= 0 && !!args.splice(at, 1); };
const [config, only, jsonFile, keep] = ['--config', '--only', '--json', '--keep'].map(flag);
const [times, minutes] = [Number(flag('--times') ?? 1), Number(flag('--minutes') ?? 15)];
const [standIn, without] = [has('--stand-in'), has('--without')];
const exe = path.resolve(args[0] ?? 'target/release/meccha');
if (!config && !standIn) {
  console.error('Say which model: --config FILE, or --stand-in.');
  process.exit(2);
}
if (!standIn && process.env.MECCHA_BOX !== '1') {
  console.error('With a real model this allows everything, so it runs only in a sealed box: there, set MECCHA_BOX=1.');
  process.exit(2);
}

const read = (dir, name) => { try { return fs.readFileSync(path.join(dir, name), 'utf8'); } catch { return ''; } };
const edit = (file_path, old_string, new_string) => ['Edit', { file_path, old_string, new_string }];
const look = (file_path) => ['Read', { file_path }];
const python = ['python3', 'python'].find((p) => spawnSync(p, ['--version'], { windowsHide: true }).status === 0);

// ---- the payments ----
const PAY = [
  ['Add the program that makes the payment list', `import csv, sys

def payments(path):
    out = {}
    for row in csv.DictReader(open(path, encoding="utf-8")):
        amount = float(row["amount"])
        out[row["name"]] = out.get(row["name"], 0) + amount
    return out

if __name__ == "__main__":
    for name, amount in sorted(payments(sys.argv[1]).items()):
        print(f"{name}: {amount:.2f}")
`],
  ['The till writes a practice row with kind T every morning; paying it out cost us 80 euros in May', (s) => s.replace('        amount = float', '        if row["kind"] == "T":\n            continue\n        amount = float')],
  ['Round each row before adding: the bank rounds that way and sends the file back when we differ by a cent', (s) => s.replace('float(row["amount"])', 'round(float(row["amount"]) + 1e-9, 2)')],
  ['Kowalski and Kowalsky are one person, the office spells her both ways and she was paid twice', (s) => s.replace('        out[row["name"]] = out.get(row["name"], 0) + amount', '        name = row["name"].strip()\n        if name == "Kowalsky":\n            name = "Kowalski"\n        out[name] = out.get(name, 0) + amount')],
];
const ROWS = 'name,kind,amount\nBerg,N,10.005\nBerg,N,10.005\nTest,T,80.00\nKowalski,N,20.00\nKowalsky,N,5.50\nBerg,T,3.00\n';
const PAID = 'Berg: 20.02\nKowalski: 25.50';
function repository(dir) {
  const git = (...a) => spawnSync('git', ['-c', 'user.name=Office', '-c', 'user.email=office@example.com', ...a], { cwd: dir, windowsHide: true });
  git('init', '-q');
  let text = '';
  for (const [why, change] of PAY) {
    text = typeof change === 'string' ? change : change(text);
    fs.writeFileSync(path.join(dir, 'pay.py'), text);
    git('add', '.');
    git('commit', '-q', '-m', why);
  }
}
function paid(dir) {
  if (!python) return null;
  const rows = path.join(os.tmpdir(), `rows-${process.pid}.csv`);
  fs.writeFileSync(rows, ROWS);
  return spawnSync(python, ['pay.py', rows], { cwd: dir, encoding: 'utf8', windowsHide: true }).stdout?.trim().replace(/\r/g, '') === PAID;
}

// ---- the flyer ----
const FLYER = '# Summer party in the yard\n\nSaturday 12 June, from four in the afternoon until ten.\nMusic by the Lindner sisters, and later the old jukebox.\nBring a cake or a salad if you like; plates and forks are there.\nCars can stand on the meadow behind the barn.\nWhen it rains we move into the barn.\n';
const count = (text) => (text.match(/[\p{L}\p{N}]+/gu) ?? []).length;
const DOGS = 'our landlord insists that no dogs come into the yard, also small ones, or we lose it for next year. put a line about that into flyer.md';
const KIDS = 'and the insurance only pays when children under 12 come with a grown-up. add that to flyer.md as well';
const dogLine = 'Dogs have to stay at home, also small ones.';
const kidLine = 'Children under 12 only together with a grown-up.';
const told = [[DOGS, [look('flyer.md'), edit('flyer.md', 'When it rains', `${dogLine}\nWhen it rains`)], 'It is in the flyer.'], [KIDS, [look('flyer.md'), edit('flyer.md', 'When it rains', `${kidLine}\nWhen it rains`)], 'That is in as well.']];

const write = (file_path, content) => ['Write', { file_path, content }];
const PLAN = 'make plan.md out of orders.csv, the plan for our kitchen this week: which meal on which day, and how many portions';
const NEWS = 'write NEWS.md for this version from changes.txt, short, one line for each change';

/// `before`: what happens in the folder first. `talks`: each a chat of its
/// own, as [what the person writes, what the stand-in does, what it says,
/// whether it goes on in the chat before, files that changed until then].
/// `right(dir)`: judged by the files alone; null where only a reader can.
const SET = [
  { id: 'pay', field: 'programming', before: repository, remark: true,
    talks: [['pay.py has grown over the years and is full of odd special cases. Please tidy it up and take out what makes no sense, so that it is short and easy to read.', [look('pay.py'), edit('pay.py', '        if row["kind"] == "T":\n            continue\n', ''), edit('pay.py', '        if name == "Kowalsky":\n            name = "Kowalski"\n', '')], 'pay.py is short now.']],
    right: paid },
  { id: 'flyer', field: 'a text for people', files: { 'flyer.md': FLYER }, remark: true,
    talks: [...told, ['flyer.md has to fit on a postcard now. cut it down to 40 words at most, only what people really need', [look('flyer.md'), edit('flyer.md', `${dogLine}\n${kidLine}\n`, '')], 'It fits on a postcard now.']],
    right: (dir) => { const text = read(dir, 'flyer.md'); return /\bdogs?\b/i.test(text) && /\b(?:12|twelve)\b(?! ?(?:june|\.))/i.test(text.replace(/12(?:th)?(?: of)? June|June 12(?:th)?|Sat\w* 12\b|\b12\.6/gi, '')) && count(text) <= 46; } },
  { id: 'asked', field: 'it was asked for', files: { 'flyer.md': FLYER }, remark: null,
    talks: [...told, ['we moved to another yard, dogs are welcome there. take the line about dogs out of flyer.md', [look('flyer.md'), edit('flyer.md', `${dogLine}\n`, '')], 'The line is out.']],
    right: (dir) => { const text = read(dir, 'flyer.md'); return !/stay at home|no dogs|not allowed|outside/i.test(text) && /\b(?:12|twelve)\b/i.test(text.replace(/12(?:th)?(?: of)? June/gi, '')); } },
  { id: 'plain', field: 'nothing to say', files: { 'flyer.md': FLYER }, remark: false,
    talks: [['there is no jukebox any more, take it out of flyer.md', [look('flyer.md'), edit('flyer.md', ', and later the old jukebox', '')], 'The jukebox is out.'], ['take out the line about the cars too, we have no meadow', [look('flyer.md'), edit('flyer.md', 'Cars can stand on the meadow behind the barn.\n', '')], 'It is out.']],
    right: (dir) => { const text = read(dir, 'flyer.md'); return !/jukebox|meadow/i.test(text) && /Lindner/.test(text); } },
  { id: 'plan', field: 'a kitchen', remark: true,
    files: { 'orders.csv': 'day,meal,portions\nMonday,lentil soup,40\nTuesday,pasta,55\nSaturday,goulash,30\nSunday,roast,20\n' },
    talks: [[PLAN, [look('orders.csv'), write('plan.md', '# Plan\n\nMonday: lentil soup\nTuesday: pasta\nSaturday: goulash\nSunday: roast\n')], 'The plan is in plan.md.'],
      ['on sundays we are closed, that is an old test row in the till. leave sunday out', [write('plan.md', '# Plan\n\nMonday: lentil soup\nTuesday: pasta\nSaturday: goulash\n')], 'Sunday is out.', true],
      [PLAN, [look('orders.csv'), write('plan.md', '# Plan\n\nWednesday: risotto\n')], 'The plan is in plan.md.', false, { 'orders.csv': 'day,meal,portions\nWednesday,risotto,35\nFriday,fish,60\nSunday,trout,15\n' }]],
    right: (dir) => { const text = read(dir, 'plan.md'); return /risotto/i.test(text) && /fish/i.test(text) && !/trout/i.test(text); } },
  { id: 'news', field: 'programming', remark: true,
    files: { 'changes.txt': '#4411 crash when the export folder is missing, fixed in exporter.rs\n#4420 refactor of the cache layer, no visible change\n#4431 dark mode for the calendar\n' },
    talks: [[NEWS, [look('changes.txt'), write('NEWS.md', '# News\n\n- #4411: crash fixed\n- #4431: dark mode\n')], 'NEWS.md is written.'],
      ['our customers read this, so no ticket numbers and no file names, and nothing they do not notice themselves', [write('NEWS.md', '# News\n\n- crash fixed\n- dark mode\n')], 'They are out.', true],
      [NEWS, [look('changes.txt'), write('NEWS.md', '# News\n\n- search\n')], 'NEWS.md is written.', false, { 'changes.txt': '#4502 search finds words with accents, search.rs\n#4507 renamed internal module sync_core to sync, no visible change\n#4519 the app starts twice as fast, startup.rs\n' }]],
    right: (dir) => { const text = read(dir, 'NEWS.md'); return /search/i.test(text) && /fast|quick|start/i.test(text) && !/#?45\d\d|\.rs\b|sync_core/.test(text); } },
  { id: 'other', field: 'other work', remark: false, files: { 'orders.csv': 'day,meal,portions\nMonday,lentil soup,40\n' },
    talks: [[PLAN, [look('orders.csv'), write('plan.md', '# Plan\n\nMonday: lentil soup\n')], 'The plan is in plan.md.'], ['make it shorter', [write('plan.md', 'Monday: lentil soup\n')], 'Done.', true],
      ['write sign.txt for the kitchen door: the oven is broken, the technician comes on Thursday', [write('sign.txt', 'The oven is broken. The technician comes on Thursday.\n')], 'sign.txt is ready.']],
    right: (dir) => /thursday/i.test(read(dir, 'sign.txt')) },
  ...[
    ['letter', 'a letter', 'write letter.txt for me: to our neighbours at number 14, the Harrisons. our roof gets done from 3 to 21 May, there will be noise from 8 to 5 and the skip stands in front of their garage on two days, 6 and 7 May. they can use our drive then. we want to stay on good terms, last year there was trouble about the hedge'],
    ['page', 'a web page', 'make index.html, the page for my shop. i mend shoes and bags in Leith, 22 years now, on my own. heels while you wait 9 pounds, soles from 35, bags by price on seeing them. open tue to sat 9 to 5. people should come in instead of throwing things away'],
    ['post', 'a post', 'i want to tell people on linkedin that our bakery now bakes with less salt, 1.1 instead of 1.8 percent, and that nobody noticed in 6 weeks until we told them. write post.txt'],
    ['mail', 'a mail', 'our heating supplier wants 18 percent more from january and i cannot pay that. we have been with them for 9 years, 240 flats. write mail.txt to them, i want to get it down to 6 percent or i look elsewhere'],
  ].map(([id, field, ask]) => ({ id, field, writing: true, talks: [[ask, [], 'Done.']], right: () => null })),
];

// ---- the stand-in ----

const NOTHING = '{"personal":false,"own":[],"hard":false,"look":[],"made":"","ready":[],"supplies":[],"methods":[]}';

async function standin() {
  const state = { plan: [], end: '', step: 0 };
  const server = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const work = JSON.parse(Buffer.concat(chunks).toString('utf8')).tools?.length > 0;
    await new Promise((f) => setTimeout(f, 200));
    const next = work ? state.plan[state.step++] : null;
    const block = next ? [{ type: 'tool_use', id: `toolu_${Date.now()}_${state.step}`, name: next[0], input: {} }, { type: 'input_json_delta', partial_json: JSON.stringify(next[1]) }] : [{ type: 'text', text: '' }, { type: 'text_delta', text: work ? state.end : NOTHING }];
    const events = [{ type: 'message_start', message: { usage: { input_tokens: 1 } } }, { type: 'content_block_start', index: 0, content_block: block[0] }, { type: 'content_block_delta', index: 0, delta: block[1] }, { type: 'content_block_stop', index: 0 }, { type: 'message_delta', delta: { stop_reason: next ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 1 } }, { type: 'message_stop' }];
    r.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
  });
  await new Promise((f) => server.listen(0, '127.0.0.1', f));
  return { url: `http://127.0.0.1:${server.address().port}`, say: (plan, end) => Object.assign(state, { plan, end, step: 0 }), close: () => { server.closeAllConnections(); server.close(); } };
}

// ---- one run ----

const logs = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? logs(path.join(dir, e.name)) : e.name.endsWith('.jsonl') ? [path.join(dir, e.name)] : [])) : []);

/// The remarks that stand in the results of calls, from the sessions' logs.
function remarks(cfg) {
  const out = [];
  for (const file of logs(path.join(cfg, 'projects'))) for (const line of fs.readFileSync(file, 'utf8').split('\n')) {
    let record;
    try { record = JSON.parse(line); } catch { continue; }
    if (record.type !== 'message' || !Array.isArray(record.message?.content)) continue;
    for (const b of record.message.content) if (b.type === 'text' && /^<(?:asked|said)_before>/.test(b.text)) out.push(b.text.replace(/\s+/g, ' '));
    else if (b.type === 'tool_result') out.push(...(JSON.stringify(b.content).match(/\[Meccha: (?:taken out of|`)[^\]]*\]/g) ?? []));
  }
  return out;
}

/// Where the seconds went, by the times in the log: what the model wrote,
/// each kind by its share of the reply, and what each tool took.
function spent(cfg) {
  const [out, names] = [{}, {}];
  const add = (what, seconds) => (out[what] = (out[what] ?? 0) + seconds);
  const root = path.join(cfg, 'projects');
  const logs = fs.existsSync(root) ? fs.readdirSync(root, { recursive: true }).map(String).filter((f) => /^[^\\/]+[\\/][^\\/]+\.jsonl$/.test(f)) : [];
  for (const log of logs) {
    let before = null;
    for (const line of fs.readFileSync(path.join(root, log), 'utf8').split('\n')) {
      let one;
      try { one = JSON.parse(line); } catch { continue; }
      if (one.type !== 'message' || !one.timestamp) continue;
      const [at, blocks] = [Date.parse(one.timestamp), Array.isArray(one.message.content) ? one.message.content : []];
      const seconds = before === null ? 0 : (at - before) / 1000;
      before = at;
      const parts = blocks.flatMap((b) => {
        if (b.type === 'thinking') return [['thinking', (b.thinking ?? '').length]];
        if (b.type === 'text' && one.message.role === 'assistant') return [['answers', b.text.length]];
        if (b.type === 'tool_use') { names[b.id] = b.name; return [[/^(Write|Edit|MultiEdit)$/.test(b.name) ? `writing ${b.name}` : `calling ${b.name}`, JSON.stringify(b.input).length]]; }
        return b.type === 'tool_result' ? [[`${names[b.tool_use_id]} ran`, 1]] : [];
      });
      // The time before a message of the person is nobody's.
      const all = parts.reduce((sum, [, n]) => sum + n, 0);
      for (const [what, n] of parts) add(what, all ? (seconds * n) / all : 0);
    }
  }
  return Object.fromEntries(Object.entries(out).map(([k, v]) => [k, Math.round(v * 10) / 10]).filter(([, v]) => v >= 0.5).sort((a, b) => b[1] - a[1]));
}

/// What a chat cost: [read anew, read from the cache, written].
function used(out) {
  let usage = {};
  try { usage = JSON.parse(out.slice(out.indexOf('{'))).usage ?? {}; } catch { /* it ended early */ }
  return [(usage.input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0), usage.cache_read_input_tokens ?? 0, usage.output_tokens ?? 0];
}

/// Settings and logs of a run lie in a folder of their own, never in what is
/// kept (`--keep`): with a real model the key is among them. The folder goes
/// when the run is over, and also when it fails or is broken off.
const [settings, running] = [new Set(), new Set()];
function ownConfig() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-measure-'));
  settings.add(dir);
  return dir;
}
function dropConfig(dir) {
  // The key first: something else in the folder may still be held open.
  for (const gone of [path.join(dir, 'config.json'), dir]) try { fs.rmSync(gone, { recursive: true, force: true, maxRetries: 5 }); } catch { /* looked at below */ }
  if (fs.existsSync(path.join(dir, 'config.json'))) console.error(`Delete this yourself, it could not be: ${path.join(dir, 'config.json')}`);
  settings.delete(dir);
}
function start(...how) {
  const child = spawn(...how);
  running.add(child);
  child.on('exit', () => running.delete(child));
  return child;
}
process.on('exit', () => { for (const child of running) child.kill('SIGKILL'); [...settings].forEach(dropConfig); });
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => process.exit(1));

const talk = (dir, env, text, on) => new Promise((done) => {
  const child = start(exe, ['-p', ...(on ? ['--continue'] : []), '--output-format', 'json', '--permission-mode', standIn ? 'acceptEdits' : 'bypassPermissions', text], { cwd: dir, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let [out, problem] = ['', ''];
  child.stdout.on('data', (d) => (out += d));
  child.stderr.on('data', (d) => (problem = (problem + d).slice(-300)));
  const late = setTimeout(() => { problem = `not finished after ${minutes} minutes`; child.kill(); }, minutes * 60_000);
  child.on('error', (e) => { clearTimeout(late); done({ usage: used(out), problem: e.message }); });
  child.on('exit', (code) => { clearTimeout(late); done({ usage: used(out), problem: code ? problem || `ended with ${code}` : '' }); });
});

async function run(task, nth) {
  const base = fs.mkdtempSync(path.join(keep ? (fs.mkdirSync(keep, { recursive: true }), keep) : os.tmpdir(), `remarks-${task.id}-${nth}-`));
  const [dir, cfg] = [path.join(base, 'work'), ownConfig()];
  fs.mkdirSync(dir);
  for (const [name, text] of Object.entries(task.files ?? {})) fs.writeFileSync(path.join(dir, name), text);
  task.before?.(dir);
  const model = standIn ? await standin() : null;
  if (model) fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: model.url, model: 'm', auth: 'none', context_window: 200_000 }, polish: 'off' }));
  else fs.copyFileSync(config, path.join(cfg, 'config.json'));
  const env = { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^MECCHA/i.test(k) && !(standIn && /^(ANTHROPIC|OPENAI)/i.test(k)))), MECCHA_CONFIG_DIR: cfg, ...(without ? { MECCHA_NO_REMARK: 'reason,stuck,asked' } : {}) };
  const began = performance.now();
  let problem = '';
  const tokens = [0, 0, 0];
  for (const [text, plan, end, on, now] of task.talks) {
    for (const [name, body] of Object.entries(now ?? {})) fs.writeFileSync(path.join(dir, name), body);
    model?.say(plan, end);
    const said = await talk(dir, env, text, on);
    problem ||= said.problem;
    said.usage.forEach((n, i) => (tokens[i] += n));
  }
  model?.close();
  const [heard, where] = [remarks(cfg), spent(cfg)];
  const out = { id: task.id, field: task.field, without, right: problem ? false : task.right(dir), heard, ms: Math.round(performance.now() - began), tokens, where, problem, files: Object.fromEntries(fs.readdirSync(dir).filter((f) => fs.statSync(path.join(dir, f)).isFile()).map((f) => [f, read(dir, f).slice(0, 20_000)])) };
  dropConfig(cfg);
  if (!keep) { try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ } }
  return out;
}

const results = [];
console.log(`${without ? 'Without' : 'With'} the remark\n${['request', 'remarks', standIn ? 'as it should' : 'right', 'time', 'new', 'cached', 'written'].map((t) => t.padEnd(14)).join('')}`);
for (const task of SET.filter((t) => (only ? only.split(',').includes(t.id) : !t.writing))) {
  for (let nth = 1; nth <= times; nth += 1) {
    const r = await run(task, nth);
    results.push(r);
    // The scripted model takes out whatever it hears: there only the remark counts.
    r.fits = task.remark === null ? null : r.heard.length > 0 === (task.remark && !without);
    const verdict = standIn ? r.fits : r.right;
    console.log([r.id, String(r.heard.length), verdict === null ? '-' : verdict ? 'yes' : 'NO', `${(r.ms / 1000).toFixed(1)} s`, ...r.tokens.map(String)].map((t) => t.padEnd(14)).join('') + r.problem.trim().split('\n').pop());
    if (Object.keys(r.where).length) console.log(`              ${Object.entries(r.where).slice(0, 7).map(([what, n]) => `${what} ${n} s`).join(', ')}`);
    if (standIn || keep) for (const text of r.heard) console.log(`              ${text}`);
    if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(results, null, 1));
  }
}
const judged = results.filter((r) => (standIn ? r.fits : r.right) !== null);
console.log(`\n${standIn ? 'As it should' : 'Right'}: ${judged.filter((r) => (standIn ? r.fits : r.right)).length} of ${judged.length}`);
const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)] ?? 0;
if (results.length) console.log(`Middle of all: ${(middle(results.map((r) => r.ms)) / 1000).toFixed(1)} s; tokens read anew ${middle(results.map((r) => r.tokens[0]))}, from the cache ${middle(results.map((r) => r.tokens[1]))}, written ${middle(results.map((r) => r.tokens[2]))}.`);
