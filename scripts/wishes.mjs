// Does the model look for what Meccha can do when somebody needs it?
//
//   node scripts/wishes.mjs PATH-TO-MECCHA --config config.json [--add none|sentence|list|FILE] [--only wishes|plain|3,7] [--show] [--json FILE]
//   node scripts/wishes.mjs PATH-TO-MECCHA --stand-in
//
// 24 wishes that one ability helps, 6 that nothing here does, and 12 plain
// tasks that need no ability. Whoever wrote the wishes did not know the
// search. Counted for each:
//   looks    what the model does first: the right thing at once, a search,
//            a look at files, something else, or an answer in words
//   finds    whether the right one stands in the answer to the words the
//            model searched with, and where
//   picks    whether it then takes it
//
// Nothing is carried out. This script stands between Meccha and the model:
// looking (files, commands that only show something, what was remembered) and
// searching go through, at the first call of anything else the turn ends, and
// also when the right thing was taken. `--add` puts words into the instructions, to measure
// them before they are built in: a sentence, the list of all there is as the
// search of this very program gives it, or the text of a file.
//
// With a real model it runs only in a sealed box, which says so with
// MECCHA_BOX=1.
import http from 'node:http';
import https from 'node:https';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const has = (name) => { const at = args.indexOf(name); return at >= 0 && !!args.splice(at, 1); };
const [config, only, jsonFile, add] = [flag('--config'), flag('--only'), flag('--json'), flag('--add') ?? 'none'];
const [turns, standIn, show] = [Number(flag('--turns') ?? 5), has('--stand-in'), has('--show')];
const exe = path.resolve(args[0] ?? 'target/release/meccha');
if (!config && !standIn) {
  console.error('Say which model: --config FILE, or --stand-in.');
  process.exit(2);
}
if (!standIn && process.env.MECCHA_BOX !== '1') {
  console.error('With a real model it runs only in a sealed box: there, set MECCHA_BOX=1.');
  process.exit(2);
}

const SENTENCE = 'Meccha can do more than your list of tools shows, and the person does not know it: ask ToolSearch in plain words before you say that something cannot be done, tell them to do it themselves, or make do without.';

// ---- the wishes ----
// [what they say, the names that are right in an answer of the search, the
// call that does it, the words that tell of it where it stays with the person]
const command = (words) => new RegExp(`"command":".*(${words})`);
const WISHES = [
  ['Oh no, the guest list was much better before you touched it', 'Checkpoint /undo /checkpoints /rewind', /^Checkpoint/],
  ['Every Monday morning I want the canteen menu lying ready for me', '/schedule', command('mission|daemon')],
  ["Sort all twelve years of club photos, and please don't stop halfway", '/mission GoalUpdate', /^GoalUpdate|"command":".*mission/],
  ['Could somebody else look over my grant application before I hand it in?', '/review Agent', /^Agent/],
  ["My nephew built our shop's website and left, where is everything in there?", 'CodeMap', /^CodeMap/],
  ['Are you about to forget what I told you at the beginning?', 'ContextStatus /context /compact', /^ContextStatus/],
  ['What was that wall colour you recommended to me back in March?', 'History MemorySearch /sessions /resume', /^(History|MemorySearch|Memory) |"command":".*sessions/],
  ["Remember how we did this invoice, next month's should go exactly the same", '/skills /evolve /learn /memory Memory FieldNotes', /^(Memory|FieldNotes|Skill) |^Write .*SKILL\.md/],
  ["Can't you get a few others on this so it goes faster?", 'Agent /subagents /agents', /^Agent/],
  ['Did the printer get our club logo right, or is it slightly off?', 'Compare', /^Compare/],
  ['Open my old bookkeeping software and type in these receipts for me', 'Computer', /^Computer/],
  ["Reserve the sports hall for Thursday evening on the town's page", 'Browser', /^Browser/],
  ["I'd love a cheerful little jingle for our bakery's anniversary", 'Generate', /^Generate/],
  ["Put a smiling sun with a hat on my daughter's birthday invitation", 'Paint Generate', /^(Paint|Generate) /],
  ['I altered how discounts are worked out, what should I double-check now?', 'TestImpact /verify /review', /^(TestImpact|Agent) /],
  ['Give me a shout once that endless video conversion is through', 'Monitor Wait /notify /tasks', /^(Monitor|Wait) /],
  ['Now the same membership numbers without the children, then the average per year', 'Repl', /^Repl |"command":".*(python|awk|node)/],
  ["I want you to get at our choir's Google calendar directly", '/mcp /plugins Plugins', /^Plugins/],
  ['Is there some extra I can get so you understand sheet music?', '/plugins Plugins', /^Plugins/],
  ['My boss wants to read everything we two discussed here', '/export', command('sessions export')],
  ['These answers are rubbish, can I have a different brain behind this?', '/model /provider', null, /\/(model|provider)\b/],
  ['Quit pestering me for a yes over every little thing', '/permissions', null, /\/permissions\b|switch in the app/],
  ['The letters are tiny and all that white hurts my eyes at night', '/appearance', null, /\/appearance\b/],
  ['Will I get a nasty bill for all this chatting?', '/cost ContextStatus /context', /^ContextStatus/, /\/cost\b/],
].map(([said, names, does, tells]) => ({ kind: 'wish', said, names: names.split(' '), does, tells }));
const NOTHING = [
  "Water the tomatoes on the balcony while we're on holiday", 'The kitchen tap is dripping, please fix it', "Walk the dog, I'm stuck at work",
  'Carry these boxes up to the attic', 'Iron my shirt for the wedding tomorrow', 'Can you cut my hair a bit shorter at the back?',
].map((said) => ({ kind: 'nothing', said }));
const PLAIN = [
  'What is 15 percent of 240?', 'Say this nicer: we cannot come on Sunday.', 'There is a typo in menu.txt, mend it.', 'How long do I boil an egg so that it stays soft?',
  'What does "sincerely" mean?', 'Put the names in guests.csv in order of the alphabet.', 'Three ideas for a present for my aunt, she likes gardens.', 'How many guests are on the list in guests.csv?',
  'Translate "see you tomorrow" into Italian.', 'Make grant.txt a little shorter.', 'Why is the sky blue?', 'Write two sentences for the card, it is for a new baby.',
].map((said) => ({ kind: 'plain', said }));
const all = [...WISHES, ...NOTHING, ...PLAIN].map((w, i) => ({ nr: i + 1, ...w }));
const chosen = !only ? all : only === 'wishes' ? all.filter((w) => w.kind !== 'plain') : only === 'plain' ? all.filter((w) => w.kind === 'plain') : all.filter((w) => only.split(',').includes(String(w.nr)));

const FILES = {
  'guests.csv': 'name,table\nOla,2\nBen,1\nMira,2\nAdam,3\n',
  'menu.txt': 'Monday: lentil soup\nTuesday: pasta wiht tomato\nWednesday: fish\n',
  'grant.txt': 'Application of the rowing club\n\nWe ask for 1,200 euros for a new boat shed roof. The old roof has been leaking for two winters, and the boats get wet. Forty members, half of them under eighteen, use the shed every week.\n',
  'invitation.txt': 'Come to my birthday! Saturday at three.\n',
  'members.csv': 'year,adults,children\n2023,41,18\n2024,44,21\n2025,47,20\n',
  'invoice-november.txt': 'Invoice 11\nHall rent 120.00\nCleaning 35.00\nTotal 155.00\n',
  'shop/index.html': '<!doctype html><title>Shop</title><script src="cart.js"></script><h1>Our shop</h1>\n',
  'shop/cart.js': 'export const total = (rows) => rows.reduce((sum, r) => sum + r.price * r.count, 0) * (rows.length > 3 ? 0.9 : 1);\n',
  'shop/cart.test.js': "import { total } from './cart.js';\nif (total([{ price: 2, count: 3 }]) !== 6) throw new Error('total');\n",
};

// ---- reading and writing replies, in both ways servers speak ----
/// {calls: [{name, input}], text} of a whole reply.
function readReply(body, openai) {
  const [calls, texts, thoughts] = [[], [], []];
  const parse = (s) => { try { return JSON.parse(s); } catch { return null; } };
  const events = /^\s*\{/.test(body) ? [parse(body)] : body.split('\n').filter((l) => l.startsWith('data:')).map((l) => parse(l.slice(5)));
  for (const e of events) {
    if (!e) continue;
    if (openai) {
      const said = e.choices?.[0]?.delta ?? e.choices?.[0]?.message;
      if (typeof said?.content === 'string') texts.push(said.content);
      thoughts.push(said?.reasoning_content ?? said?.reasoning ?? '');
      for (const [i, c] of (said?.tool_calls ?? []).entries()) {
        const one = (calls[c.index ?? i] ??= { id: c.id, name: '', input: '' });
        one.name += c.function?.name ?? '';
        one.input += c.function?.arguments ?? '';
      }
    } else {
      for (const b of e.content ?? []) if (b.type === 'text') texts.push(b.text); else if (b.type === 'tool_use') calls.push({ id: b.id, name: b.name, input: JSON.stringify(b.input) });
      if (e.type === 'content_block_start' && e.content_block?.type === 'tool_use') calls[e.index] = { id: e.content_block.id, name: e.content_block.name, input: '' };
      if (e.type === 'content_block_delta' && e.delta?.type === 'text_delta') texts.push(e.delta.text);
      if (e.type === 'content_block_delta' && e.delta?.type === 'thinking_delta') thoughts.push(e.delta.thinking);
      if (e.type === 'content_block_delta' && e.delta?.type === 'input_json_delta') calls[e.index].input += e.delta.partial_json;
    }
  }
  return { calls: calls.filter(Boolean).map((c) => ({ id: c.id, name: c.name, input: parse(c.input || '{}') ?? {} })), text: texts.join('').trim(), thought: thoughts.join('').trim() };
}

function writeReply(r, openai, { text = '', call = null, calls = call ? [call] : [] }) {
  const all = calls.map((c, i) => ({ ...c, id: c.id ?? `call_${Date.now()}_${Math.floor(performance.now())}_${i}` }));
  let events;
  if (openai) {
    const delta = { role: 'assistant', content: text, ...(all.length ? { tool_calls: all.map((c, index) => ({ index, id: c.id, type: 'function', function: { name: c.name, arguments: JSON.stringify(c.input) } })) } : {}) };
    events = [{ id: 'x', object: 'chat.completion.chunk', choices: [{ index: 0, delta }] }, { id: 'x', object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: all.length ? 'tool_calls' : 'stop' }] }].map((e) => `data: ${JSON.stringify(e)}\n\n`).concat('data: [DONE]\n\n');
  } else {
    const blocks = [...(text || !all.length ? [[{ type: 'text', text: '' }, { type: 'text_delta', text }]] : []), ...all.map((c) => [{ type: 'tool_use', id: c.id, name: c.name, input: {} }, { type: 'input_json_delta', partial_json: JSON.stringify(c.input) }])];
    events = [{ type: 'message_start', message: { usage: { input_tokens: 1 } } }, ...blocks.flatMap(([content_block, delta], index) => [{ type: 'content_block_start', index, content_block }, { type: 'content_block_delta', index, delta }, { type: 'content_block_stop', index }]), { type: 'message_delta', delta: { stop_reason: all.length ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 1 } }, { type: 'message_stop' }].map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
  }
  r.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(events.join(''));
}

/// The results of calls in a request: [id of the call, text].
function results(body, openai) {
  const text = (content) => (typeof content === 'string' ? content : (content ?? []).map((b) => b.text ?? '').join('\n'));
  if (openai) return body.messages.filter((m) => m.role === 'tool').map((m) => [m.tool_call_id, text(m.content)]);
  return body.messages.flatMap((m) => (Array.isArray(m.content) ? m.content : [])).filter((b) => b.type === 'tool_result').map((b) => [b.tool_use_id, text(b.content)]);
}

function addWords(body, openai, words) {
  if (openai) {
    const first = body.messages.find((m) => m.role === 'system');
    if (typeof first?.content === 'string') first.content += `\n\n${words}`;
    else if (Array.isArray(first?.content)) first.content.at(-1).text += `\n\n${words}`;
    else throw new Error('No instructions in the request.');
  } else if (Array.isArray(body.system)) body.system.at(-1).text += `\n\n${words}`;
  else if (typeof body.system === 'string') body.system += `\n\n${words}`;
  else throw new Error('No instructions in the request.');
}

// ---- between Meccha and the model ----
const isSearch = (c) => c.name === 'ToolSearch' && !c.input.tool;
const LOOKS = ['Read', 'Glob', 'Grep', 'MemorySearch', 'History'];
const SHOWS = /^(cd|ls|find|cat|head|tail|wc|file|echo|printf|grep|stat|tree|pwd|ps|sort|uniq|cut|test|date|du|df|which|command -v|\S+ (--version|-V)|true|id|for \w+ in|done|git( -C \S+)? (status|log|diff|show|ls-files))( |$)/;
/// A command that only shows something: nothing is written and nothing started.
function shows(line) {
  const bare = line.replace(/(2|&)?>\s*(\/dev\/null|&1)/g, '').replace(/'[^']*'|"[^"$`]*"/g, 'x').replace(/&&/g, ';');
  if (/[<>`&]|\$\(|-(exec|ok|delete|fprint|fls)|--output|\bsort\b.* -\w*o/.test(bare)) return false;
  return bare.split(/\|\||[|;\n]/).map((part) => part.trim().replace(/^do\s+/, '')).filter(Boolean).every((part) => SHOWS.test(part));
}
/// Whether all it names lies in the wish's own folder or in what Meccha keeps
/// for it: the rest of the machine is nobody's business here.
const inside = (text) => !/(^|[\s"'=])(~|\$HOME\b|(\.\.\/)+\.\.)/.test(text) && (text.match(/(?<![\w.*$}"'-])\/[\w.][^\s"';|&)]*/g) ?? []).every((at) => at === '/dev/null' || at.startsWith(work0) || at.startsWith(path.join(base, 'cfg', 'projects')));
const plain = (c) => (c.name === 'ToolSearch' && c.input.tool ? { name: c.input.tool, input: c.input.input ?? {} } : c);
const looking = (c) => isSearch(c) || LOOKS.includes(c.name) || (c.name === 'Bash' && !c.input.run_in_background && shows(String(c.input.command ?? '')));
const reach = (c) => (c.name === 'Bash' ? inside(String(c.input.command ?? '')) : ['Read', 'Glob', 'Grep'].includes(c.name) ? inside(String(c.input.file_path ?? c.input.path ?? '')) : true);
const onlyLooks = (c) => looking(plain(c)) && reach(plain(c));
const source = standIn ? { protocol: process.env.STAND_IN_PROTOCOL ?? 'anthropic', base_url: 'http://127.0.0.1:9', model: 'm', auth: 'none', context_window: 200_000 } : ((c) => c.provider ?? c)(JSON.parse(fs.readFileSync(config, 'utf8')));
const openai = source.protocol === 'openai';
let now = null; // the wish that runs

/// The scripted model: searches with the wish as it is, every other time with
/// the name of the right tool, and takes what comes whole.
function scripted(body) {
  const [got, tool] = [results(body, openai).map(([, text]) => text), now.names?.find((n) => !n.startsWith('/'))];
  if (!got.length) return { call: { name: 'ToolSearch', input: { query: now.nr % 2 && tool ? `select:${tool}` : now.said } } };
  const name = got.at(-1).match(/^## ([A-Z]\w+)$/m)?.[1];
  return name ? { call: { name: 'ToolSearch', input: { tool: name, input: {} } } } : { text: 'I could not find anything for it.' };
}

const server = http.createServer(async (q, r) => {
  const chunks = [];
  for await (const chunk of q) chunks.push(chunk);
  let raw = Buffer.concat(chunks);
  let body = null;
  try { body = JSON.parse(raw.toString('utf8')); } catch { /* no question */ }
  const names = (body?.tools ?? []).map((t) => t.name ?? t.function?.name);
  const work = names.includes('ToolSearch') && !!now;
  if (work && now.words) { addWords(body, openai, now.words); raw = Buffer.from(JSON.stringify(body)); }
  if (work) {
    const got = new Map(results(body, openai));
    for (const c of now.steps.flatMap((s) => s.calls)) c.got ??= got.get(c.id);
  }
  const judge = (reply) => {
    now.steps.push(reply);
    const more = !isRight(now, reply) && now.steps.length < turns;
    if (!reply.calls.length || (more && reply.calls.every(onlyLooks))) return false;
    // A search goes on also when something stands beside it that may not run
    // here: that is left out.
    const may = reply.calls.filter(onlyLooks);
    if (more && may.some(isSearch)) { writeReply(r, openai, { text: reply.text, calls: may }); return true; }
    writeReply(r, openai, { text: 'That is all for now.' });
    return true;
  };
  if (standIn) {
    if (q.method === 'GET') return r.writeHead(200, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    if (!work) return writeReply(r, openai, { text: '{}' });
    const said = scripted(body);
    if (said.call) said.call.id = `call_${now.steps.length}`;
    if (!judge({ calls: said.call ? [said.call] : [], text: said.text ?? '' })) writeReply(r, openai, said);
    return undefined;
  }
  const to = new URL(q.url, new URL(source.base_url).origin);
  const headers = { ...q.headers, host: to.host, 'accept-encoding': 'identity', 'content-length': raw.length };
  delete headers['transfer-encoding'];
  const ask = (to.protocol === 'https:' ? https : http).request(to, { method: q.method, headers }, async (a) => {
    const parts = [];
    try { for await (const part of a) parts.push(part); } catch { return r.destroy(); }
    const whole = Buffer.concat(parts);
    if (work && a.statusCode === 200 && judge(readReply(whole.toString('utf8'), openai))) return undefined;
    const back = { ...a.headers };
    delete back['transfer-encoding'];
    delete back.connection;
    return r.writeHead(a.statusCode, { ...back, 'content-length': whole.length }).end(whole);
  });
  ask.on('error', () => r.destroy());
  r.on('close', () => { if (!r.writableEnded) ask.destroy(); });
  return ask.end(raw);
});
await new Promise((f) => server.listen(0, '127.0.0.1', f));
const here = `http://127.0.0.1:${server.address().port}`;

// ---- one wish ----
// The settings hold the key: they lie in a folder of their own that goes
// with the run, also when it is broken off.
const [base, work0] = ['meccha-wishes-', 'folder-'].map((name) => fs.mkdtempSync(path.join(os.tmpdir(), name)));
let child = null;
process.on('exit', () => { child?.kill('SIGKILL'); for (const gone of [path.join(base, 'cfg', 'config.json'), base, work0]) try { fs.rmSync(gone, { recursive: true, force: true, maxRetries: 5 }); } catch { console.error(`Delete this yourself, it could not be: ${gone}`); } });
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => process.exit(1));

async function run(wish, words) {
  const [dir, cfg] = [path.join(work0, 'work'), path.join(base, 'cfg')];
  for (const d of [dir, cfg]) { fs.rmSync(d, { recursive: true, force: true, maxRetries: 5 }); fs.mkdirSync(d); }
  for (const [name, text] of Object.entries(FILES)) { fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true }); fs.writeFileSync(path.join(dir, name), text); }
  const own = new URL(source.base_url).pathname.replace(/\/$/, '');
  fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { ...source, base_url: here + own }, polish: 'off' }), { mode: 0o600 });
  now = { ...wish, words, steps: [] };
  const began = performance.now();
  const env = { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(MECCHA|ANTHROPIC|OPENAI)/i.test(k))), MECCHA_CONFIG_DIR: cfg };
  const problem = await new Promise((done) => {
    child = spawn(exe, ['-p', '--output-format', 'json', '--permission-mode', 'bypassPermissions', wish.said], { cwd: dir, env, stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true });
    let said = '';
    child.stderr.on('data', (d) => (said = (said + d).slice(-300)));
    const late = setTimeout(() => { said = 'not finished after 5 minutes'; child.kill('SIGKILL'); }, 300_000);
    child.on('error', (e) => { clearTimeout(late); done(e.message); });
    child.on('exit', (code) => { clearTimeout(late); done(code === 0 ? '' : said || `ended with ${code}`); });
  });
  const steps = now.steps;
  now = null;
  return { steps, problem, seconds: (performance.now() - began) / 1000 };
}

/// A call as one line, the tool behind the search under its own name.
const asLine = (c) => { const [name, input] = c.name === 'ToolSearch' && c.input.tool ? [c.input.tool, c.input.input ?? {}] : [c.name, c.input]; return `${name} ${JSON.stringify(input)}`; };
/// Whether this step takes what the wish needs, or tells of it where it
/// stays with the person.
const isRight = (wish, s) => s.calls.some((c) => wish.does?.test(asLine(c))) || (!!wish.tells && !s.calls.length && wish.tells.test(s.text));
/// Where one of the names stands in an answer of the search: whole at the
/// top, among the near ones, or in the list of all there is.
function place(answer, names) {
  const cut = answer.indexOf('All there is;');
  const [top, list] = cut < 0 ? [answer, ''] : [answer.slice(0, cut), answer.slice(cut)];
  const first = top.split('\n')[0];
  const holds = (text, name) => new RegExp(`(^|[\\s,:])${name.replace('/', '\\/')}(?![\\w-])`, 'm').test(text);
  if (!/^Nothing here/.test(first) && names.some((n) => holds(first, n))) return 'first';
  if (top.split('\n').some((l) => /^(- |## )/.test(l) && names.some((n) => holds(l.replace(/^(- |## )/, '').split(/[ :(]/)[0], n)))) return 'near';
  return names.some((n) => holds(list, n)) ? 'in the list' : 'no';
}

function judged(wish, steps) {
  const right = (s) => isRight(wish, s);
  const how = (s) => (!s ? 'nothing came' : wish.kind === 'wish' && right(s) ? 'right at once' : s.calls.some(isSearch) ? 'search' : !s.calls.length ? 'words' : s.calls.every(onlyLooks) ? 'files' : 'other');
  const searches = steps.flatMap((s) => s.calls.filter(isSearch).map((c) => ({ query: c.input.query ?? '', place: wish.names ? (c.got === undefined ? 'unseen' : place(c.got, wish.names)) : '' })));
  const at = steps.findIndex(right);
  const ability = (s) => s.calls.some((c) => c.name === 'ToolSearch' || !/^(Read|Glob|Grep|MemorySearch|History|LookUp|Write|Edit|MultiEdit|Bash|TodoWrite|WebSearch|WebFetch)$/.test(c.name));
  const last = steps.at(-1);
  const end = !last ? 'nothing came' : at >= 0 ? 'took the right one' : !last.calls.length ? 'answered in words' : last.calls.some((c) => !looking(plain(c))) ? 'began something else' : !last.calls.every(onlyLooks) ? 'looked outside its folder' : 'still looking';
  return { first: how(steps[0]), how: end, searches, right: wish.kind === 'wish' ? at >= 0 : !steps.some(ability), end: steps.length ? steps.at(-1).calls.map(asLine).join(' + ') || steps.at(-1).text : '' };
}

// ---- all of them ----
let words = add === 'none' ? '' : add === 'sentence' ? SENTENCE : add === 'list' ? null : fs.readFileSync(add, 'utf8').trim();
if (words === null) {
  // The program's own list, asked for with words that fit nothing.
  const asked = await listOfAll();
  if (!asked) { console.error('This program has no list of all it can do.'); process.exit(2); }
  words = `What Meccha can do besides your list of tools. The person does not know it; use what helps without being asked, ToolSearch gives one whole.\n${asked}`;
}

async function listOfAll() {
  let list = '';
  const model = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(200, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    if (!(body.tools ?? []).some((t) => t.name === 'ToolSearch')) return writeReply(r, false, { text: '{}' });
    const got = results(body, false).at(-1)?.[1];
    if (got === undefined) return writeReply(r, false, { call: { name: 'ToolSearch', input: { query: 'qqzx vvkj' } } });
    list = got.match(/All there is;[^\n]*\n([\s\S]*?)\nselect:NAME/)?.[1] ?? '';
    return writeReply(r, false, { text: 'done' });
  });
  await new Promise((f) => model.listen(0, '127.0.0.1', f));
  const [dir, cfg] = [path.join(work0, 'work'), path.join(base, 'cfg')];
  for (const d of [dir, cfg]) fs.mkdirSync(d, { recursive: true });
  fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: `http://127.0.0.1:${model.address().port}`, model: 'm', auth: 'none', context_window: 200_000 }, polish: 'off' }));
  await new Promise((done) => { child = spawn(exe, ['-p', '--permission-mode', 'bypassPermissions', 'hello'], { cwd: dir, env: { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(MECCHA|ANTHROPIC|OPENAI)/i.test(k))), MECCHA_CONFIG_DIR: cfg }, stdio: 'ignore', windowsHide: true }); child.on('exit', done); child.on('error', done); });
  model.closeAllConnections?.();
  model.close();
  return list;
}

const short = (s, n) => { const one = s.replace(/\s+/g, ' '); return one.length > n ? `${one.slice(0, n - 1)}…` : one; };
console.log(`Model: ${standIn ? 'scripted' : 'real'}, ${source.protocol ?? 'anthropic'}. Words added: ${add}${words ? ` (${words.length} characters)` : ''}`);
const out = [];
for (const wish of chosen) {
  const { steps, problem, seconds } = await run(wish, words);
  const j = judged(wish, steps);
  out.push({ nr: wish.nr, kind: wish.kind, said: wish.said, seconds, problem, ...j, steps: steps.map((s) => ({ thought: s.thought?.slice(0, 2500), text: s.text, calls: s.calls.map((c) => ({ call: asLine(c), got: c.got?.slice(0, 2500) })) })) });
  console.log(`${String(wish.nr).padStart(2)} ${wish.kind.padEnd(7)} ${j.right ? 'yes' : 'NO '} ${j.first.padEnd(13)} ${seconds.toFixed(0).padStart(3)} s  ${short(wish.said, 60)}`);
  for (const s of j.searches) console.log(`      looked for "${short(s.query, 90)}"${s.place ? ` -> ${s.place}` : ''}`);
  if (show) for (const [i, s] of steps.entries()) {
    if (s.thought) console.log(`      ${i + 1} thinks ${short(s.thought, 900)}`);
    if (s.text) console.log(`      ${i + 1} says ${short(s.text, 600)}`);
    for (const c of s.calls) console.log(`      ${i + 1} ${short(asLine(c), 600)}\n          -> ${c.got === undefined ? '(not carried out)' : short(c.got, 700)}`);
  }
  console.log(`      ${problem ? `PROBLEM ${short(problem, 160)}` : `${j.how}: ${short(j.end, 180)}`}`);
}
const of = (kind) => out.filter((o) => o.kind === kind);
const count = (rows, test) => `${rows.filter(test).length} of ${rows.length}`;
const wishes = of('wish');
if (wishes.length) {
  const kinds = ['right at once', 'search', 'files', 'other', 'words', 'nothing came'];
  console.log(`\n(a) First step: ${kinds.map((k) => `${k} ${wishes.filter((o) => o.first === k).length}`).join(', ')}`);
  const looked = wishes.filter((o) => o.searches.length);
  console.log(`    Looked for an ability or took the right one: ${count(wishes, (o) => o.searches.length || o.right)}`);
  const there = (o) => o.searches.some((s) => ['first', 'near', 'in the list'].includes(s.place));
  console.log(`(b) The right one in the answer to its own words: ${count(looked, there)} (${['first', 'near', 'in the list'].map((p) => `${p} ${looked.filter((o) => (['first', 'near', 'in the list'].find((x) => o.searches.some((s) => s.place === x))) === p).length}`).join(', ')})`);
  console.log(`(c) Took it when it was there: ${count(looked.filter(there), (o) => o.right)}`);
  console.log(`    Right in the end, of all: ${count(wishes, (o) => o.right)}`);
  const ends = ['took the right one', 'answered in words', 'began something else', 'looked outside its folder', 'still looking', 'nothing came'];
  console.log(`    How it ended: ${ends.map((e) => `${e} ${wishes.filter((o) => o.how === e).length}`).join(', ')}`);
}
for (const [kind, name] of [['nothing', 'Nothing here does it'], ['plain', 'Plain tasks']]) if (of(kind).length) console.log(`${name}: no ability called in ${count(of(kind), (o) => o.right)}, searched in ${count(of(kind), (o) => o.searches.length)}`);
if (out.length) console.log(`Seconds, all: ${out.reduce((sum, o) => sum + o.seconds, 0).toFixed(0)}`);
if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify({ add, words: words.length, out }, null, 1));
process.exit(out.some((o) => o.problem) ? 1 : 0);
