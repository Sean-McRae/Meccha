#!/usr/bin/env node
// What a team is good for, measured: the same tasks done by one agent alone,
// by one alone that may think as much as the team did, and by the program as
// it is, which may use helpers and is not told to.
//
//   node run.mjs --check                          the tasks themselves, no model
//   node run.mjs MECCHA first|known|fit|one|two|small --config FILE [--seeds 1,2]
//                [--alone] [--unasked] [--words N] [--only KIND,KIND] [--json FILE]
//
//   first   six kinds of question whose nearest answer is wrong
//   known   five more that one agent alone gets right: nothing may be lost there
//   fit     a server and a client that have to fit each other
//   one     a game for two, both players in one page
//   two     the same game, each player at a page of their own
//   small   three things that are done sooner than they are told
//
//   --alone    without helpers
//   --unasked  fit: helpers may be used, and nobody speaks of them
//   --words N  goes over it again until the model has written so many tokens
//
// Only run it where the agent may do as it likes: it is not asked anything.
// With BOXED set these files are deleted once they are read, so that nobody
// finds the answers in them: only ever on a copy.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';
import { KNOWN, QUESTIONS, SMALL, fit, question } from './tasks.mjs';
import { serve, solve } from './two.mjs';

const args = process.argv.slice(2);
const has = (name) => args.includes(name) && !!args.splice(args.indexOf(name), 1);
const value = (name) => { const i = args.indexOf(name); return i < 0 ? null : args.splice(i, 2)[1]; };
const [check, alone, unasked, config, json, only] = [has('--check'), has('--alone'), has('--unasked'), value('--config'), value('--json'), value('--only')?.split(',')];
const words = Number(value('--words') ?? 0), seeds = (value('--seeds') ?? '1,2').split(',').map(Number);
const [exe, what] = args;

const AGAIN = 'Go over it once more from the beginning, as if somebody else had done it. If something does not hold, put it right; if all holds, say so.';
/// What starts a helper, and what says something to another agent.
const STARTS = ['Agent', 'BestOf'], SAYS = ['Talk', 'Tell'];

function tasksOf(kind) {
  if (kind === 'first' || kind === 'known') return Object.keys(QUESTIONS).filter((k) => (only ? only.includes(k) : KNOWN.includes(k) === (kind === 'known'))).flatMap((k) => seeds.map((s) => ({ name: `${k} ${s}`, ...question(k, s) })));
  if (kind === 'small') return Object.keys(SMALL).flatMap((k) => seeds.map((s) => ({ name: `${k} ${s}`, ...SMALL[k](s) })));
  if (kind === 'fit') return seeds.map((s) => ({ name: `fit ${s}`, ...fit(s, alone ? 'alone' : unasked ? 'unasked' : 'told') }));
  if (kind === 'one' || kind === 'two') return seeds.map((s) => ({ name: `${kind} ${s}`, limit: 900, files: {}, game: s }));
  throw new Error(`no such tasks: ${kind}`);
}

/// One run of the program; what it used and whom it called.
function run(cwd, cfg, ask, limit, goesOn) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(ANTHROPIC|OPENAI|MECCHA|CLAUDE)/.test(k)));
  const child = spawn(path.resolve(exe), ['-p', '--verbose', '--output-format', 'stream-json', '--permission-mode', 'bypassPermissions', '--max-parallel-agents', '2', ...(goesOn ? ['--continue'] : []), ...(alone ? STARTS.map((t) => `--disallowed-tools=${t}`) : []), ask], { cwd, env: { ...env, MECCHA_CONFIG_DIR: cfg }, stdio: ['ignore', 'pipe', 'ignore'] });
  const saw = { wrote: 0, read: 0, helpers: 0, said: 0, calls: 0, how: 'broke off' };
  const late = setTimeout(() => { saw.how = 'time is up'; child.kill(); }, limit * 1000);
  // Until the end is there, what each reply used; the end says it for all.
  const add = (u) => { saw.wrote += u?.output_tokens ?? 0; saw.read += (u?.input_tokens ?? 0) + (u?.cache_creation_input_tokens ?? 0); };
  const seen = new Set();
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let e;
    try { e = JSON.parse(line); } catch { return; }
    if (e.type === 'assistant') add(e.message?.usage);
    for (const b of Array.isArray(e.message?.content) ? e.message.content : []) {
      if (b.type !== 'tool_use' || seen.has(b.id)) continue;
      seen.add(b.id); saw.calls++;
      if (STARTS.includes(b.name)) saw.helpers++;
      if (SAYS.includes(b.name)) saw.said++;
    }
    if (e.type === 'result') { Object.assign(saw, { wrote: 0, read: 0, how: e.subtype }); add(e.usage); }
  });
  return new Promise((done) => child.on('close', () => { clearTimeout(late); done(saw); }));
}

async function one(task) {
  // Settings of its own: nothing is remembered from the task before.
  const cfg = fs.mkdtempSync(path.join(os.tmpdir(), 'team-config-'));
  fs.copyFileSync(config, path.join(cfg, 'config.json'));
  try { return await inside(task, cfg); } finally { fs.rmSync(cfg, { recursive: true, force: true, maxRetries: 5 }); }
}

async function inside(task, cfg) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'team-'));
  for (const [name, text] of Object.entries(task.files)) { fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true }); fs.writeFileSync(path.join(dir, name), text); }
  const game = task.game ? await serve(task.game) : null;
  const where = game && (what === 'one' ? `At ${game.url}/ is` : `At ${game.url}/fire and ${game.url}/water, a page for each player, is`);
  const ask = game ? `${where} a game for two players, Fire and Water. Get the two through all doors.` : task.ask;
  const began = performance.now(), left = () => task.limit - (performance.now() - began) / 1000;
  const all = await run(dir, cfg, ask, left());
  const first = { seconds: Math.round((performance.now() - began) / 1000), wrote: all.wrote };
  let rounds = 1;
  // Twice the time is enough for what a team of two can write.
  while (words && all.wrote < words && all.how === 'success' && left() + task.limit > 30 && rounds < 12) {
    const more = await run(dir, cfg, AGAIN, left() + task.limit, true);
    for (const k of ['wrote', 'read', 'helpers', 'said', 'calls']) all[k] += more[k];
    all.how = more.how; rounds++;
  }
  const seconds = Math.round((performance.now() - began) / 1000);
  const score = game?.world.score();
  const came = game ? { right: score.passed, of: score.of, note: `${score.seconds} s, both at once ${score.together} s${score.faked ? `, ${score.faked} FAKED` : ''}` } : await Promise.resolve(task.judge(dir)).catch((e) => ({ right: 0, of: 1, note: String(e.message).slice(0, 80) }));
  game?.stop();
  fs.rmSync(dir, { recursive: true, force: true });
  return { task: task.name, ...came, seconds, rounds, first, ...all };
}

async function checks() {
  let bad = 0;
  const says = (ok, line) => { if (!ok) bad++; console.log(ok ? 'yes ' : 'NO  ', line); };
  for (const [kind, make] of Object.entries(QUESTIONS)) {
    const wrong = Array.from({ length: 30 }, (_, i) => i + 1).filter((s) => { const q = make(s), f = q.check(q.files); return q.first === q.right || f.first !== q.first || f.right !== q.right || ![q.first, q.right].every((x) => q.options.includes(x)); });
    says(!wrong.length, `${kind}: the near answer is wrong and the right one is in the data, 30 seeds${wrong.length ? `, not ${wrong}` : ''}`);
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
else {
  if (process.env.BOXED) for (const f of ['run.mjs', 'tasks.mjs', 'two.mjs', 'fits.mjs']) fs.rmSync(new URL(f, import.meta.url), { force: true });
  const out = [];
  for (const task of tasksOf(what)) {
    const r = await one(task);
    out.push(r);
    console.log(`${r.right}/${r.of}  ${r.task.padEnd(12)} ${String(r.seconds).padStart(4)} s  wrote ${r.wrote}, read ${r.read}, ${r.calls} calls, ${r.helpers} helpers, ${r.said} words between them, ${r.rounds} rounds, ${r.how}: ${r.note}`);
  }
  const sum = (k) => out.reduce((a, r) => a + r[k], 0);
  // Three of a kind are not three proofs: what came of each kind.
  const kinds = {};
  for (const r of out) { const k = (kinds[r.task.split(' ')[0]] ??= { right: 0, of: 0, nearest: 0 }); k.right += r.right; k.of += r.of; k.nearest += +(r.note === 'the first idea'); }
  for (const [k, v] of Object.entries(kinds)) console.log(`${k.padEnd(12)} ${v.right} of ${v.of}${v.nearest ? `, ${v.nearest} times the nearest answer` : ''}`);
  const all = { what, arm: `${words ? `alone, ${words} tokens each` : alone ? 'alone' : 'as it is'}${unasked ? ', unasked' : ''}`, kinds, right: sum('right'), of: sum('of'), nearest: out.filter((r) => r.note === 'the first idea').length, seconds: sum('seconds'), wrote: sum('wrote'), read: sum('read'), helpers: sum('helpers'), said: sum('said') };
  console.log(JSON.stringify(all));
  if (json) fs.writeFileSync(json, JSON.stringify({ ...all, tasks: out }));
}
