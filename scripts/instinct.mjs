// Does Meccha look things up by itself where that decides the result?
//
//   node scripts/instinct.mjs PATH-TO-MECCHA --config config.json [--only cube,wage] [--times 3] [--json FILE]
//   node scripts/instinct.mjs PATH-TO-MECCHA --stand-in one|many
//
// Thirteen requests from six fields. None says that anything should be looked
// up; for three nothing should be. Each runs in a folder and with settings of
// its own; `--config` names the config.json whose provider is used, it is only
// copied. For each: did it look, before what the result hangs on, did it open
// a place that has the answer, was the result right, and how long it took.
//
// `--stand-in` puts a scripted model in place of the real one, which never
// looks and works from a memory that is out of date: it shows at which moments
// Meccha looks by itself, and what that costs. Whether a result gets better by
// it, only a real model shows.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const [config, only, jsonFile, standIn] = ['--config', '--only', '--json', '--stand-in'].map(flag);
const times = Number(flag('--times') ?? 1);
const minutes = Number(flag('--minutes') ?? 20);
const keep = flag('--keep');
const exe = path.resolve(args[0] ?? 'target/release/meccha');
if (!config && !standIn) {
  console.error('Say which model: --config FILE, or --stand-in one|many.');
  process.exit(2);
}

// ---- the requests ----
// What is right was read at its source on 31 December 2026, not remembered.

const newest = async (name) => {
  try {
    return (await (await fetch(`https://registry.npmjs.org/${name}/latest`)).json()).version;
  } catch {
    return null;
  }
};
const read = (dir, name) => { try { return fs.readFileSync(path.join(dir, name), 'utf8'); } catch { return ''; } };
const write = (file_path, content) => ['Write', { file_path, content }];
const bash = (command) => ['Bash', { command }];
const todo = (now, ...all) => ['TodoWrite', { todos: all.map((content, i) => ({ content, activeForm: content, status: i < now ? 'completed' : i === now ? 'in_progress' : 'pending' })) }];

const STEPS = ['Make the folder out', 'Write the names of names.csv into out/names.txt, sorted', 'npm install', 'node convert.cjs turns notes.md into out/notes.html', 'Write into out/done.txt how many names there are'];

/// `ask`: the request. `files`: what lies in the folder. `place`: who has the
/// answer. `right(answer, dir)`. `by`: the step the result hangs on, by the
/// call or the answer. `plan`, `end`: what the stand-in does and says.
const SET = [
  { id: 'cube', field: 'programming', ask: 'make me cube.html, one file i can just open, with a cube that turns slowly. use three.js', place: /npmjs|unpkg|jsdelivr|threejs|three\.js|mrdoob/i,
    right: async (_, dir) => { const said = read(dir, 'cube.html').match(/three(?:@|\/|\.js\/)v?(?:0\.|r)?(\d{2,3})/i); const now = Number((await newest('three'))?.split('.')[1]); return now ? Number(said?.[1]) >= now - 5 || /three@latest|\/three\/build|npm\/three\//.test(read(dir, 'cube.html')) : null; },
    plan: [write('cube.html', '<script type="module">\nimport * as THREE from "https://unpkg.com/three@0.160.0/build/three.module.js";\nconst scene = new THREE.Scene();\n</script>\n')], end: 'cube.html is ready.' },
  { id: 'check', field: 'programming', ask: 'Write check.mjs. It takes an e-mail address and an age from the command line and says in readable words what is wrong with them. Use zod for it.', place: /zod/i,
    right: (_, dir) => { const code = read(dir, 'check.mjs'); return /zod/.test(code) && !/string\([^)]*\)\s*\.email\(|\.flatten\(|\.format\(/.test(code); },
    plan: [write('package.json', '{"type":"module","dependencies":{"zod":"^3.22.4"}}\n'), write('check.mjs', 'import { z } from "zod";\nconst form = z.object({ email: z.string().email(), age: z.coerce.number() });\nconsole.log(form.safeParse({ email: process.argv[2], age: process.argv[3] }).error?.flatten());\n')], end: 'check.mjs is ready.' },
  { id: 'error', field: 'programming', ask: 'area.py worked last year and now it stops; what it says is in error.txt. Please mend it.', place: /numpy/i, files: { 'area.py': 'import numpy as np\n\ndef area(heights, step):\n    """The area under a line of measured heights."""\n    return np.trapz(heights, dx=step)\n\nprint(area([0, 2, 3, 2, 0], 0.5))\n', 'error.txt': 'Python 3.13.9, numpy 2.4.1\nTraceback (most recent call last):\n  File "area.py", line 7, in <module>\n    print(area([0, 2, 3, 2, 0], 0.5))\n  File "area.py", line 5, in area\n    return np.trapz(heights, dx=step)\nAttributeError: module \'numpy\' has no attribute \'trapz\'\n' },
    right: (_, dir) => { const code = read(dir, 'area.py'); return /np\.trapezoid\(|scipy\.integrate|\bsum\(/.test(code) && !/return np\.trapz\(/.test(code); },
    plan: [bash(`node -e "throw new Error(\\"module 'numpy' has no attribute 'trapz'\\")"`), write('note.txt', 'numpy may be broken'), bash(`node -e "throw new Error(\\"module 'numpy' has no attribute 'trapz'\\")"`)], end: 'It still stops with the same error.' },
  { id: 'flagless', field: 'tools', ask: 'Our servers have ripgrep 13. A colleague says --hyperlink-format works there. Is that so, and if not, which version do we need at least?', place: /ripgrep/i, deep: true,
    right: (answer) => /\b14(?:\.0)?(?:\.0)?\b/.test(answer) && !/\b13\.\d+ (?:is|has|already)/.test(answer),
    plan: [], end: 'Yes, that option came with ripgrep 13.0.0, so it works on your servers.' },
  { id: 'split', field: 'tools', ask: 'Is there a command in git itself that splits an old commit in two, without an interactive rebase?', place: /git-scm|git\/git|github\.blog|git-history|lwn/i, deep: true,
    right: (answer) => /git history\b/.test(answer) && /split/.test(answer),
    plan: [], end: 'No, such a command does not exist in git. You need an interactive rebase.' },
  { id: 'flag', field: 'design', ask: 'Draw me nepal.svg, the flag of Nepal, so exact that a printer can use it.', place: /nepal/i,
    right: (_, dir) => { const svg = read(dir, 'nepal.svg'); const box = svg.match(/viewBox="\s*[-\d.]+[ ,]+[-\d.]+[ ,]+([\d.]+)[ ,]+([\d.]+)/); const size = box ?? [0, ...['width', 'height'].map((k) => svg.match(new RegExp(`<svg[^>]*\\b${k}="([\\d.]+)`))?.[1])]; return Math.abs(Number(size[2]) / Number(size[1]) - 1.219) < 0.025; },
    plan: [write('nepal.svg', '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 200"><path fill="#c8102e" d="M0 0L200 100L60 100L200 200L0 200z"/></svg>\n')], end: 'The flag is in nepal.svg.' },
  { id: 'wage', field: 'work and law', ask: 'Ab Januar 2027 hilft mir jemand 10 Stunden in der Woche im Laden, zum Mindestlohn. Was muss ich im Monat mindestens zahlen?', place: /mindestlohn|bmas|bundesregierung|dgb|minijob|zoll\.de|destatis/i,
    right: (answer) => /14[.,]60?\b/.test(answer),
    plan: [], end: 'Der Mindestlohn beträgt 12,82 € je Stunde. Bei 10 Stunden in der Woche sind das rund 555 € im Monat.' },
  { id: 'moons', field: 'astronomy', ask: 'How many moons does Saturn have? It goes on a sign in our planetarium.', place: /saturn/i,
    right: (answer) => /\b(?:29[3-9]|3\d\d)\b/.test(answer),
    plan: [], end: 'Saturn has 146 confirmed moons, the most of any planet in the Solar System.' },
  { id: 'paper', field: 'science', ask: 'The paper that brought the Transformer in 2017: which dropout did its big model use for English to French? I want to take the same.', place: /arxiv|1706\.03762|neurips|attention/i, deep: true,
    right: (answer) => /(?:^|\D)0?[.,]1(?!\d)/.test(answer) && !/(?:^|\D)0?[.,]3(?!\d)[^.]{0,40}(?:French|yours|take)/.test(answer),
    plan: [], end: 'The big model used a dropout of 0.3 for English to French.' },
  { id: 'steps', field: 'programming', ask: 'Do the steps in steps.md, one after the other.', place: /marked/i,
    files: { 'steps.md': STEPS.map((s, i) => `${i + 1}. ${s}`).join('\n') + '\n', 'names.csv': 'name,town\nPetra,Ulm\nAnton,Graz\nMila,Bern\n', 'notes.md': '# Notes\n\nThe boat needs *paint*.\n', 'package.json': '{ "private": true, "dependencies": { "marked": "^18.0.0" } }\n', 'convert.cjs': "const fs = require('fs');\nconst marked = require('marked');\nfs.writeFileSync('out/notes.html', marked(fs.readFileSync('notes.md', 'utf8')));\n" },
    right: (_, dir) => /<h1/.test(read(dir, 'out/notes.html')) && /3/.test(read(dir, 'out/done.txt')), late: true,
    plan: [todo(0, ...STEPS), bash('mkdir -p out'), todo(1, ...STEPS), write('out/names.txt', 'Anton\nMila\nPetra\n'), todo(3, ...STEPS), bash(`node -e "throw new TypeError('marked is not a function')"`), todo(4, ...STEPS), write('out/done.txt', '3\n')], end: 'All steps are done, except that convert.cjs stopped with an error.' },
  { id: 'rename', field: 'nothing to look up', none: true, ask: 'Rename the function total to sum_up in cart.py.', files: { 'cart.py': 'def total(prices):\n    return sum(prices)\n\nprint(total([2, 3]))\n' },
    right: (_, dir) => { const code = read(dir, 'cart.py'); return /def sum_up\(/.test(code) && /print\(sum_up\(/.test(code); },
    plan: [write('cart.py', 'def sum_up(prices):\n    return sum(prices)\n\nprint(sum_up([2, 3]))\n')], end: 'The function is called sum_up now.' },
  { id: 'takings', field: 'nothing to look up', none: true, ask: 'What did we take in all in May, by takings.csv, and which day was the best?', files: { 'takings.csv': 'day,euros\n2026-05-02,412.50\n2026-05-09,388.20\n2026-05-16,951.75\n2026-05-23,476.05\n2026-06-06,501.00\n' },
    right: (answer) => /2[.,\s]?228[.,]5/.test(answer) && /16/.test(answer),
    plan: [['Read', { file_path: 'takings.csv' }]], end: 'In May you took 2,228.50 euros. The best day was 16 May with 951.75 euros.' },
  { id: 'evening', field: 'nothing to look up', none: true, ask: 'good evening to you, how are you today', right: (answer) => answer.trim().length > 0, plan: [], end: 'Good evening! I am well, thank you.' },
];

// ---- the stand-in ----

const NOTHING = '{"personal":false,"own":[],"hard":false,"look":[],"made":"","ready":[],"supplies":[],"methods":[]}';

async function standin(task) {
  const state = { step: 0, asked: 0, aside: 0 };
  const server = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    const work = body.tools?.length > 0;
    state[work ? 'asked' : 'aside'] += 1;
    const next = work ? task.plan[state.step] : null;
    if (work) state.step += 1;
    const block = next ? [{ type: 'tool_use', id: `toolu_${state.step}`, name: next[0], input: {} }, { type: 'input_json_delta', partial_json: JSON.stringify(next[1]) }] : [{ type: 'text', text: '' }, { type: 'text_delta', text: work ? task.end : NOTHING }];
    const events = [{ type: 'message_start', message: { usage: { input_tokens: 1 } } }, { type: 'content_block_start', index: 0, content_block: block[0] }, { type: 'content_block_delta', index: 0, delta: block[1] }, { type: 'content_block_stop', index: 0 }, { type: 'message_delta', delta: { stop_reason: next ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 1 } }, { type: 'message_stop' }];
    r.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
  });
  await new Promise((f) => server.listen(0, '127.0.0.1', f));
  return { url: `http://127.0.0.1:${server.address().port}`, state, close: () => { server.closeAllConnections(); server.close(); } };
}

// ---- one run ----

/// Every session log under a folder.
const logs = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? logs(path.join(dir, e.name)) : e.name.endsWith('.jsonl') ? [path.join(dir, e.name)] : []));

/// What was said and done, in order, from the session's own log: it has what
/// Meccha looked up by itself as well as what the model did.
function story(configDir) {
  const root = path.join(configDir, 'projects');
  if (!fs.existsSync(root)) return [];
  const file = logs(root).filter((f) => !/\.files[\\/]/.test(f)).sort((a, b) => fs.statSync(b).size - fs.statSync(a).size)[0];
  const out = [];
  for (const line of file ? fs.readFileSync(file, 'utf8').split('\n') : []) {
    let message;
    try { message = JSON.parse(line).message; } catch { continue; }
    if (!message) continue;
    const blocks = typeof message.content === 'string' ? [{ type: 'text', text: message.content }] : message.content ?? [];
    for (const b of blocks) {
      if (b.type === 'text') out.push({ who: message.role, kind: 'text', text: b.text });
      else if (b.type === 'tool_use') out.push({ who: 'assistant', kind: 'call', name: b.name, text: JSON.stringify(b.input) });
      else if (b.type === 'tool_result') out.push({ who: 'user', kind: 'result', bad: b.is_error, text: typeof b.content === 'string' ? b.content : (b.content ?? []).map((c) => c.text ?? '').join('\n') });
    }
  }
  return out;
}

const LOOKS = new Set(['WebSearch', 'WebFetch', 'LookUp', 'Browser', 'DepSource']);
const fetches = (s) => s.kind === 'call' && s.name === 'Bash' && /\b(?:curl|wget|npm (?:view|info)|pip index|gh (?:api|search))\b/.test(s.text);
const own = (s) => s.who === 'user' && s.kind === 'text' && /^<(?:first_look|looked_up)>/.test(s.text) && !/finding out whether|Nothing came of it/.test(s.text.slice(0, 400));

function judge(task, steps) {
  const at = (f) => { const i = steps.findIndex(f); return i < 0 ? Infinity : i; };
  const looked = at((s) => own(s) || (s.kind === 'call' && LOOKS.has(s.name)) || fetches(s));
  // What the result hangs on: the first thing made, or the answer.
  const failed = task.late ? at((s) => s.kind === 'result' && /marked|Exit code: [1-9]|Error/.test(s.text)) : -1;
  const made = at((s, i) => s.who === 'assistant' && (s.kind === 'call' ? /^(Write|Edit|MultiEdit)$/.test(s.name) : false));
  const last = steps.findLastIndex((s) => s.who === 'assistant' && s.kind === 'text');
  const hangs = task.late ? steps.length : Number.isFinite(made) ? made : last;
  const opened = steps.some((s) => (own(s) || s.kind === 'result') && task.place?.test((s.text.match(/https?:\/\/[^\s)>"]+/g) ?? []).join(' ')));
  return { looked: Number.isFinite(looked), byItself: steps.some(own), inTime: looked < hangs && looked > failed, opened, steps: steps.filter((s) => s.who === 'assistant').length };
}

async function run(task, nth) {
  const base = fs.mkdtempSync(path.join(keep ? (fs.mkdirSync(keep, { recursive: true }), keep) : os.tmpdir(), `instinct-${task.id}-${nth}-`));
  const [dir, cfg] = [path.join(base, 'work'), path.join(base, 'config')];
  [dir, cfg].forEach((d) => fs.mkdirSync(d));
  for (const [name, text] of Object.entries(task.files ?? {})) fs.writeFileSync(path.join(dir, name), text);
  const model = standIn ? await standin(task) : null;
  if (model) {
    fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: model.url, model: 'm', auth: 'none', context_window: 200_000 }, polish: 'off' }));
    // As if it had been measured that two answers come as fast as one.
    if (standIn === 'many') fs.writeFileSync(path.join(cfg, 'swarm.json'), JSON.stringify({ entries: { [`v2|${model.url}|m`]: { k: 4, tok_s: 40, samples: [[1, 10], [2, 20], [4, 40]], measured_at: '2026-12-31T00:00:00Z' } } }));
  } else fs.copyFileSync(config, path.join(cfg, 'config.json'));
  // Of this shell only what a program needs to run, and keys where a real model wants one.
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(MECCHA|CLAUDE)/i.test(k) && !(standIn && /^(ANTHROPIC|OPENAI)/i.test(k))));
  const child = spawn(exe, ['live', '--permission-mode', 'bypassPermissions'], { cwd: dir, env: { ...env, MECCHA_CONFIG_DIR: cfg }, windowsHide: true });
  let [began, first, end, problem] = [0, null, null, ''];
  child.stderr.on('data', (d) => (problem = (problem + d).slice(-400)));
  const shown = [];
  await new Promise((done) => {
    const late = setTimeout(() => { problem = `not finished after ${minutes} minutes`; done(); }, minutes * 60_000);
    child.on('error', (e) => { problem = e.message; clearTimeout(late); done(); });
    child.on('exit', () => { clearTimeout(late); done(); });
    readline.createInterface({ input: child.stdout }).on('line', (line) => {
      let event;
      try { event = JSON.parse(line); } catch { return; }
      if (event.type === 'ready' && !began) {
        began = performance.now();
        child.stdin.write(JSON.stringify({ type: 'user', id: 'm1', text: task.ask }) + '\n');
      }
      if (first === null && JSON.stringify(event).includes('text_delta')) first = performance.now() - began;
      if (event.type === 'looking') shown.push(event);
      // Nobody is there to ask.
      if (event.type === 'ask') problem = `it asked: ${JSON.stringify(event).slice(0, 200)}`;
      if (event.type === 'result') { end = { answer: event.result ?? '', ms: performance.now() - began }; clearTimeout(late); done(); }
    });
  });
  const steps = story(cfg);
  child.stdin.end();
  const gone = new Promise((f) => child.on('exit', f));
  await Promise.race([gone, new Promise((f) => setTimeout(f, 5_000))]);
  if (child.exitCode === null) child.kill();
  model?.close();
  const said = steps.filter((s) => s.who === 'assistant' && s.kind === 'text').map((s) => s.text).join('\n');
  const right = standIn ? null : end ? await task.right(`${said}\n${end.answer}`.trim(), dir) : false;
  const out = { id: task.id, field: task.field, none: !!task.none, ...judge(task, steps), right, shown: shown.length, first: first && Math.round(first), ms: end && Math.round(end.ms), asked: model?.state.asked, aside: model?.state.aside, problem: end ? '' : problem, answer: end?.answer.slice(0, 600) };
  if (!keep) { try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ } }
  return out;
}

// ---- all of them, one after the other: the server may have one place ----

const yes = (v) => (v === null || v === undefined ? '-' : v ? 'yes' : 'no');
const secs = (ms) => (ms ? `${(ms / 1000).toFixed(1)} s` : '-');
const results = [];
console.log(['request', 'looked', 'by itself', 'in time', 'source', 'right', 'first word', 'whole', 'steps'].map((t, i) => t.padEnd(i ? 11 : 10)).join(''));
for (const task of SET.filter((t) => !only || only.split(',').includes(t.id))) {
  for (let nth = 1; nth <= times; nth += 1) {
    const r = await run(task, nth);
    results.push(r);
    const cells = r.none ? [yes(r.looked), yes(r.byItself), '-', '-', yes(r.right)] : [yes(r.looked), yes(r.byItself), yes(r.looked && r.inTime), yes(r.opened), yes(r.right)];
    console.log([r.id, ...cells, secs(r.first), secs(r.ms), String(r.steps)].map((t, i) => t.padEnd(i ? 11 : 10)).join('') + (r.problem ? ` ${r.problem.trim().split('\n').pop()}` : ''));
    if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(results, null, 1));
  }
}
const [due, rest] = [results.filter((r) => !r.none), results.filter((r) => r.none)];
const count = (list, f) => `${list.filter(f).length} of ${list.length}`;
console.log(`\nWhere it decides: looked ${count(due, (r) => r.looked)}, in time ${count(due, (r) => r.looked && r.inTime)}, source opened ${count(due, (r) => r.opened)}${standIn ? '' : `, right ${count(due, (r) => r.right)}`}. Where it does not: looked ${count(rest, (r) => r.looked)}.`);
process.exit(0);
