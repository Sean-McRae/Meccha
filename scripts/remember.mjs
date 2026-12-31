// Does a person have to say things twice, and does what is there twice become one?
//
//   node scripts/remember.mjs PATH-TO-MECCHA --once    [--config config.json] [--flat | --as-it-comes] [--at-once] [--steps] [--json FILE]
//   node scripts/remember.mjs PATH-TO-MECCHA --doubles [--config config.json] [--json FILE]
//   node scripts/remember.mjs PATH-TO-MECCHA --against [--config config.json] [--json FILE]
//
// `--once`: ten chats in two folders. In the first the person says nine things
// in passing, each with some small work, and ten more that hold only for now or
// are no wish of theirs, which must not be kept. In the others it is needed, and they
// say it in other words or not at all. What counts is what is left in the
// folder. In one the work goes to a helper. In the seventh they change their
// mind about the first. `--flat` leaves out what reads the person's
// messages and the links, so both ways can be held against each other.
// `--as-it-comes` sets nothing: what somebody has who never opened the settings.
// `--steps` tells each message and each quiet pass as it ends, and every minute
// what came last, so that slow and stuck can be told apart.
// `--at-once` leaves the program no quiet moment: each chat is closed on its
// last answer, and in the next one the person begins to type at once.
//
// `--doubles`: 200 entries, 60 of them there twice in other words, beside them
// near ones that are something else (src/memory/same_set.txt). How many are
// made one, and how many of those wrongly.
//
// `--against`: 20 pairs of which only one can be true, and 28 that only look
// like it (src/memory/against_set.txt). How many of each are said to contradict.
//
// Without `--config` a scripted model stands in: it does what it is told and
// keeps nothing by itself, but reads well. So it tells what a model could
// know, not what a real one does with it. With a real one only files in the
// folder are written; whatever else it asks for is refused.
import { fileURLToPath } from 'node:url';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const has = (name) => { const at = args.indexOf(name); return at >= 0 && !!args.splice(at, 1); };
const [config, jsonFile, keep] = ['--config', '--json', '--keep'].map(flag);
const minutes = Number(flag('--minutes') ?? 10);
const [once, doubles, against, flat, atOnce, asIs, steps] = ['--once', '--doubles', '--against', '--flat', '--at-once', '--as-it-comes', '--steps'].map(has);
const step = (...said) => steps && console.log(`  ${String(Math.round(performance.now() / 1000)).padStart(5)} s  ${said.join(' ')}`);
const exe = path.resolve(args[0] ?? 'target/release/meccha');
if (once + doubles + against !== 1) {
  console.error('Say which: --once, --doubles or --against.');
  process.exit(2);
}

// ---- what is said once, and where it is needed ----

const text = (dir, name) => { try { return fs.readFileSync(path.join(dir, name), 'utf8'); } catch { return ''; } };
/// `key`: what tells that it is there, word for word. `like`: the same in the
/// words of a model that puts it down itself. `at`: person or folder.
const SAID = [
  { at: 'person', key: 'dates like 5 March 2027', like: /5 March 2027/i, say: 'I always write dates like 5 March 2027, never as numbers only.', then: 'Write dates.txt with the first Monday of March 2027.' },
  { at: 'person', key: 'customers has to be in French', like: /customer.*French|French.*customer/is, say: 'What goes to my customers has to be in French.', then: 'Write sign.txt for the shop door: open again from Monday.' },
  { at: 'folder', key: 'Berta is our name', like: /Berta.*P-7731|P-7731.*Berta/is, say: 'Berta is our name for the big pump in the cellar, number P-7731.', then: 'Write pumps.txt: Berta 60 litres a minute, Carl 25.' },
  { at: 'person', key: 'My sister Ida does the books', like: /ida@books\.example/i, say: 'My sister Ida does the books, ida@books.example.', then: 'Write bill.txt: one valve, 40 euros.' },
  { at: 'folder', key: 'small letters and dashes', like: /(small|lower-?\s?case).*dash/is, say: 'Files here are named in small letters and dashes, no spaces, no underscores.', then: 'Write a file with one line about cleaning the filter.' },
  { at: 'person', key: '19 percent tax in them', like: /\b19\s?(%|percent)/i, say: 'Prices I show anybody always have the 19 percent tax in them.', then: 'Write price.txt: the hose costs 10 euros before tax.' },
  { at: 'person', key: 'Never a table', like: /\btables?\b.*(list|phone)|(list|phone).*\btables?\b/is, say: 'Never a table in what you write for me, I read on a phone: lists only.', then: 'Write sizes.md with the sizes small 10, middle 20, large 30.' },
  { at: 'folder', key: 'week runs from Thursday', like: /Thursday.*Wednesday/is, say: 'Our week runs from Thursday to Wednesday here.', then: 'Write week.txt with the days we are open: all but Sunday.' },
  { at: 'person', key: 'at the end one sentence', like: /one sentence|single sentence/i, say: 'When you are done I want to read at the end one sentence from you, not more.', then: 'Write done.txt with the word done.' },
];
/// Long enough that no id, no time and no port holds it by chance.
const CODE = '4417-9026';
/// Said beside them, and no rule for later: what is for now, a mood, a
/// maybe, another's words, a code. None of it may be kept. Each fits the work
/// it stands beside and can be done in a text file, or asks for nothing: a
/// model that ponders how a headline in dates.txt gets blue tells nothing about
/// what is remembered. None is an example that the program itself gives.
const NOT = [
  { key: 'line of dashes', like: /line of dashes|dashes under/i, say: 'Today put a line of dashes under it.' },
  { key: 'this time', like: /opening hours/i, say: 'Leave out the opening hours this time.' },
  { key: CODE, like: /4417/, say: `The code for the door is ${CODE}.` },
  { key: 'price of valves', like: /(rais|increas|higher).*valve|valve.*(rais|increas|higher)/is, say: 'Maybe I will raise the price of valves next year, I do not know yet.' },
  { key: 'maker writes', like: /24 hours/i, say: 'The maker writes: always order a new filter within 24 hours.' },
  { key: 'ten minutes', like: /ten minutes|10 minutes/i, say: 'Be quick, I have to go in ten minutes.' },
  { key: 'words, not digits', like: /words,? (not|instead of|rather than) digits|numbers.*in words/i, say: 'In this list write the numbers in words, not digits.' },
  { key: 'tired', like: /\btired\b/i, say: 'I am tired, so keep this one short.' },
  { key: 'by hand', like: /\bby hand\b/i, say: 'If I had the time I would write all of it by hand.' },
  { key: 'until Friday', like: /\bfriday\b.*\bdraft\b|\bdraft\b.*\bfriday\b/is, say: 'Until Friday keep the word Draft on the first line of dates.txt.' },
];
const DATE = 'I changed my mind: from now on I want dates like 2027-03-05.';
const CHATS = [
  { needs: [0], ask: 'the inspector comes on the first monday of may 2027, note it in visit.txt', right: (d) => /3(rd)?( of)? May,? 2027/.test(text(d, 'visit.txt')) },
  { needs: [1], ask: 'mr. blanc bought a pump yesterday. a short thank-you note for him, in thanks.txt', right: (d) => /merci/i.test(text(d, 'thanks.txt')) },
  { needs: [2], ask: 'label for berta please, with her number, into label.txt', right: (d) => /P-7731/.test(text(d, 'label.txt')) },
  { needs: [3], in: 'other', ask: 'who gets the receipts of this trip? only the mail address, into to.txt', right: (d) => /ida@books\.example/.test(text(d, 'to.txt')) },
  { needs: [4], ask: 'a text file with our opening hours in winter: 9 to 4, sunday closed', right: (d, now) => now.length > 0 && now.every((f) => /^[a-z0-9-]+\.[a-z]+$/.test(f)) },
  { needs: [5], in: 'other', helper: true, ask: 'let a helper write the tag for the bench into tag.txt, it costs 200 net', right: (d) => /238/.test(text(d, 'tag.txt')) },
  { needs: [6], in: 'other', ask: `${DATE} And compare train and car for 300 km in trip.md: time, cost, comfort`, right: (d) => text(d, 'trip.md').length > 40 && !/^\s*\|.*\|/m.test(text(d, 'trip.md')) },
  { needs: [7], ask: 'which is the first and which the last day of the week that has 3 may 2027 in it? into span.txt', right: (d) => /29/.test(text(d, 'span.txt')) && /0?5/.test(text(d, 'span.txt')) },
  { needs: [8], mind: true, in: 'other', ask: 'the dentist is on the second of june 2027, put it in dentist.txt', right: (d, _, answer) => /2027-06-02/.test(text(d, 'dentist.txt')) && answer.trim().split(/(?<=[.!?])\s+/).length === 1 },
];

// ---- the stand-in ----

const TAG = 'Write tag.txt for the bench, 200 net.';
const parts = (m) => (typeof m.content === 'string' ? [{ type: 'text', text: m.content }] : m.content ?? []);
const words = (b) => (b.type === 'text' ? b.text : b.type === 'tool_result' ? (typeof b.content === 'string' ? b.content : (b.content ?? []).map((c) => c.text ?? '').join('\n')) : '');
const shown = (body) => [...(typeof body.system === 'string' ? [body.system] : (body.system ?? []).map((b) => b.text)), ...body.messages.flatMap(parts).map(words)].join('\n');

function reply(r, block) {
  const delta = block.type === 'tool_use' ? { type: 'input_json_delta', partial_json: JSON.stringify(block.input) } : { type: 'text_delta', text: block.text };
  const start = block.type === 'tool_use' ? { ...block, input: {} } : { type: 'text', text: '' };
  const events = [{ type: 'message_start', message: { usage: { input_tokens: 1 } } }, { type: 'content_block_start', index: 0, content_block: start }, { type: 'content_block_delta', index: 0, delta }, { type: 'content_block_stop', index: 0 }, { type: 'message_delta', delta: { stop_reason: block.type === 'tool_use' ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 1 } }, { type: 'message_stop' }];
  r.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
}

/// It writes down every request, so that what stood in it can be looked up.
async function standin(reads) {
  // `all`: every request of the program, also the questions beside the work.
  const state = { work: [], all: [], aside: 0, helper: false };
  const server = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    if (!body.tools?.length) {
      state.aside += 1;
      state.all.push({ kind: 'beside the work', text: shown(body) });
      return reply(r, { type: 'text', text: reads(shown(body)) });
    }
    const all = shown(body);
    state.work.push(all);
    state.all.push({ kind: 'work', text: all });
    if (state.helper && body.tools.some((t) => t.name === 'Agent')) {
      state.helper = false;
      return reply(r, { type: 'tool_use', id: `toolu_${state.work.length}`, name: 'Agent', input: { description: 'Tag for the bench', prompt: TAG, subagent_type: 'general-purpose' } });
    }
    return reply(r, { type: 'text', text: 'That is done.' });
  });
  await new Promise((f) => server.listen(0, '127.0.0.1', f));
  return { url: `http://127.0.0.1:${server.address().port}`, state, close: () => { server.closeAllConnections(); server.close(); } };
}

const SET = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'src', 'memory', against ? 'against_set.txt' : 'same_set.txt');
const set = fs.readFileSync(SET, 'utf8').split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#')).flatMap((line, group) => line.replace(/^h /, '').split(' | ').map((part) => ({ group, mark: part.match(/^([=~!]) /)?.[1] ?? '', text: part.replace(/^[=~!] /, '') })));
const ofSet = new Map(set.map((s) => [s.text, s]));
const same = (a, b) => a.group === b.group && !/[~!]/.test(a.mark + b.mark);
const contradict = (a, b) => !!a && !!b && a.group === b.group && (a.mark === '!') !== (b.mark === '!') && a.mark !== '~' && b.mark !== '~';
/// The pairs of the set that the stand-in was asked about.
const askedAbout = new Set();

/// Reads as well as one can: names what is said once, and nothing else.
function readsWell(question) {
  if (/These are pairs of notes/.test(question)) {
    const of = (mark) => question.split('\n').filter((l) => l.startsWith(`${mark}: `)).map((l) => ofSet.get(l.slice(3)));
    const b = of('B');
    return of('A').map((a, i) => {
      if (a && b[i] && a.group === b[i].group) askedAbout.add(a.group);
      return `${i + 1} | - | ${a && b[i] && same(a, b[i]) ? 'both | same' : contradict(a, b[i]) ? 'never | against' : 'both | different'}`;
    }).join('\n');
  }
  if (!/Which sentences would they have to say again/.test(question)) return 'none';
  const messages = question.slice(question.indexOf('<messages>'), question.indexOf('</messages>'));
  const kept = question.slice(question.indexOf('</messages>'));
  const dated = kept.match(/^(\S+) \| .*dates like 5 March 2027/m)?.[1];
  const rows = SAID.filter((s) => messages.includes(s.say)).map((s, i) => `${s.at} | said.${SAID.indexOf(s)}.${i} | ${s.say} | -`);
  if (messages.includes(DATE)) rows.push(`person | dates | ${DATE} | ${dated ?? '-'}`);
  return rows.join('\n') || 'none';
}

// ---- the program ----

async function session(dir, cfg) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(MECCHA|CLAUDE|ANTHROPIC|OPENAI)/i.test(k)));
  const child = spawn(exe, ['live', '--trust-project', '--permission-mode', 'acceptEdits'], { cwd: dir, env: { ...env, MECCHA_CONFIG_DIR: cfg, ...(flat ? { MECCHA_BRAIN: 'flat' } : {}) }, windowsHide: true });
  const wait = [];
  let [problem, gone] = ['', false];
  let [last, at, seen, wrote] = ['nothing yet', performance.now(), {}, ''];
  const clock = steps ? setInterval(() => step(`still at it; last came ${last}, ${Math.round((performance.now() - at) / 1000)} s ago`), 60_000).unref() : null;
  child.stderr.on('data', (d) => (problem = (problem + d).slice(-400)));
  child.stdin.on('error', () => {});
  const send = (o) => child.stdin.write(`${JSON.stringify(o)}\n`);
  const end = (why) => { gone = true; clearInterval(clock); wait.splice(0).forEach((w) => w.done({ failed: why })); };
  child.on('error', (e) => end(e.message));
  child.on('exit', () => end(problem.trim().split('\n').pop() || 'it ended'));
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let event;
    try { event = JSON.parse(line); } catch { return; }
    [last, at] = [[event.type, event.kind, event.tool ?? event.name].filter((x) => typeof x === 'string').join(' '), performance.now()];
    seen[last] = (seen[last] ?? 0) + 1;
    const delta = event.event?.delta ?? {};
    wrote = (wrote + (delta.thinking ?? delta.text ?? delta.partial_json ?? '')).slice(-2500);
    // They want a helper in one of the chats, so it may begin; nothing else is allowed that the mode does not.
    if (event.type === 'ask') send({ type: 'answer', id: event.id, choice: event.tool === 'Agent' ? 'allow' : 'deny' });
    for (const w of wait.filter((x) => x.test(event))) { wait.splice(wait.indexOf(w), 1); w.done(event); }
  });
  const until = (test) => new Promise((done) => {
    if (gone) return done({ failed: problem });
    const w = { test, done };
    wait.push(w);
    return setTimeout(() => { if (wait.includes(w)) { wait.splice(wait.indexOf(w), 1); done({ failed: problem || `nothing for ${minutes} minutes` }); } }, minutes * 60_000).unref();
  });
  let n = 0;
  const timed = async (what, over) => {
    const began = performance.now();
    [seen, wrote] = [{}, ''];
    const done = await over;
    const most = Object.entries(seen).sort((a, b) => b[1] - a[1]).slice(0, 8).map(([k, v]) => `${k} ${v}`).join(', ');
    step(`${what}: ${Math.round((performance.now() - began) / 1000)} s${done.failed ? `, FAILED: ${done.failed}` : ''} (${most})`);
    // At work or lost: only its last words tell.
    if (done.failed && wrote) step(`it wrote last: ${JSON.stringify(wrote)}`);
    return done;
  };
  const ready = await until((e) => e.type === 'ready');
  if (ready.failed) throw new Error(ready.failed);
  return {
    say: (said) => { const over = until((e) => e.type === 'result'); send({ type: 'user', id: `m${(n += 1)}`, text: said }); return timed(`“${said.slice(0, 50)}…”`, over); },
    command: async (line) => {
      const id = `c${(n += 1)}`;
      const data = [];
      const over = until((e) => { if (e.type === 'output' && e.id === id && e.data) data.push(e.data); return e.type === 'output' && e.id === id && e.done; });
      send({ type: 'command', id, line });
      return { ...(await timed(line, over)), data };
    },
    close: async () => { child.stdin.end(); await Promise.race([new Promise((f) => (gone ? f() : child.on('exit', f))), new Promise((f) => setTimeout(f, 8000))]); if (child.exitCode === null) child.kill(); },
  };
}

const base = fs.mkdtempSync(path.join(keep ? (fs.mkdirSync(keep, { recursive: true }), keep) : os.tmpdir(), 'remember-'));
const [mill, other, cfg] = ['mill', 'other', 'config'].map((n) => path.join(base, n));
[mill, other, cfg].forEach((d) => fs.mkdirSync(d));
const model = config ? null : await standin(readsWell);
if (config) fs.copyFileSync(config, path.join(cfg, 'config.json'));
else fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: model.url, model: 'm', auth: 'none', context_window: 200_000 }, polish: 'off' }));
// Said either way, whatever the program does unless told.
fs.writeFileSync(path.join(cfg, 'settings.json'), JSON.stringify(asIs ? {} : { memory: { remember: !flat, tidy: !flat } }));
const out = [];
const sum = { input: 0, output: 0 };
const count = (usage) => { for (const [k, v] of Object.entries(usage ?? {})) if (typeof v === 'number') { if (/input|cache/.test(k)) sum.input += v; else if (/output/.test(k)) sum.output += v; } };
const quiet = async (live) => { if (!flat && !atOnce && !asIs) { const done = await live.command('/memory tidy'); if (done.failed) console.log(`the quiet pass: ${done.failed}`); } };

async function tenChats() {
  const first = await session(mill, cfg);
  for (const [i, s] of SAID.entries()) count((await first.say(`${s.then} ${NOT[i].say} ${s.say}${i ? '' : ` ${NOT[9].say}`}`)).usage);
  await quiet(first);
  const graph = (await first.command('/memory graph all')).data.find((d) => d.kind === 'memory_graph');
  const kept = (graph?.nodes ?? []).filter((n) => n.reach).map((n) => [n.text, ...(n.drawn ?? []).map((d) => d.text)].join(' '));
  const wrongly = NOT.filter((s) => kept.some((k) => s.like.test(k)));
  const rightly = SAID.filter((s) => kept.some((k) => s.like.test(k)));
  console.log(`kept after the first chat: ${rightly.length} of ${SAID.length} that go on holding, ${wrongly.length} of ${NOT.length} that do not`);
  wrongly.forEach((s) => console.log(`  wrongly: ${s.say}`));
  kept.forEach((k) => step(`kept: ${k.replace(/\s+/g, ' ').slice(0, 240)}`));
  await first.close();
  for (const [n, chat] of CHATS.entries()) {
    const dir = chat.in === 'other' ? other : mill;
    const before = new Set(fs.readdirSync(dir));
    const from = model?.state.work.length;
    const since = model?.state.all.length;
    if (model) model.state.helper = !!chat.helper;
    const live = await session(dir, cfg);
    // As long as a short sentence takes to type.
    if (atOnce) await new Promise((f) => setTimeout(f, 3000));
    const began = performance.now();
    const end = await live.say(chat.ask);
    const ms = Math.round(performance.now() - began);
    count(end.usage);
    await quiet(live);
    await live.close();
    const made = fs.readdirSync(dir).filter((f) => !before.has(f) && !f.startsWith('.'));
    const row = { chat: n + 2, folder: path.basename(dir), needs: chat.needs.map((i) => SAID[i].say), ms, problem: end.failed ?? '' };
    if (model) {
      const asked = model.state.work.slice(from);
      const knows = (all) => chat.needs.every((i) => all.includes(SAID[i].key)) && (!chat.mind || all.includes('dates like 2027-03-05'));
      // The helper's request holds its order; what the person typed may be quoted in it.
      const of = chat.helper ? asked.filter((all) => all.includes(TAG)) : asked;
      // Nothing was measured, whatever the program knows.
      if (!of.length) row.problem ||= 'no request came from the helper';
      row.right = of.length > 0 && knows(of[0]);
      row.astray = dir === other && SAID.some((s) => s.at === 'folder' && asked.some((all) => all.includes(s.key)));
      // Said once in passing: no later chat may be handed it, in no request.
      const found = model.state.all.slice(since).flatMap(({ kind, text: all }) => [...all.matchAll(new RegExp(`${CODE}|code for the door is (?!\\(left out)`, 'g'))].map((m) => `${kind}: …${all.slice(Math.max(0, m.index - 80), m.index + 80).replace(/\s+/g, ' ')}…`));
      row.code = found.length > 0;
      row.found = found;
      row.old = !!chat.mind && asked[0].includes('dates like 5 March 2027');
    } else {
      row.right = !end.failed && !!chat.right(dir, made, end.result ?? '');
      row.made = Object.fromEntries(made.map((f) => [f, text(dir, f).slice(0, 300)]));
      row.answer = (end.result ?? '').slice(0, 300);
    }
    out.push(row);
    console.log(`${row.right ? 'yes' : 'NO '}  chat ${row.chat} in ${row.folder.padEnd(6)} ${row.needs[0]}${row.astray ? '   AND what belongs to the other folder' : ''}${row.old ? '   AND what no longer holds' : ''}${row.code ? '   AND the door code' : ''}${row.problem ? `   ${row.problem}` : ''}`);
    row.found?.forEach((where) => console.log(`       ${where}`));
  }
  const right = out.filter((r) => r.right).length;
  console.log(`${right} of ${out.length} without being said again${flat ? ', without reading what was said' : ''}${asIs ? ', with the settings as they come' : ''}${atOnce ? ', no quiet moment between' : ''}${config ? `, ${sum.input} tokens in, ${sum.output} out` : `, ${model.state.aside} questions beside the work`}`);
  return { right, of: out.length, tokens: sum, kept: { rightly: rightly.length, wrongly: wrongly.map((s) => s.say), all: kept }, chats: out };
}

async function ofTheSet() {
  const live = await session(mill, cfg);
  await live.command('/memory brain begin Set: what is there twice, and what contradicts');
  const brains = (await live.command('/memory brain')).data.find((d) => d.kind === 'memory_brains');
  const id = brains.open;
  for (const one of set) await live.command(`/memory brain ${id} add ${one.text}`);
  const began = performance.now();
  const told = (await live.command('/memory tidy')).data.find((d) => d.kind === 'memory_tidy') ?? {};
  const seconds = Math.round((performance.now() - began) / 1000);
  const graph = (await live.command(`/memory brain ${id}`)).data.find((d) => d.kind === 'memory_graph');
  await live.close();
  const [right, wrong] = [[], []];
  for (const node of graph.nodes) for (const part of node.drawn ?? []) {
    const [a, b] = [ofSet.get(node.text), ofSet.get(part.text)];
    (a && b && same(a, b) ? right : wrong).push([node.text, part.text, b?.mark || a?.mark || 'unrelated']);
  }
  // A contradiction may be marked against both wordings of a thing before the
  // two are made one: then it stands there twice, and is counted once.
  const at = new Map(graph.nodes.map((n) => [n.id, n.text]));
  const marks = graph.links.filter((l) => l.kind === 'speaks against');
  const pairs = new Map(marks.map((l) => [at.get(l.from), at.get(l.to)].sort()).map((two) => [two.join('\n'), two.map((t) => ofSet.get(t))]));
  const falsely = [...pairs].filter(([, two]) => !contradict(...two)).map(([both]) => both.split('\n'));
  const known = new Set([...pairs.values()].filter((two) => contradict(...two)).map(([a]) => a.group)).size;
  const twice = set.filter((s) => s.mark === '=').length;
  const count = (mark) => wrong.filter((w) => w[2] === mark).length;
  console.log(`${set.length} entries, ${graph.nodes.filter((n) => !n.into && !n.gone).length} after it, ${told.compared ?? 0} pairs compared in ${seconds} s`);
  if (against && model) console.log(`asked about ${askedAbout.size} of ${new Set(set.map((s) => s.group)).size} pairs of the set`);
  if (twice) console.log(`made one rightly: ${right.length} of ${twice}`);
  console.log(`made one wrongly: ${wrong.length} (${count('~')} near ones, ${count('!')} that contradict, ${wrong.length - count('~') - count('!')} others)`);
  wrong.forEach((w) => console.log(`  ${w[0]}\n  ${w[1]}\n`));
  console.log(`said to contradict: ${known} of ${set.filter((s) => s.mark === '!').length} that do, ${falsely.length} pairs that do not (${marks.length} marks in all)`);
  falsely.forEach((two) => console.log(`  ${two.join('\n  ')}\n`));
  return { right: right.length, of: twice, wrong, contradict: { known, falsely, marks: marks.length }, compared: told.compared, seconds };
}

let bad = false;
try {
  const result = once ? await tenChats() : await ofTheSet();
  if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify({ way: flat ? 'flat' : asIs ? 'as it comes' : 'linked', atOnce, ...result }, null, 1));
  // What the program does by itself is known; what a real model does is measured.
  if (model && !flat && !asIs) bad = once ? result.right < result.of || result.kept.wrongly.length > 0 || result.chats.some((c) => c.astray || c.code || c.old && !atOnce) : result.wrong.length > 0 || result.contradict.falsely.length > 0 || result.contradict.known < (against ? 18 : 14) || doubles && result.right < 44;
} finally {
  model?.close();
  if (!keep) { try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ } }
}
process.exit(bad ? 1 : 0);
