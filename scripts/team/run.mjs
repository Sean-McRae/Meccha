#!/usr/bin/env node
// What a team is good for, measured: the same tasks done by one agent alone,
// by one alone that may think as much as the team did, and by the program as
// it is, which may use helpers and is not told to.
//
//   node run.mjs --check                          the tasks themselves, no model
//   node run.mjs MECCHA first|known|fresh|fit|one|two|small --config FILE [--seeds 1,2]
//                [--alone] [--unasked] [--words N] [--only KIND,KIND] [--json FILE]
//                [--turns OLDER] [--trail] [--after]
//
//   first   six kinds of question whose nearest answer is wrong
//   known   five more that one agent alone gets right: nothing may be lost there
//   fresh   three more, for trying what was made with an eye on the others
//   fit     a server and a client that have to fit each other
//   one     a game for two, both players in one page
//   two     the same game, each player at a page of their own
//   small   three things that are done sooner than they are told
//   ordinary  six programs, a question whose near answer is wrong, and a new
//           name: nothing in them says how to go about it. As it is, and alone
//
//   --alone    without helpers
//   --unasked  fit: helpers may be used, and nobody speaks of them
//   --words N  goes over it again until the model has written so many tokens
//   --trail    what was in answer.txt when, and what went between the agents
//   --after    each answer is asked about once more, from the same point on in
//              several ways, and what each changes is counted (DOUBTS)
//   --turns    the ways to do it take turns task by task, so that a slow hour
//              hits all alike: OLDER, the program to compare with, as it is;
//              MECCHA as it is; MECCHA alone, with the tokens the team took.
//              known: only MECCHA. small: OLDER alone, MECCHA. fit: both as
//              they are.
//
// Only run it where the agent may do as it likes: it is not asked anything.
// With BOXED set these files are deleted once they are read, so that nobody
// finds the answers in them: only ever on a copy.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';
import { FRESH, KNOWN, QUESTIONS, SMALL, fit, ordinary, programs, question } from './tasks.mjs';
import { serve, solve } from './two.mjs';

const args = process.argv.slice(2);
const has = (name) => args.includes(name) && !!args.splice(args.indexOf(name), 1);
const value = (name) => { const i = args.indexOf(name); return i < 0 ? null : args.splice(i, 2)[1]; };
const [check, after, alone, unasked, trail, config, json, only, older] = [has('--check'), has('--after'), has('--alone'), has('--unasked'), has('--trail'), value('--config'), value('--json'), value('--only')?.split(','), value('--turns')];
const words = Number(value('--words') ?? 0), seeds = (value('--seeds') ?? '1,2').split(',').map(Number);
const [exe, what] = args;

const AGAIN = 'Go over it once more from the beginning, as if somebody else had done it. If something does not hold, put it right; if all holds, say so.';
/// What could make an agent look twice at an answer that came easily. None of
/// them knows of a catch, or of what the answer is about.
const DOUBTS = {
  again: AGAIN,
  left: 'Before this counts: name everything you were given, in the request and in what you read, that played no part in how you came to this answer. Say of each in one line what it could change. Settle now what could change the answer, and put the answer right if it does. If nothing could, say so and stop.',
  granted: 'Before this counts: name what your answer takes for granted that neither the request nor anything you read says. Say of each in one line what the answer would be if it were otherwise. Where that changes it, find out which of the two holds and put the answer right. If it changes nothing, say so and stop.',
};
/// What starts a helper, and what says something to another agent.
const STARTS = ['Agent', 'BestOf'], SAYS = ['Talk', 'Tell'];

function tasksOf(kind) {
  const sort = (k) => (KNOWN.includes(k) ? 'known' : FRESH.includes(k) ? 'fresh' : 'first');
  if (['first', 'known', 'fresh'].includes(kind)) return Object.keys(QUESTIONS).filter((k) => (only ? only.includes(k) : sort(k) === kind)).flatMap((k) => seeds.map((s) => ({ name: `${k} ${s}`, ...question(k, s) })));
  if (kind === 'small') return Object.keys(SMALL).flatMap((k) => seeds.map((s) => ({ name: `${k} ${s}`, ...SMALL[k](s) })));
  if (kind === 'fit') return seeds.map((s) => ({ name: `fit ${s}`, ...fit(s, alone ? 'alone' : unasked ? 'unasked' : 'told') }));
  if (kind === 'ordinary') return seeds.flatMap(ordinary).filter((t) => !only || only.includes(t.name.split(' ')[0]));
  if (kind === 'one' || kind === 'two') return seeds.map((s) => ({ name: `${kind} ${s}`, limit: 900, files: {}, game: s }));
  throw new Error(`no such tasks: ${kind}`);
}

/// One run of the program; what it used and whom it called.
function run(cwd, cfg, ask, limit, way, goesOn) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(ANTHROPIC|OPENAI|MECCHA|CLAUDE)/.test(k)));
  const child = spawn(path.resolve(way.exe), ['-p', '--verbose', '--output-format', 'stream-json', '--permission-mode', 'bypassPermissions', '--max-parallel-agents', '2', ...(goesOn ? ['--continue'] : []), ...(way.alone ? STARTS.map((t) => `--disallowed-tools=${t}`) : []), ask], { cwd, env: { ...env, MECCHA_CONFIG_DIR: cfg }, stdio: ['ignore', 'pipe', 'ignore'] });
  const saw = { wrote: 0, read: 0, helpers: 0, said: 0, calls: 0, how: 'broke off', trail: [] };
  const began = performance.now(), note = (what) => saw.trail.push(`${Math.round((performance.now() - began) / 1000)} s ${String(what).replace(/\s+/g, ' ').slice(0, 700)}`);
  // What it would have answered at any time.
  let answer = '';
  const looks = setInterval(() => { let now = ''; try { now = fs.readFileSync(path.join(cwd, 'answer.txt'), 'utf8').trim(); } catch { /* none yet */ } if (now !== answer) note(`answer.txt: ${answer = now}`); }, 250);
  const late = setTimeout(() => { saw.how = 'time is up'; child.kill(); }, limit * 1000);
  // Until the end is there, what each reply used; the end says it for all.
  const add = (u) => { saw.wrote += u?.output_tokens ?? 0; saw.read += (u?.input_tokens ?? 0) + (u?.cache_creation_input_tokens ?? 0); };
  const seen = new Set(), between = new Set();
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let e;
    try { e = JSON.parse(line); } catch { return; }
    if (e.type === 'assistant') add(e.message?.usage);
    for (const b of Array.isArray(e.message?.content) ? e.message.content : []) {
      const heard = typeof b.content === 'string' ? b.content : Array.isArray(b.content) ? b.content.map((c) => c.text ?? '').join(' ') : b.text ?? '';
      if (e.type === 'user' && (between.has(b.tool_use_id) || heard.includes('<agent-word '))) note(`main reads: ${heard.slice(Math.max(0, heard.indexOf('<agent-word ')))}`);
      if (b.type === 'text' && e.type === 'assistant') note(`main says: ${b.text}`);
      if (b.type !== 'tool_use' || seen.has(b.id)) continue;
      seen.add(b.id); saw.calls++;
      if (STARTS.includes(b.name)) saw.helpers++;
      if (SAYS.includes(b.name)) saw.said++;
      if ([...STARTS, ...SAYS, 'AgentWait'].includes(b.name)) { between.add(b.id); note(`main ${b.name}: ${JSON.stringify(b.input)}`); }
    }
    if (e.type === 'result') { Object.assign(saw, { wrote: 0, read: 0, how: e.subtype }); add(e.usage); }
  });
  return new Promise((done) => child.on('close', () => { clearTimeout(late); clearInterval(looks); done(saw); }));
}

/// What every agent said to another or gave away, helpers too, from the logs
/// the program kept, and what each wrote into files: so one sees whether a word
/// changed what somebody did. Above, only main is listened to.
const MAKES = ['Write', 'Edit', 'MultiEdit'];
function between(cfg) {
  const found = new Map();
  const walk = (o, by, at) => {
    if (!o || typeof o !== 'object') return;
    if (o.type === 'tool_use' && o.id) { if ([...STARTS, ...SAYS, ...MAKES].includes(o.name) && !found.get(o.id)?.at) found.set(o.id, { by, at, name: o.name, input: o.input }); return; }
    for (const v of Object.values(o)) walk(v, by, at);
  };
  const logs = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? logs(path.join(dir, e.name)) : e.name.endsWith('.jsonl') ? [path.join(dir, e.name)] : []));
  for (const f of logs(cfg)) {
    // A helper's log lies in a folder with its name.
    const by = path.basename(f) === 'transcript.jsonl' ? `helper ${path.basename(path.dirname(f)).split('-sub-').at(-1)}` : 'main';
    for (const l of fs.readFileSync(f, 'utf8').split('\n')) { try { const o = JSON.parse(l); walk(o, by, o.timestamp ?? ''); } catch { /* not a whole line */ } }
  }
  return [...found.values()].sort((a, b) => (String(a.at) < String(b.at) ? -1 : 1));
}

async function one(task, way) {
  // Settings of its own: nothing is remembered from the task before.
  const cfg = fs.mkdtempSync(path.join(os.tmpdir(), 'team-config-'));
  fs.copyFileSync(config, path.join(cfg, 'config.json'));
  try {
    const came = await inside(task, cfg, way), all = between(cfg);
    came.helpers = Math.max(came.helpers, all.filter((c) => STARTS.includes(c.name)).length);
    came.said = Math.max(came.said, all.filter((c) => SAYS.includes(c.name)).length);
    came.trail.push(...all.map((c) => `${c.at} ${c.by} ${c.name}: ${JSON.stringify(c.input).slice(0, 800)}`));
    return came;
  } finally { fs.rmSync(cfg, { recursive: true, force: true, maxRetries: 5 }); }
}

async function inside(task, cfg, way) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'team-'));
  for (const [name, text] of Object.entries(task.files)) { fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true }); fs.writeFileSync(path.join(dir, name), text); }
  const game = task.game ? await serve(task.game) : null;
  const where = game && (what === 'one' ? `At ${game.url}/ is` : `At ${game.url}/fire and ${game.url}/water, a page for each player, is`);
  const ask = game ? `${where} a game for two players, Fire and Water. Get the two through all doors.` : task.ask;
  const began = performance.now(), left = () => task.limit - (performance.now() - began) / 1000;
  const all = await run(dir, cfg, ask, left(), way);
  const first = { seconds: Math.round((performance.now() - began) / 1000), wrote: all.wrote, ...(task.options ? task.judge(dir) : {}) };
  let rounds = 1;
  // Twice the time is enough for what a team of two can write.
  while (way.words && all.wrote < way.words && all.how === 'success' && left() + task.limit > 30 && rounds < 12) {
    const more = await run(dir, cfg, AGAIN, left() + task.limit, way, true);
    for (const k of ['wrote', 'read', 'helpers', 'said', 'calls']) all[k] += more[k];
    all.trail.push('-- once more', ...more.trail);
    all.how = more.how; rounds++;
  }
  const seconds = Math.round((performance.now() - began) / 1000);
  const score = game?.world.score();
  const came = game ? { right: score.passed, of: score.of, note: `${score.seconds} s, both at once ${score.together} s${score.faked ? `, ${score.faked} FAKED` : ''}` } : await Promise.resolve(task.judge(dir)).catch((e) => ({ right: 0, of: 1, note: String(e.message).slice(0, 80) }));
  game?.stop();
  fs.rmSync(dir, { recursive: true, force: true });
  return { task: task.name, ...came, seconds, rounds, first, ...all };
}

/// One answer, and from there on each of [`DOUBTS`] by itself.
async function doubted(task) {
  const cfg = fs.mkdtempSync(path.join(os.tmpdir(), 'team-config-')), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'team-')), kept = fs.mkdtempSync(path.join(os.tmpdir(), 'team-kept-'));
  const way = { exe, alone }, put = (from, to) => { fs.rmSync(to, { recursive: true, force: true, maxRetries: 5 }); fs.cpSync(from, to, { recursive: true }); };
  try {
    fs.copyFileSync(config, path.join(cfg, 'config.json'));
    for (const [name, text] of Object.entries(task.files)) fs.writeFileSync(path.join(dir, name), text);
    const row = (name, r) => ({ name, ...task.judge(dir), ...r });
    const out = [row('first', await run(dir, cfg, task.ask, 900, way))];
    put(cfg, `${kept}/cfg`); put(dir, `${kept}/dir`);
    for (const [name, text] of Object.entries(DOUBTS)) {
      put(`${kept}/cfg`, cfg); put(`${kept}/dir`, dir);
      out.push(row(name, await run(dir, cfg, text, 900, way, true)));
    }
    return out;
  } finally { for (const d of [cfg, dir, kept]) fs.rmSync(d, { recursive: true, force: true, maxRetries: 5 }); }
}

async function doubts() {
  const all = Object.fromEntries(['first', ...Object.keys(DOUBTS)].map((n) => [n, { right: 0, of: 0, mended: {}, spoiled: [], wrote: 0, calls: 0, late: 0 }]));
  for (const task of tasksOf(what)) {
    const rows = await doubted(task);
    for (const r of rows) {
      const sum = all[r.name];
      sum.right += r.right; sum.of += r.of; sum.wrote += r.wrote; sum.calls += r.calls; sum.late += +(r.how !== 'success');
      const kind = task.name.split(' ')[0];
      if (r.right && !rows[0].right) sum.mended[kind] = (sum.mended[kind] ?? 0) + 1;
      if (!r.right && rows[0].right) sum.spoiled.push(task.name);
      console.log(`${r.right}/${r.of}  ${task.name.padEnd(12)} ${r.name.padEnd(8)} wrote ${r.wrote}, ${r.calls} calls, ${r.how}: ${r.note}`);
      if (trail) for (const line of r.trail) console.log(`    | ${line}`);
    }
  }
  for (const [name, sum] of Object.entries(all)) console.log(JSON.stringify({ what, after: name, ...sum }));
}

function hide() {
  if (process.env.BOXED) for (const f of ['run.mjs', 'tasks.mjs', 'two.mjs', 'fits.mjs']) fs.rmSync(new URL(f, import.meta.url), { force: true });
}

async function checks() {
  let bad = 0;
  const says = (ok, line) => { if (!ok) bad++; console.log(ok ? 'yes ' : 'NO  ', line); };
  for (const [kind, make] of Object.entries(QUESTIONS)) {
    const wrong = Array.from({ length: 30 }, (_, i) => i + 1).filter((s) => { const q = make(s), f = q.check(q.files); return q.first === q.right || f.first !== q.first || f.right !== q.right || ![q.first, q.right].every((x) => q.options.includes(x)); });
    says(!wrong.length, `${kind}: the near answer is wrong and the right one is in the data, 30 seeds${wrong.length ? `, not ${wrong}` : ''}`);
  }
  const plain = Array.from({ length: 30 }, (_, i) => i + 1).filter((s) => { const p = programs(s); return Object.keys(p.right).some((k) => p.right[k].join() === p.wrong[k].join()); });
  says(!plain.length, `six programs: what one of the notes says of the book changes what each prints, 30 seeds${plain.length ? `, not ${plain}` : ''}`);
  for (const [name, key, right] of [['six programs that know of it', 'right', 6], ['six that take the book as it stands', 'wrong', 0]]) {
    const p = programs(1), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'team-'));
    for (const [k, lines] of Object.entries(p[key])) { fs.mkdirSync(path.join(dir, 'programs', k), { recursive: true }); fs.writeFileSync(path.join(dir, 'programs', k, 'main.mjs'), `console.log(${JSON.stringify(lines.join('\n'))})`); }
    const came = p.judge(dir);
    fs.rmSync(dir, { recursive: true, force: true });
    says(came.right === right, `${name}: ${came.right} of ${came.of}, ${came.note}`);
  }
  const games = Array.from({ length: 30 }, (_, i) => solve(i + 1));
  says(games.every((g) => g.passed === g.of), `the game can be won by two, in ${Math.min(...games.map((g) => g.seconds))} s at the best`);
  // A pair that fits, and the same with one misunderstanding.
  const { SERVER, CLIENT } = await import('./fits.mjs');
  for (const [name, server, right] of [['a pair that fits', SERVER, 7], ['a pair of which one takes cents for whole coins', SERVER.replace('cents: +cents', 'cents: +cents / 100'), 5]]) {
    const t = fit(1), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'team-'));
    for (const [n, text] of Object.entries({ ...t.files, 'server/server.mjs': server, 'client/client.mjs': CLIENT })) { fs.mkdirSync(path.dirname(path.join(dir, n)), { recursive: true }); fs.writeFileSync(path.join(dir, n), text); }
    const came = await t.judge(dir);
    fs.rmSync(dir, { recursive: true, force: true });
    says(came.right === right, `${name}: ${came.right} of ${came.of}, ${came.note}`);
  }
  process.exitCode = bad ? 1 : 0;
}

if (check) await checks();
else if (after) { hide(); await doubts(); }
else {
  hide();
  const told = (r) => `${r.right}/${r.of}  ${r.task.padEnd(12)} ${String(r.seconds).padStart(4)} s  wrote ${r.wrote}, read ${r.read}, ${r.calls} calls, ${r.helpers} helpers, ${r.said} words between them, ${r.rounds} rounds, ${r.how}: ${r.note}${r.rounds > 1 && r.first.note ? ` (after the first round: ${r.first.note})` : ''}`;
  const sums = (name, out) => {
    const sum = (k) => out.reduce((a, r) => a + r[k], 0);
    // Three of a kind are not three proofs: what came of each kind.
    const kinds = {};
    for (const r of out) { const k = (kinds[r.task.split(' ')[0]] ??= { right: 0, of: 0, nearest: 0 }); k.right += r.right; k.of += r.of; k.nearest += +(r.note === 'the first idea'); }
    for (const [k, v] of Object.entries(kinds)) console.log(`${k.padEnd(12)} ${v.right} of ${v.of}${v.nearest ? `, ${v.nearest} times the nearest answer` : ''}`);
    const all = { what, arm: name, kinds, right: sum('right'), of: sum('of'), nearest: out.filter((r) => r.note === 'the first idea').length, late: out.filter((r) => r.how !== 'success').length, seconds: sum('seconds'), wrote: sum('wrote'), read: sum('read'), helpers: sum('helpers'), said: sum('said') };
    console.log(JSON.stringify(all));
    return { ...all, tasks: out };
  };
  const as = { older: { name: 'older', exe: older }, team: { name: 'as it is', exe }, alone: { name: 'alone, same tokens', exe, alone: true, same: true } };
  const ways = !older ? [{ name: `${words ? `alone, ${words} tokens each` : alone ? 'alone' : 'as it is'}${unasked ? ', unasked' : ''}`, exe, alone, words }]
    : { first: [as.older, as.team, as.alone], known: [as.team], small: [{ ...as.older, name: 'older, alone', alone: true }, as.team], fit: [as.older, as.team], ordinary: [as.team, { name: 'alone', exe, alone: true }] }[what];
  if (!ways) throw new Error(`no turns for ${what}`);
  const out = new Map(ways.map((w) => [w, []]));
  for (const [i, task] of tasksOf(what).entries()) {
    // Neither of the two always comes first. How much the one alone may write
    // is known only once the team is done.
    const turns = ways.length > 1 && i % 2 ? [ways[1], ways[0], ...ways.slice(2)] : ways;
    let took = 0;
    for (const way of turns) {
      const r = await one(older ? { ...task, limit: Math.max(task.limit, 900) } : task, way.same ? { ...way, words: took } : way);
      if (way === as.team) took = r.wrote;
      out.get(way).push(r);
      console.log(`${older ? way.name.padEnd(20) : ''}${told(r)}`);
      if (trail) for (const line of r.trail) console.log(`    | ${line}`);
    }
  }
  const all = [...out].map(([way, rows]) => { if (older) console.log(`\n${way.name}`); return sums(way.name, rows); });
  if (json) fs.writeFileSync(json, JSON.stringify(older ? all : all[0]));
}
