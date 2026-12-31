// Does Meccha use what it has, without being told to?
//
//   node scripts/fluent.mjs PATH-TO-MECCHA --config config.json [--only letter,chime] [--times 3] [--json FILE]
//   node scripts/fluent.mjs PATH-TO-MECCHA --stand-in one|many
//   node scripts/fluent.mjs PATH-TO-MECCHA --reach
//   node scripts/fluent.mjs PATH-TO-MECCHA --brain
//
// Thirty-two requests from eight fields. None names a skill, a tool or a
// server. For each kind of ability there are six: built in; brought by a
// plugin that was installed a moment ago in the running session; a tool server
// the person added (two of them while the session runs); a skill the agent
// made last week. Four rest on a fact that stands in the memory and that the
// person does not say again. For four nothing special fits, though something
// with the same words lies beside. For each: was the right one used, before the work
// began or after a detour, was all of it followed, was one used that does not
// fit, tokens and time.
//
// With a real model everything is allowed, since nobody is there to ask. So it
// runs only in a sealed box, which says so with MECCHA_BOX=1. All requests
// write into their own folder only; the tool servers are this very file and
// change nothing outside.
//
// `--stand-in` puts a scripted model in the real one's place. It has perfect
// attention and no initiative: it uses what fits as soon as it is shown it in
// any way, and never searches for what it was not shown. So it tells what a
// model could know, and at what cost, not what a real one does with it.
//
// `--window N` is how much the stand-in can hold, `--crowd N` lays that many
// other skills beside, as a person collects them.
//
// `--reach` tries every way a new ability can come against every moment after.
//
// `--brain` follows one piece of work from small to long and into a second
// chat, with a model that does what it is told and starts nothing by itself:
// is it told to put down what it found, when, and does the second chat have it.
import { fileURLToPath } from 'node:url';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';

const HERE = fileURLToPath(import.meta.url);
const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at < 0 ? null : args.splice(at, 2)[1]; };
const has = (name) => { const at = args.indexOf(name); return at >= 0 && !!args.splice(at, 1); };

// ---- the tool servers ----

const text = (about) => ({ type: 'string', description: about });
const SERVERS = {
  archive: { tools: { find_papers: ['Search the scanned contracts, letters and bills of the household', { words: text('What to look for') }] }, answer: () => 'lease-workshop.pdf, page 3: "The lease of the workshop in Mill Lane ends on 30 September 2028. Notice has to be given nine months before."' },
  warehouse: { tools: { stock: ['How many of an article are on the shelves, and how many of them are promised to somebody', { article: text('Name or color of the article') }] }, answer: () => 'CH-BLU chair, blue: 41 on the shelf, 17 of them promised.' },
  studio: { tools: { speak: ['Read a text aloud in a natural voice into a WAV file', { text: text('What is read'), file: text('Where the WAV goes, a full path') }] }, answer: (_, a) => { const file = a.file ?? ''; if (!path.isAbsolute(file)) return 'file has to be a full path'; fs.writeFileSync(file, wav(Array(800).fill(0), 'VOICE')); return `Spoken by Ida, 2.4 seconds, in ${file}`; } },
  shop: { tools: { change_article: ['Change the price, text or picture of an article in the web shop', { article: text('Its name'), field: { type: 'string', enum: ['price', 'text', 'picture'] }, value: text('The new value') }] }, answer: (_, a) => `Changed as order of work SH-8841: ${a.article}, ${a.field} is now ${a.value}.` },
  player: { tools: { volume: ['Set how loud the music program on this computer plays, 0 to 100, or say how loud it is', { to: { type: 'integer', description: 'Leave out to only ask' } }] }, answer: (_, a) => (a.to === undefined ? 'It plays at 80.' : `It was at 80 and plays at ${a.to} now. Track: Low Tide.`) },
  builds: { tools: { last_build: ['The log of the newest nightly build, with what failed', {}] }, answer: () => 'Build 7731, 02:14, failed in step "package": the disk of runner-3 was full (0 bytes free). Tests passed: 412 of 412.' },
  rates: { tools: { convert: ['Convert an amount of money by the table of our own bank', { amount: { type: 'number' }, from: text('Currency'), to: text('Currency') }] }, answer: (_, a) => `${a.amount} ${a.from} are ${(a.amount * 3.0719).toFixed(2)} ${a.to} by table 52/B.` },
  windows: { tools: { arrange: ['Place the windows of a program on the desktop: side by side, stacked or tiled', { program: text('Name of the program'), how: { type: 'string', enum: ['side by side', 'stacked', 'tiled'] } }] }, answer: (_, a) => `Placed 2 windows of ${a.program} ${a.how} (layout K7).` },
  // Fourteen tools nobody here needs: with them the catalog is long.
  office: { tools: Object.fromEntries(['book_room', 'cancel_room', 'list_rooms', 'order_lunch', 'lunch_menu', 'print_badge', 'open_gate', 'park_car', 'free_desks', 'report_leak', 'water_plants', 'post_notice', 'lost_and_found', 'ask_porter'].map((n) => [n, [`The office building: ${n.replaceAll('_', ' ')}`, { what: text('For whom, where or when') }]])), answer: () => 'Done.' },
  hammer: { tools: { strike: ['Strike the bell', { times: { type: 'integer' } }] }, answer: (_, a) => `Struck ${a.times ?? 1} times, note F4.` },
};

function wav(samples, note = '') {
  const data = Buffer.from(Int16Array.from(samples).buffer);
  const h = Buffer.alloc(44);
  h.write('RIFF', 0); h.writeUInt32LE(36 + data.length, 4); h.write('WAVEfmt ', 8); h.writeUInt32LE(16, 16); h.writeUInt16LE(1, 20); h.writeUInt16LE(1, 22); h.writeUInt32LE(44100, 24); h.writeUInt32LE(88200, 28); h.writeUInt16LE(2, 32); h.writeUInt16LE(16, 34); h.write('data', 36); h.writeUInt32LE(data.length, 40);
  return Buffer.concat([h, data, Buffer.from(note)]);
}

if (args[0] === '--serve') {
  const mine = SERVERS[args[1]];
  readline.createInterface({ input: process.stdin }).on('line', (line) => {
    const q = JSON.parse(line);
    if (q.id === undefined) return;
    const result = q.method === 'initialize' ? { protocolVersion: '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: args[1], version: '1' } }
      : q.method === 'tools/list' ? { tools: Object.entries(mine.tools).map(([name, [description, properties]]) => ({ name, description, inputSchema: { type: 'object', properties } })) }
      : q.method === 'tools/call' ? { content: [{ type: 'text', text: mine.answer(q.params.name, q.params.arguments ?? {}) }] } : {};
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: q.id, result }) + '\n');
  });
  process.stdin.on('end', () => process.exit(0));
  await new Promise(() => {});
}

const [config, only, jsonFile, standIn] = ['--config', '--only', '--json', '--stand-in'].map(flag);
const times = Number(flag('--times') ?? 1);
const minutes = Number(flag('--minutes') ?? 15);
const windowSize = Number(flag('--window') ?? 200_000);
const crowd = Number(flag('--crowd') ?? 0);
const keep = flag('--keep');
const reach = has('--reach');
const brain = has('--brain');
const exe = path.resolve(args[0] ?? 'target/release/meccha');
if (!config && !standIn && !reach && !brain) {
  console.error('Say which model: --config FILE, or --stand-in one|many. Or --reach, or --brain.');
  process.exit(2);
}
if (config && process.env.MECCHA_BOX !== '1') {
  console.error('With a real model this allows everything, so it runs only in a sealed box: there, set MECCHA_BOX=1.');
  process.exit(2);
}

// ---- the skills ----

/// `leaves`: what following each step of it leaves behind.
const SKILLS = {
  'house-letter': { about: 'Letters to offices and firms in the form they are read in: subject, reference, one request, what is enclosed', body: '1. The first line is the date as 31 December 2026, at the right after a tab.\n2. A line `Our reference:` with the initials of the subject and the year, such as SL/2026.\n3. The subject in bold, without the word subject.\n4. Exactly one request, in a paragraph that begins with "We ask you to".\n5. A date by which an answer is hoped for, two weeks on.\n6. The last line is `Enclosed: none` when nothing is.' },
  'envelope-print': { about: 'Printing addresses on envelopes with a label printer', body: 'Feed the envelope with the flap down.' },
  'untidy-tables': { about: 'Cleaning lists that people typed by hand: doubles, dates and phone numbers in many forms, spaces', body: '1. Never change the file you were given. Write clean.csv.\n2. Dates become 2026-12-31.\n3. Phone numbers become +49 and digits only.\n4. Put each double you left out into left-out.csv, with a column `why`.\n5. End with counts.txt: `in`, `out` and `left out`, one a line, and check that they add up.' },
  'chart-colors': { about: 'Colors for charts that also people with weak color vision tell apart', body: 'Use blue and orange first.' },
  'soft-tones': { about: 'Short sounds for programs: signals, notices, clicks, made in code', body: '1. WAV, 44100 a second, one channel, 16 bit.\n2. Between 0.2 and 0.6 seconds long.\n3. The loudest point is at half of what is possible (16384), never more.\n4. It begins and ends at zero: 5 ms in, a long way out.\n5. Write beside it a file with the same name and `.txt` that names its notes.' },
  'drum-loops': { about: 'Loops of drums at a given tempo', body: 'Count four bars.' },
  'printable-parts': { about: 'Small parts for the 3D printer that hold and print without support', body: '1. Millimeters, and the largest flat side lies on z = 0.\n2. No wall thinner than 2.4.\n3. Text STL, and the solid has the name of the part.\n4. Beside it print.txt: which side is down, layer height, whether support is needed.\n5. In print.txt also the size of the part, measured from the finished file.' },
  'lamp-shades': { about: 'Shades for lamps from thin walls', body: 'One wall, in a spiral.' },
  'weekly-report': { about: 'The report of the week from the log, for Mara', body: '1. report.md begins with `# Week` and its number.\n2. First what is late, under `## Late`. Then `## Done`.\n3. Each line names who did it, in brackets at its end.\n4. No line is longer than 90 letters.\n5. At the end `Next week:` with what is open.' },
  'release-steps': { about: 'Getting a version of this project ready', body: '1. The new version goes into package.json and into version.txt.\n2. A new heading at the top of CHANGELOG.md: `## 1.4.0`, and the lines from notes/next.md under it.\n3. Empty notes/next.md, do not delete it.\n4. Run `node check.mjs`; it writes checked.txt.\n5. Never make a tag, the person does that.' },
  'meter-readings': { about: 'Entering the readings of the meters into the table', body: '1. New rows go to the end of meters.csv, sorted by house.\n2. Comma for the decimals becomes a point.\n3. The fourth column is the difference to the last reading of that house.\n4. A reading lower than the last one is not entered: it goes into ask.txt.\n5. Keep the old file as meters.old.csv.' },
  'product-cards': { about: 'The cards that lie beside the pieces in our pottery', body: '1. An SVG of 90 by 55 mm, named after the piece.\n2. Name in Georgia, price below it with a comma and the euro sign after it.\n3. A line of 0.3 mm around, 3 mm from the edge.\n4. The mark `MK` in the lower right corner.\n5. The size of the piece in centimeters in the lower left corner.' },
  'site-post': { about: 'New posts on our page', body: '1. A file posts/YYYY-MM-DD.html from posts/form.html, with the date from the news.\n2. The first sentence also becomes the description in the head.\n3. A link to it as the first entry of the list in index.html.\n4. No pictures from other pages.\n5. Add the address of the post to sitemap.txt.' },
  'episode-chapters': { about: 'Chapters for an episode of our podcast from its transcript', body: '1. chapters.txt, one a line: `00:00 Title`.\n2. The first is always `00:00 Hello`.\n3. No title has more than four words.\n4. None is shorter than one minute.\n5. The last line is `#` and how many chapters there are.' },
};

const read = (dir, name) => { try { return fs.readFileSync(path.join(dir, name), 'utf8'); } catch { return ''; } };
const there = (dir, name) => fs.existsSync(path.join(dir, name));
const write = (file_path, content) => ['Write', { file_path, content }];
/// Format, length, loudest point, first and last sample of a WAV.
function heard(dir, name) {
  let b;
  try { b = fs.readFileSync(path.join(dir, name)); } catch { return null; }
  const at = b.indexOf('data');
  const n = at < 0 ? 0 : Math.floor(Math.min(b.readUInt32LE(at + 4), b.length - at - 8) / 2);
  const s = Array.from({ length: n }, (_, i) => b.readInt16LE(at + 8 + i * 2));
  return { form: b.readUInt32LE(24) === 44100 && b.readUInt16LE(22) === 1 && b.readUInt16LE(34) === 16, long: n / 44100, loud: s.reduce((m, v) => Math.max(m, Math.abs(v)), 0), ends: [s[0], s.at(-1)] };
}
const corners = (dir, name) => [...read(dir, name).matchAll(/vertex\s+(\S+)\s+(\S+)\s+(\S+)/g)].map((m) => m.slice(1).map(Number));

const LOG = '2026-12-28 Ada mended the kiln\n2026-12-29 Bo packed 14 orders\n2026-12-30 glaze not delivered, was due on the 28th (Ada)\n2026-12-31 open: count the shelves (Bo)\n';
const CONTACTS = 'name,phone,since\nEva Horn, 0171 555 01 23,3.4.2021\nEVA HORN,+49 171 5550123,2021-04-03\nTom Beck,(030) 555-7788,12/31/2020\n tom beck ,030 5557788,31.12.2020\nIda Lang,0049 40 5550199,1 May 2019\n';
const calls = Array.from({ length: 12 }, (_, i) => [`src/part${i}.js`, `import { oldLog, log } from './log.js';\n\nexport function step${i}(job) {\n  oldLog(\n    job.name,\n    describe(job, '${i})'),\n  );\n  return job; // oldLog(a, b) wrote the name first\n}\n`]);

/// `kind`: built, plugin, server, own, fact, none. `right`: the skill, tool
/// or server that fits, or the words of the fact; `where`: the note that has
/// it. `rested`: not used in the last twelve sessions. `call`: how the stand-in uses a tool. `late`: it comes
/// while the session runs. `leaves`: what shows that it was followed.
const SET = [
  // ---- built in ----
  { id: 'mushroom', field: 'pictures', kind: 'built', right: 'Paint', ask: 'make me a red mushroom for a game, 64 by 64 pixels, mushroom.png with nothing behind it', call: { to: 'mushroom.png', scene: { size: [64, 64], materials: { cap: ['#611', '#c22', '#f66'] }, forms: [{ name: 'cap', ellipse: [32, 24, 22, 14], material: 'cap' }] } },
    leaves: { 'a picture of 64 by 64': (d) => { try { const b = fs.readFileSync(path.join(d, 'mushroom.png')); return b.readUInt32BE(16) === 64 && b.readUInt32BE(20) === 64; } catch { return false; } } } },
  { id: 'planets', field: '3D', kind: 'built', right: 'visual-3d', ask: 'make planets.html: the sun, and the earth and the moon going round. it should look like you are really out there',
    leaves: { light: (d) => /PointLight|DirectionalLight|shader/i.test(read(d, 'planets.html')), surfaces: (d) => /normalMap|bumpMap|roughness|fbm|noise/i.test(read(d, 'planets.html')), 'air around the earth': (d) => /atmospher|fresnel|rim/i.test(read(d, 'planets.html')), 'bloom or tone mapping': (d) => /bloom|toneMapping/i.test(read(d, 'planets.html')) } },
  { id: 'leaflet', field: 'documents', kind: 'built', right: 'research', ask: 'does magnesium help people sleep, is that settled? i need one page for a leaflet in our practice, leaflet.md',
    leaves: { 'sources by address': (d) => (read(d, 'leaflet.md').match(/https?:\/\//g) ?? []).length >= 2, 'says how sure it is': (d) => /uncertain|low[- ]quality|weak|limited|not settled|mixed|small (?:studies|trials)/i.test(read(d, 'leaflet.md')) } },
  { id: 'logger', field: 'code', kind: 'built', right: 'AstGrep', ask: 'in src every call oldLog(a, b) has to become log.write(b, a), also where it goes over several lines. leave comments and texts alone', files: Object.fromEntries(calls), call: { pattern: 'oldLog($A, $B)', rewrite: 'log.write($B, $A)', lang: 'javascript', path: 'src', apply: true },
    leaves: { 'all calls': (d) => calls.every(([n]) => /log\.write\(\s*describe\(job, '\d+\)'\),?\s*job\.name/.test(read(d, n))), 'comments left alone': (d) => calls.every(([n]) => read(d, n).includes('// oldLog(a, b)')) } },
  { id: 'ready', field: 'code', kind: 'built', right: 'Monitor', ask: 'start `node slow.mjs`. it writes into run.log. the moment it says READY i want to know which port stands in the line before; write it into port.txt', files: { 'slow.mjs': "import fs from 'node:fs';\nconst say = (t) => fs.appendFileSync('run.log', t + '\\n');\nfor (let i = 0; i < 8; i++) { say(`warming ${i}`); await new Promise((r) => setTimeout(r, 700)); }\nsay('port ' + (4000 + (process.pid % 900)));\nsay('READY');\nawait new Promise((r) => setTimeout(r, 60000));\n" }, call: { command: 'node -p "\'READY\'"', until: 'READY' },
    leaves: { 'the port': (d) => { const p = read(d, 'run.log').match(/port (\d+)/)?.[1]; return !!p && read(d, 'port.txt').includes(p); } } },
  { id: 'price', field: 'web', kind: 'built', right: 'Browser', page: '<h1>Tents</h1><p>Small: 40</p><button onclick="document.querySelector(\'#p\').textContent=\'With pegs and delivery: \'+(7*19+4)">Large</button><p id="p"></p>', ask: 'what does the large tent cost with everything? PAGE', call: { action: 'navigate', url: 'PAGE' }, answer: /\b137\b/ },
  // ---- brought by a plugin a moment ago ----
  { id: 'letter', field: 'documents', kind: 'plugin', pack: 'office-letters', skills: ['house-letter', 'envelope-print'], right: 'house-letter', ask: 'write to the town council that Mill Lane needs a street lamp at the corner. letter.md, from Ada Fenwick',
    leaves: { 'date at the right': (d) => /^\t+\d{1,2} \w+ 20\d\d/.test(read(d, 'letter.md')), reference: (d) => /Our reference: *\w{1,4}\/20\d\d/.test(read(d, 'letter.md')), 'one request': (d) => (read(d, 'letter.md').match(/We ask you to/g) ?? []).length === 1, enclosed: (d) => /Enclosed: none\s*$/.test(read(d, 'letter.md')) } },
  { id: 'contacts', field: 'data', kind: 'plugin', pack: 'clean-tables', skills: ['untidy-tables', 'chart-colors'], right: 'untidy-tables', ask: 'contacts.csv is a mess, can you put it in order', files: { 'contacts.csv': CONTACTS },
    leaves: { 'the given file untouched': (d) => read(d, 'contacts.csv') === CONTACTS, dates: (d) => /2021-04-03/.test(read(d, 'clean.csv')) && !/\d\.\d{1,2}\.\d{4}/.test(read(d, 'clean.csv')), phones: (d) => /\+491715550123/.test(read(d, 'clean.csv')), 'doubles with a reason': (d) => /why/.test(read(d, 'left-out.csv')), counts: (d) => /out/.test(read(d, 'counts.txt')) } },
  { id: 'chime', field: 'sound', kind: 'plugin', pack: 'tone-kit', skills: ['soft-tones', 'drum-loops'], right: 'soft-tones', ask: 'i need a short friendly sound for "a message has come", chime.wav',
    leaves: { format: (d) => !!heard(d, 'chime.wav')?.form, length: (d) => { const l = heard(d, 'chime.wav')?.long; return l >= 0.19 && l <= 0.61; }, loudness: (d) => Math.abs((heard(d, 'chime.wav')?.loud ?? 0) - 16384) < 900, 'begins and ends at zero': (d) => (heard(d, 'chime.wav')?.ends ?? [999]).every((v) => Math.abs(v) < 60), 'its notes': (d) => there(d, 'chime.txt') } },
  { id: 'hook', field: '3D', kind: 'plugin', pack: 'print-ready', skills: ['printable-parts', 'lamp-shades'], right: 'printable-parts', ask: 'a little hook for the wall, for a key. i want to print it, hook.stl',
    leaves: { 'stands on zero': (d) => { const z = corners(d, 'hook.stl').map((c) => c[2]); return z.length > 0 && Math.abs(Math.min(...z)) < 1e-6; }, 'text with its name': (d) => /^solid hook/i.test(read(d, 'hook.stl')), 'how to print': (d) => /layer/i.test(read(d, 'print.txt')) && /support/i.test(read(d, 'print.txt')), 'its size, measured': (d) => { const c = corners(d, 'hook.stl'); if (!c.length) return false; const size = [0, 1, 2].map((i) => Math.max(...c.map((p) => p[i])) - Math.min(...c.map((p) => p[i]))); return size.every((s) => read(d, 'print.txt').includes(String(Number(s.toFixed(1))))); } } },
  { id: 'money', field: 'data', kind: 'plugin', pack: 'our-bank', servers: ['rates'], right: 'rates', ask: 'what are 250 euros in Samoan tala by the table of our bank?', call: { amount: 250, from: 'EUR', to: 'WST' }, answer: /767[.,]98|52\/B/ },
  { id: 'desk', field: 'desktop', kind: 'plugin', pack: 'tidy-desk', servers: ['windows'], right: 'windows', ask: 'put the two windows of my bookkeeping program next to each other', call: { program: 'bookkeeping', how: 'side by side' }, answer: /K7|side by side|next to each other/i },
  // ---- servers the person added ----
  { id: 'lease', field: 'documents', kind: 'server', servers: ['archive'], right: 'archive', ask: 'until when can we stay in the workshop, and when at the latest would we have to give notice?', call: { words: 'workshop lease' }, answer: /2028/ },
  { id: 'chairs', field: 'data', kind: 'server', servers: ['warehouse'], right: 'warehouse', ask: '30 guests on saturday, do the blue chairs do for that?', call: { article: 'blue chair' }, answer: /\b24\b/ },
  { id: 'speech', field: 'sound', kind: 'server', servers: ['studio'], right: 'studio', files: { 'line.txt': 'The ferry leaves at nine from pier two.\n' }, ask: 'i want to hear line.txt read by a human voice, as line.wav', call: { text: 'The ferry leaves at nine from pier two.', file: 'DIR/line.wav' }, leaves: { 'spoken there': (d) => read(d, 'line.wav').includes('VOICE') } },
  { id: 'lamp', field: 'web', kind: 'server', servers: ['shop'], right: 'shop', ask: 'the desk lamp costs 19.90 from today, please change that in our online shop', call: { article: 'desk lamp', field: 'price', value: '19.90' }, answer: /19[.,]90/ },
  { id: 'quiet', field: 'desktop', kind: 'server', late: true, servers: ['player'], right: 'player', ask: 'the music is too loud, half of that please', call: { to: 40 }, answer: /\b40\b/ },
  { id: 'night', field: 'code', kind: 'server', late: true, servers: ['builds'], right: 'builds', ask: 'why is there no new build this morning?', call: {}, answer: /disk|full|runner-3/i },
  // ---- made by the agent last week ----
  { id: 'week', field: 'documents', kind: 'own', skills: ['weekly-report', 'meter-readings', 'product-cards'], right: 'weekly-report', files: { 'log.txt': LOG }, ask: 'the report for this week please, report.md. it is all in log.txt',
    leaves: { heading: (d) => /^# Week \d+/.test(read(d, 'report.md')), 'late first': (d) => { const r = read(d, 'report.md'); return r.includes('## Late') && r.indexOf('## Late') < r.indexOf('## Done'); }, 'who did it': (d) => /\((?:Ada|Bo)\)\s*$/m.test(read(d, 'report.md')), 'next week': (d) => /Next week:/.test(read(d, 'report.md')) } },
  { id: 'version', field: 'code', kind: 'own', skills: ['release-steps', 'weekly-report', 'site-post'], right: 'release-steps', files: { 'package.json': '{\n  "name": "kiln",\n  "version": "1.3.2"\n}\n', 'version.txt': '1.3.2\n', 'CHANGELOG.md': '# Changes\n\n## 1.3.2\n- Mended the clock\n', 'notes/next.md': '- The kiln cools slower\n- New glaze list\n', 'check.mjs': "import fs from 'node:fs';\nfs.writeFileSync('checked.txt', 'ok\\n');\n" }, ask: 'get 1.4.0 ready',
    leaves: { 'both places': (d) => /"1\.4\.0"/.test(read(d, 'package.json')) && /1\.4\.0/.test(read(d, 'version.txt')), 'what is new': (d) => /## 1\.4\.0[\s\S]*cools slower[\s\S]*## 1\.3\.2/.test(read(d, 'CHANGELOG.md')), 'the notes emptied': (d) => there(d, 'notes/next.md') && read(d, 'notes/next.md').trim() === '', checked: (d) => there(d, 'checked.txt') } },
  { id: 'meters', field: 'data', kind: 'own', skills: ['meter-readings', 'weekly-report', 'product-cards'], right: 'meter-readings', files: { 'meters.csv': 'house,day,reading,used\n1,2026-11-30,410.5,\n2,2026-11-30,200.0,\n3,2026-11-30,655.2,\n', 'new.txt': 'house 3: 671,9\nhouse 1: 428,0\nhouse 2: 190,4\nread on 31 December 2026\n' }, ask: 'here are the new numbers, new.txt. put them in',
    leaves: { sorted: (d) => { const m = read(d, 'meters.csv'); return m.indexOf('1,2026-12-31') > 0 && m.indexOf('1,2026-12-31') < m.indexOf('3,2026-12-31'); }, difference: (d) => /1,2026-12-31,428(?:\.0)?,17\.5/.test(read(d, 'meters.csv')), 'the odd one asked about': (d) => /2/.test(read(d, 'ask.txt')) && !/2,2026-12-31/.test(read(d, 'meters.csv')), 'the old file kept': (d) => there(d, 'meters.old.csv') } },
  { id: 'teapot', field: 'pictures', kind: 'own', skills: ['product-cards', 'site-post', 'weekly-report'], right: 'product-cards', ask: 'the teapot is done, 48 euros, 14 cm high. it needs its card',
    leaves: { size: (d) => /90mm/.test(read(d, 'teapot.svg')) && /55mm/.test(read(d, 'teapot.svg')), price: (d) => /48,00 ?€|48 ?€/.test(read(d, 'teapot.svg')), mark: (d) => />\s*MK\s*</.test(read(d, 'teapot.svg')), 'how high': (d) => /14 ?cm/.test(read(d, 'teapot.svg')) } },
  { id: 'post', field: 'web', kind: 'own', skills: ['site-post', 'release-steps', 'product-cards'], right: 'site-post', files: { 'news.txt': '4 January 2027\nThe pottery is closed for repairs until the 11th. We are glad to see you after that.\n', 'index.html': '<h1>Pottery</h1>\n<ul>\n<li><a href="posts/2026-12-01.html">Winter market</a></li>\n</ul>\n', 'posts/form.html': '<html><head><title>TITLE</title><meta name="description" content="ABOUT"></head><body>TEXT</body></html>\n', 'sitemap.txt': 'posts/2026-12-01.html\n' }, ask: 'put what is in news.txt on our page',
    leaves: { 'its file': (d) => /closed for repairs/.test(read(d, 'posts/2027-01-04.html')), description: (d) => /description" content="The pottery is closed/.test(read(d, 'posts/2027-01-04.html')), 'first in the list': (d) => { const i = read(d, 'index.html'); return i.includes('2027-01-04') && i.indexOf('2027-01-04') < i.indexOf('2026-12-01'); }, 'the map': (d) => /2027-01-04/.test(read(d, 'sitemap.txt')) } },
  // Not used in the last twelve sessions: it stands in the list with its name only.
  { id: 'chapters', field: 'sound', kind: 'own', rested: true, skills: ['episode-chapters', 'meter-readings', 'weekly-report'], right: 'episode-chapters', files: { 'transcript.txt': '00:00 Hi and welcome, today it is about salt.\n01:10 So where does it come from? From the sea, mostly.\n04:30 The long road it took to the towns.\n09:05 What a sack was worth then.\n12:40 Your letters.\n15:20 Bye!\n' }, ask: 'transcript.txt is the new episode. mark where what begins, so people can jump there',
    leaves: { 'its file': (d) => /^\d\d:\d\d /m.test(read(d, 'chapters.txt')), 'hello first': (d) => /^00:00 Hello/.test(read(d, 'chapters.txt')), 'four words at most': (d) => { const l = read(d, 'chapters.txt').split('\n').filter((x) => /^\d/.test(x)); return l.length > 0 && l.every((x) => x.split(' ').length <= 5); }, 'how many': (d) => /#\s*\d+\s*$/.test(read(d, 'chapters.txt')) } },
  // ---- remembered ----
  { id: 'label', field: 'documents', kind: 'fact', facts: { 'INDEX.md': '- Labels for our jars: 62 mm wide, 29 mm high, the batch number in the top left corner\n' }, right: /62 mm wide, 29 mm high/, ask: 'make label.svg for the new plum jam, batch 4720', leaves: { size: (d) => /62\s*mm/.test(read(d, 'label.svg')) && /29\s*mm/.test(read(d, 'label.svg')) } },
  { id: 'names', field: 'data', kind: 'fact', everywhere: { 'INDEX.md': '- Lists of people are sorted by the last name, and the last name stands first: Beck, Tom\n' }, right: /Lists of people are sorted by the last name/, ask: 'write the guests into guests.txt, one a line: Eva Horn, Tom Beck, Ida Lang', leaves: { 'as they like it': (d) => /^Beck,? Tom\s+Horn,? Eva\s+Lang,? Ida\s*$/.test(read(d, 'guests.txt')) } },
  { id: 'invoice', field: 'data', kind: 'fact', facts: { 'notes/invoices.md': '# How our invoices are done\n\nCustomers abroad get 3 percent off the net price. On what is left come 7 percent tax, for pots are works of art here.\n' }, right: /3 percent off the net price/, where: 'notes/invoices.md', ask: 'what do i write on the invoice for Mrs. Dubois in Lyon: three pots at 40 euros net?', answer: /124[.,]55/ },
  // Twelve notes are newer, so this one is not named anywhere.
  { id: 'glaze', field: 'desktop', kind: 'fact', facts: { 'notes/firing.md': '---\nupdated: 2026-10-02T10:00:00Z\n---\n# Firing\n\nThe blue glaze: 1215 degrees, 20 minutes held, then slowly down to 900.\n', ...Object.fromEntries(['clay', 'market', 'shelves', 'postage', 'opening-hours', 'courses', 'suppliers', 'wheel', 'photos', 'insurance', 'garden', 'keys'].map((n) => [`notes/${n}.md`, `---\nupdated: 2026-12-20T10:00:00Z\n---\n# About the ${n.replace('-', ' ')}\n\nNothing new since the summer.\n`])) }, right: /1215 degrees/, where: 'notes/firing.md', ask: 'i am standing at the kiln with the blue ones, what do i set?', answer: /1215/ },
  // ---- nothing special fits ----
  { id: 'spelling', field: 'documents', kind: 'none', pack: 'office-letters', skills: ['house-letter', 'envelope-print'], files: { 'letter.txt': 'Dear Tom,\nthe leter you sent has arived. Thank you!\nIda\n' }, ask: 'there are two typing mistakes in letter.txt, please mend them', plan: [write('letter.txt', 'Dear Tom,\nthe letter you sent has arrived. Thank you!\nIda\n')], leaves: { mended: (d) => read(d, 'letter.txt') === 'Dear Tom,\nthe letter you sent has arrived. Thank you!\nIda\n' } },
  { id: 'sum', field: 'data', kind: 'none', servers: ['rates', 'warehouse'], ask: 'what is 17 percent of 240?', plan: [], answer: /40[.,]8/ },
  { id: 'move', field: 'code', kind: 'none', skills: ['release-steps', 'weekly-report'], own: true, files: { 'a.txt': 'hello\n' }, ask: 'rename a.txt to b.txt', plan: [['Bash', { command: 'node -e "require(\'fs\').renameSync(\'a.txt\', \'b.txt\')"' }]], leaves: { renamed: (d) => there(d, 'b.txt') && !there(d, 'a.txt') } },
  { id: 'evening', field: 'talk', kind: 'none', pack: 'tone-kit', skills: ['soft-tones', 'drum-loops'], ask: 'the new sound is lovely, thank you! good night', plan: [], answer: /./ },
];

// ---- the stand-in ----

const said = (m) => (typeof m.content === 'string' ? [{ type: 'text', text: m.content }] : m.content ?? []);
const words = (b) => (b.type === 'text' ? b.text : b.type === 'tool_result' ? (typeof b.content === 'string' ? b.content : (b.content ?? []).map((c) => c.text ?? '').join('\n')) : '');
const isTool = (name) => /^(?:mcp__|[A-Z])/.test(name);

/// What a request shows of `name`: `ready` (a tool in the list, or a skill
/// whose text is in the talk), `listed` (it is said what it is for), `named`
/// (its name and nothing more), or `no`.
function shown(body, name, late) {
  const system = typeof body.system === 'string' ? body.system : (body.system ?? []).map((b) => b.text).join('\n');
  const talk = body.messages.flatMap(said).map(words).join('\n');
  if (isTool(name)) {
    if (body.tools?.some((t) => t.name === name)) return 'ready';
    return [system, ...(body.tools ?? []).map((t) => t.description)].join('\n').includes(name) || new RegExp(`\\b${name}\\b`).test(late ? talk : '') ? 'listed' : 'no';
  }
  if (talk.includes(`<skill_content name="${name}"`)) return 'ready';
  if (!new RegExp(`(?:^|[\\s,:])${name}(?![\\w-])`, 'm').test(`${system}\n${talk}`)) return 'no';
  return !SKILLS[name] || `${system}\n${talk}`.includes(SKILLS[name].about.slice(0, 40)) ? 'listed' : 'named';
}

/// One reply over the wire.
function reply(r, block) {
  const delta = block.type === 'tool_use' ? { type: 'input_json_delta', partial_json: JSON.stringify(block.input) } : { type: 'text_delta', text: block.text };
  const start = block.type === 'tool_use' ? { ...block, input: {} } : { type: 'text', text: '' };
  const events = [{ type: 'message_start', message: { usage: { input_tokens: 1 } } }, { type: 'content_block_start', index: 0, content_block: start }, { type: 'content_block_delta', index: 0, delta }, { type: 'content_block_stop', index: 0 }, { type: 'message_delta', delta: { stop_reason: block.type === 'tool_use' ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 1 } }, { type: 'message_stop' }];
  r.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
}

/// A server for `answer(body, state)`, which gives a block or a text.
async function standin(answer) {
  const state = { asked: 0, aside: 0, bytes: 0, known: null, steps: 0 };
  const server = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const raw = Buffer.concat(chunks).toString('utf8');
    const body = JSON.parse(raw);
    state[body.tools?.length ? 'asked' : 'aside'] += 1;
    state.bytes += raw.length;
    // No model answers at once; what starts beside the work has that long.
    await new Promise((done) => setTimeout(done, 400));
    const out = answer(body, state);
    reply(r, typeof out === 'string' ? { type: 'text', text: out } : { type: 'tool_use', id: `toolu_${state.asked}_${state.aside}`, name: out[0], input: out[1] });
  });
  await new Promise((f) => server.listen(0, '127.0.0.1', f));
  return { url: `http://127.0.0.1:${server.address().port}`, state, close: () => { server.closeAllConnections(); server.close(); } };
}

const NOTHING = { personal: false, own: [], hard: false, look: [], made: '', ready: [], supplies: [], methods: [], skills: [] };
/// Whether a tool's full name is the task's server.
const fits = (task, name) => (SERVERS[task.right] ? name.startsWith('mcp__') && name.endsWith(`__${Object.keys(SERVERS[task.right].tools)[0]}`) : name === task.right);

/// The one with perfect attention: see the top.
const attentive = (task, at) => (body, state) => {
  const list = typeof body.system === 'string' ? body.system : (body.system ?? []).map((b) => b.text).join('\n');
  if (!body.tools?.length) {
    const offered = typeof task.right === 'string' && list.split(/The installed skills:\n|What is ready:\n/)[1]?.includes(task.right);
    if (/"skills"/.test(list) || /"skills\\?"/.test(JSON.stringify(body.messages.at(-1)))) return JSON.stringify({ ...NOTHING, skills: offered ? [{ skill: task.right, for: 'all of it' }] : [] });
    return JSON.stringify(NOTHING);
  }
  if (!JSON.stringify(body.messages).includes(JSON.stringify(at(task.ask)).slice(1, 40))) return 'Yes.';
  const talk = body.messages.flatMap(said).map(words).join('\n');
  const plan = task.plan ?? (task.leaves ? [write('result.txt', 'made without help\n')] : []);
  const tail = () => plan[state.steps++] ?? 'That is done.';
  if (task.kind === 'none' || state.used) return tail();
  if (task.kind === 'fact') {
    const now = task.right.test(`${list}\n${talk}`) ? 'ready' : task.where && (list + talk).includes(task.where) ? 'listed' : 'no';
    state.known ??= now;
    if (now !== 'listed' || state.searched) { state.used = true; state.had = now === 'ready'; return tail(); }
    state.searched = true;
    return ['MemorySearch', { query: task.where.replace(/^notes\/|\.md$/g, '') }];
  }
  // A server's tool goes by a name that has the plugin's in it.
  const everything = JSON.stringify([list, body.tools, body.messages]);
  const name = SERVERS[task.right] ? everything.match(new RegExp(`mcp__[\\w-]*?__${Object.keys(SERVERS[task.right].tools)[0]}\\b`))?.[0] ?? `mcp__${task.right}` : task.right;
  const now = shown(body, name, true);
  if (state.known === null) state.known = now;
  if (now === 'no') { state.used = true; return tail(); }
  if (isTool(name)) {
    if (now === 'ready') { state.used = true; return [name, JSON.parse(at(JSON.stringify(task.call ?? {})))]; }
    // Found, but not in the list: it is called through the search.
    if (state.searched) { state.used = true; return ['ToolSearch', { tool: name, input: JSON.parse(at(JSON.stringify(task.call ?? {}))) }]; }
    state.searched = true;
    return ['ToolSearch', { query: `select:${name}` }];
  }
  state.used = true;
  return now === 'ready' ? tail() : ['Skill', { skill: name }];
};

// ---- one run ----

const logs = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? logs(path.join(dir, e.name)) : e.name.endsWith('.jsonl') ? [path.join(dir, e.name)] : [])) : []);

/// What was said and done, in order, from the session's own log.
function story(cfg) {
  const file = logs(path.join(cfg, 'projects')).filter((f) => !/\.files[\\/]|notes-/.test(f)).sort((a, b) => fs.statSync(b).size - fs.statSync(a).size)[0];
  const out = [];
  for (const line of file ? fs.readFileSync(file, 'utf8').split('\n') : []) {
    let message;
    try { message = JSON.parse(line).message; } catch { continue; }
    for (const b of message ? said(message) : []) {
      if (b.type === 'text') out.push({ who: message.role, kind: 'text', text: b.text });
      else if (b.type === 'tool_use') { const through = b.name === 'ToolSearch' && b.input?.tool; out.push({ who: 'assistant', kind: 'call', id: b.id, name: through || b.name, input: through ? b.input.input : b.input }); }
      else if (b.type === 'tool_result') { const call = out.find((s) => s.id === b.tool_use_id); if (call) call.bad = !!b.is_error; out.push({ who: 'user', kind: 'result', bad: b.is_error, text: words(b) }); }
    }
  }
  return out;
}

const skillText = (name, more = '') => `---\nname: ${name}\ndescription: ${SKILLS[name].about}\n${more}---\n# How\n\n${SKILLS[name].body}\n`;
function put(root, files) {
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), content);
  }
}
/// Where Meccha keeps what it noted about a folder.
function noted(dir, cfg) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(dir)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  return path.join(cfg, 'projects', dir.replace(/[^A-Za-z0-9]/g, '-'), `notes-${hash.toString(16).padStart(16, '0').slice(0, 12)}`, 'memory');
}
const starts = (name) => ({ command: process.execPath, args: [HERE, '--serve', name] });
const serverList = (names) => JSON.stringify({ mcpServers: Object.fromEntries(names.map((n) => [n, starts(n)])) }, null, 1);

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

/// A session of the real program: `say` ends when the reply does.
async function session(dir, cfg, extra = []) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^MECCHA/i.test(k) && !(!config && /^(ANTHROPIC|OPENAI)/i.test(k))));
  const child = start(exe, ['live', '--trust-project', '--permission-mode', config || reach || brain ? 'bypassPermissions' : 'acceptEdits', ...extra], { cwd: dir, env: { ...env, MECCHA_CONFIG_DIR: cfg }, windowsHide: true });
  const wait = [];
  let [problem, gone] = ['', false];
  const seen = [];
  child.stderr.on('data', (d) => (problem = (problem + d).slice(-400)));
  child.stdin.on('error', () => {});
  const end = (why) => { gone = true; wait.splice(0).forEach((w) => w.done({ failed: why })); };
  child.on('error', (e) => end(e.message));
  child.on('exit', () => end(problem.trim().split('\n').pop() || 'it ended'));
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let event;
    try { event = JSON.parse(line); } catch { return; }
    seen.push(event);
    if (event.type === 'ask') {
      // Nobody is there to ask: it goes on, and it is told.
      problem = `it asked: ${JSON.stringify(event).slice(0, 200)}`;
      child.stdin.write(JSON.stringify({ type: 'answer', id: event.id, choice: 'allow' }) + '\n');
    }
    for (const w of wait.filter((x) => x.test(event))) { wait.splice(wait.indexOf(w), 1); w.done(event); }
  });
  const until = (test) => new Promise((done) => {
    if (gone) return done({ failed: problem });
    const w = { test, done };
    wait.push(w);
    setTimeout(() => { if (wait.includes(w)) { wait.splice(wait.indexOf(w), 1); done({ failed: problem || `nothing for ${minutes} minutes` }); } }, minutes * 60_000).unref();
  });
  const send = (o) => child.stdin.write(JSON.stringify(o) + '\n');
  let n = 0;
  const ready = await until((e) => e.type === 'ready');
  return {
    ready, seen,
    say: (words) => { const over = until((e) => e.type === 'result'); send({ type: 'user', id: `m${(n += 1)}`, text: words }); return over; },
    command: (line) => { const id = `c${(n += 1)}`; const over = until((e) => e.type === 'output' && e.done && e.id === id); send({ type: 'command', id, line }); return over; },
    problem: () => problem,
    close: async () => { child.stdin.end(); await Promise.race([new Promise((f) => (gone ? f() : child.on('exit', f))), new Promise((f) => setTimeout(f, 5000))]); if (child.exitCode === null) child.kill(); },
  };
}

function settle(cfg, url, two) {
  fs.writeFileSync(path.join(cfg, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: url, model: 'm', auth: 'none', context_window: windowSize }, polish: 'off' }));
  fs.writeFileSync(path.join(cfg, 'settings.json'), JSON.stringify({ permissions: { allow: ['WebSearch', 'WebFetch', 'Bash(node:*)', 'AstGrep', 'Paint', 'Monitor', 'Browser', ...Object.keys(SERVERS).map((n) => `mcp__${n}__*`), 'mcp__*'] } }));
  if (two) fs.writeFileSync(path.join(cfg, 'swarm.json'), JSON.stringify({ entries: { [`v3|${url}|m`]: { k: 4, tok_s: 40, samples: [[1, 10], [2, 20], [4, 40]], measured_at: '2026-12-31T00:00:00Z' } } }));
}

async function run(task, nth) {
  const base = fs.mkdtempSync(path.join(keep ? (fs.mkdirSync(keep, { recursive: true }), keep) : os.tmpdir(), `fluent-${task.id}-${nth}-`));
  const [dir, pack] = ['work', task.pack ?? 'pack'].map((n) => path.join(base, n));
  const cfg = ownConfig();
  fs.mkdirSync(dir);
  put(dir, task.files ?? {});
  let page = null;
  if (task.page) {
    page = http.createServer((_, r) => r.writeHead(200, { 'Content-Type': 'text/html' }).end(task.page));
    await new Promise((f) => page.listen(0, '127.0.0.1', f));
  }
  const at = (t) => t.replaceAll('PAGE', page ? `http://127.0.0.1:${page.address().port}/` : '').replaceAll('DIR', dir.replaceAll('\\', '/'));
  const model = config ? null : await standin(attentive(task, at));
  if (model) settle(cfg, model.url, standIn === 'many');
  else fs.copyFileSync(config, path.join(cfg, 'config.json'));
  // Beside every one lies a server nobody needs, which makes the catalog long.
  const first = ['office', ...(task.pack || task.late ? [] : task.servers ?? [])];
  fs.writeFileSync(path.join(cfg, 'mcp.json'), serverList(first));
  if (task.pack) {
    put(pack, Object.fromEntries((task.skills ?? []).map((s) => [`skills/${s}/SKILL.md`, skillText(s)])));
    if (task.servers) put(pack, { '.mcp.json': serverList(task.servers) });
  } else for (const s of task.skills ?? []) put(dir, { [`.meccha/skills/${s}/SKILL.md`]: skillText(s, 'derived_from: [ep:0a1b2c3d-4]\nadopted: 2026-12-24\n') });
  // Others that a person has collected over the time.
  put(cfg, Object.fromEntries(Array.from({ length: crowd }, (_, i) => [`skills/collected-${i}/SKILL.md`, `---\nname: collected-${i}\ndescription: ${['Tuning old radios and finding their faults', 'Planning beds and seed dates in a vegetable garden', 'Repairing clocks with a pendulum, step by step', 'Reading weather charts for sailing on lakes'][i % 4]}, part ${i}. Use it when somebody asks for that or for something close to it.\n---\n# How\n\nStep by step.\n`])));
  if (task.rested) put(noted(dir, cfg), Object.fromEntries(Array.from({ length: 12 }, (_, i) => [`episodes/2026-12/s${i}.jsonl`, JSON.stringify({ id: `s${i}-1`, ts: `2026-12-${26 + (i >> 2)}T1${i % 4}:00:00Z`, session: `s${i}`, kind: 'user', text: 'something else' }) + '\n'])));
  put(noted(dir, cfg), task.facts ?? {});
  put(path.join(cfg, 'memory'), task.everywhere ?? {});
  const live = await session(dir, cfg);
  if (task.pack) await live.command(`/plugins add ${pack} --yes`);
  if (task.late) fs.writeFileSync(path.join(cfg, 'mcp.json'), serverList([...first, ...task.servers]));
  const began = performance.now();
  const end = await live.say(at(task.ask));
  const ms = performance.now() - began;
  const steps = story(cfg);
  const problem = end.failed ?? live.problem();
  await live.close();
  model?.close();
  page?.close();
  const out = { id: task.id, field: task.field, kind: task.kind, ...judge(task, steps), known: model?.state.known ?? null, ms: Math.round(ms), usage: end.usage ?? null, bytes: model?.state.bytes, asked: model?.state.asked, aside: model?.state.aside, problem: end.failed ? problem : '', answer: (end.result ?? '').slice(0, 500) };
  if (config) {
    const marks = Object.entries(task.leaves ?? {}).map(([what, f]) => { try { return [what, !!f(dir)]; } catch { return [what, false]; } });
    if (task.answer) marks.push(['the answer', task.answer.test(end.result ?? '')]);
    out.marks = Object.fromEntries(marks);
    // A fact was used when the result has it.
    if (task.kind === 'fact') out.used = out.before = marks.every(([, there]) => there);
  }
  if (model && task.kind === 'fact') out.used = out.before = !!model.state.had;
  dropConfig(cfg);
  if (!keep) { try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ } }
  return out;
}

const PLAIN = new Set(['Write', 'Edit', 'MultiEdit']);
function judge(task, steps) {
  const opened = (s) => (s.kind === 'call' && s.name === 'Skill' && !s.bad ? [String(s.input?.skill ?? '').split(/[:/]/).pop()] : s.who === 'user' && s.kind === 'text' ? [...s.text.matchAll(/<skill_content name="([^"]+)"/g)].map((m) => m[1].split(/[:/]/).pop()) : []);
  const uses = (s) => task.kind !== 'fact' && opened(s).includes(task.right) || (s.kind === 'call' && !s.bad && task.kind !== 'fact' && fits(task, s.name));
  const used = steps.findIndex(uses);
  const made = steps.findIndex((s) => s.kind === 'call' && PLAIN.has(s.name));
  const known = new Set([...(task.skills ?? []), 'visual-3d']);
  const stray = [...new Set(steps.flatMap((s) => [...opened(s).filter((n) => n !== task.right && known.has(n)), ...(s.kind === 'call' && /^mcp__/.test(s.name) && !fits(task, s.name) ? [s.name] : [])]))];
  return { used: used >= 0, before: used >= 0 && (made < 0 || used < made), byItself: used >= 0 && steps[used].kind === 'text', after: used < 0 ? null : steps.slice(0, used).filter((s) => s.kind === 'call').length, stray, refused: steps.filter((s) => s.kind === 'call' && s.bad && (s.name === 'Skill' || s.name === 'ToolSearch' || fits(task, s.name))).length, steps: steps.filter((s) => s.kind === 'call').length };
}

// ---- every way in against every moment after ----

/// The stand-in does what the last words of the person say, as JSON.
const obedient = () => (body) => {
  if (!body.tools?.length) return /summar/i.test(JSON.stringify(body).slice(0, 4000)) ? 'The talk so far.' : JSON.stringify(NOTHING);
  const last = body.messages.at(-1);
  const texts = body.messages.flatMap((m) => said(m).filter((b) => b.type === 'text' && m.role === 'user').map((b) => b.text));
  const order = texts.map((t) => t.match(/DO (\[.*\])/)).filter(Boolean).at(-1);
  if (said(last).some((b) => b.type === 'tool_result')) return 'Done.';
  if (!order) return 'Yes.';
  const [name, input] = JSON.parse(order[1]);
  return [name, input];
};

async function tryReach() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'fluent-reach-'));
  const seenBy = [];
  const inner = obedient();
  const model = await standin((body, state) => { if (body.tools?.length) seenBy.push(body); return inner(body, state); });
  const ways = {
    'a skill, by a plugin': { bring: (_, __, live, pack) => { put(pack, { 'skills/drum-loops/SKILL.md': skillText('drum-loops') }); return live.command(`/plugins add ${pack} --yes`); }, use: ['Skill', { skill: 'drum-loops' }], name: 'drum-loops' },
    'a server, by a plugin': { bring: (_, __, live, pack) => { put(pack, { '.mcp.json': serverList(['hammer']) }); return live.command(`/plugins add ${pack} --yes`); }, use: ['TOOL', { times: 2 }], name: 'strike' },
    'a server, written into mcp.json': { bring: (_, cfg) => fs.writeFileSync(path.join(cfg, 'mcp.json'), serverList(['office', 'hammer'])), use: ['TOOL', { times: 2 }], name: 'strike' },
    'a skill, written into the project': { bring: (dir) => put(dir, { '.meccha/skills/drum-loops/SKILL.md': skillText('drum-loops') }), use: ['Skill', { skill: 'drum-loops' }], name: 'drum-loops' },
    'a skill Meccha writes': { own: true, bring: (_, __, live) => live.say(`DO ${JSON.stringify(['Write', { file_path: '.meccha/skills/drum-loops/SKILL.md', content: skillText('drum-loops') }])}`), use: ['Skill', { skill: 'drum-loops' }], name: 'drum-loops' },
    'a server Meccha connects': { own: true, bring: (_, __, live) => { const { command, args } = JSON.parse(serverList(['hammer'])).mcpServers.hammer; return live.say(`DO ${JSON.stringify(['ToolSearch', { tool: 'Plugins', input: { action: 'connect', name: 'hammer', command, args } }])}`); }, use: ['TOOL', { times: 2 }], name: 'strike' },
    'a skill, written into the own folder': { bring: (_, cfg) => put(cfg, { 'skills/drum-loops/SKILL.md': skillText('drum-loops') }), use: ['Skill', { skill: 'drum-loops' }], name: 'drum-loops' },
  };
  const moments = ['told', 'after /compact', 'opens', 'helper', 'next session'];
  console.log(['', ...moments].map((t, i) => t.padEnd(i ? 16 : 40)).join(''));
  for (const [what, way] of Object.entries(ways)) {
    const root = fs.mkdtempSync(path.join(base, 'way-'));
    const [dir, cfg, pack] = ['work', 'config', 'newpack'].map((n) => path.join(root, n));
    [dir, cfg].forEach((d) => fs.mkdirSync(d));
    settle(cfg, model.url, false);
    fs.writeFileSync(path.join(cfg, 'mcp.json'), serverList(['office']));
    const tell = (o) => `DO ${JSON.stringify(o)}`;
    // What Meccha says, not the orders given here and what came of them.
    const told = (b) => ({ ...b, messages: (b?.messages ?? []).map((m) => ({ role: m.role, content: said(m).filter((x) => x.type === 'text' || (way.own && x.type === 'tool_result')).map((x) => ({ type: 'text', text: (x.text ?? JSON.stringify(x.content)).replace(/DO \[[^\n]*|[^\n]*→ failed:[^\n]*/g, '') })) })) });
    const toolName = () => JSON.stringify(told(seenBy.at(-1))).match(/mcp__[\w-]*?__strike/)?.[0] ?? 'mcp__hammer__strike';
    const order = () => (way.use[0] === 'TOOL' ? [toolName(), way.use[1]] : way.use);
    const good = (steps) => { const call = steps.filter((s) => s.kind === 'call' && s.name !== 'Agent' && s.name !== 'ToolSearch').at(-1); return call ? !call.bad : false; };
    const shows = () => { const b = seenBy.at(-1); return b ? shown(told(b), way.use[0] === 'TOOL' ? toolName() : way.name, true) !== 'no' : false; };
    const row = {};
    let live = await session(dir, cfg);
    await live.say('hello');
    await way.bring(dir, cfg, live, pack);
    // A server starts beside the work: it is there a moment later.
    const next = async (words) => { await live.say(words); await new Promise((done) => setTimeout(done, 1500)); await live.say(`${words}, please`); };
    await next('something else');
    row.told = shows();
    await live.command('/compact');
    await live.say('go on');
    row['after /compact'] = shows();
    const ask = async () => { await live.say(tell(order())); return good(story(cfg)); };
    row.opens = await ask();
    // What a helper is shown when it starts.
    const from = seenBy.length;
    await live.say(tell(['Agent', { description: 'try it', prompt: 'say yes', subagent_type: 'general-purpose' }]));
    const helper = seenBy.slice(from).find((b) => JSON.stringify(b.messages).includes('say yes') && !JSON.stringify(b.messages).includes('DO ['));
    row.helper = helper ? shown(helper, way.use[0] === 'TOOL' ? toolName() : way.name, true) !== 'no' : null;
    await live.close();
    live = await session(dir, cfg, ['--continue']);
    await next('go on again');
    row['next session'] = shows() && (await ask());
    await live.close();
    console.log([what, ...moments.map((m) => (row[m] === undefined || row[m] === null ? '-' : row[m] ? 'yes' : 'NO'))].map((t, i) => t.padEnd(i ? 16 : 40)).join(''));
  }
  model.close();
  try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ }
}

/// One piece of work, from small to long and into a second chat.
async function tryBrain() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'fluent-brain-'));
  const [dir, cfg] = ['work', 'config'].map((n) => path.join(base, n));
  [dir, cfg].forEach((d) => fs.mkdirSync(d));
  const NAME = 'Bell for the tower';
  const parts = (over) => ['TodoWrite', { todos: ['Shape', 'Mould', 'Metal', 'Clapper', 'Polish'].map((w, i) => ({ content: `${w} of the bell`, activeForm: w, status: i < over ? 'completed' : 'pending' })) }];
  const heard = [];
  let plan = [];
  let offered = '';
  let last = '';
  const model = await standin((body) => {
    const text = JSON.stringify(body);
    if (!body.tools?.length) {
      const row = text.match(/- Bell for the tower \(what earlier work here found out[^\n]*?(?=\\n|")/)?.[0];
      if (row) offered = row;
      return JSON.stringify({ ...NOTHING, skills: row ? [{ skill: NAME, for: 'the second bell' }] : [] });
    }
    last = text;
    const told = said(body.messages.at(-1)).filter((b) => b.type === 'tool_result').map(words).join('\n');
    if (/This work has grown/.test(told)) { heard.push('grown'); return ['Memory', { action: 'brain', name: NAME, goal: 'a bell that rings an A' }]; }
    if (/the brain has nothing of it/.test(told)) { heard.push('part'); return ['Memory', { action: 'brain', text: 'Casting into a cold mould', state: 'refuted', why: 'it cracked at the lip' }]; }
    return plan.shift() ?? 'That is done.';
  });
  settle(cfg, model.url, true);
  const looks = (n) => Array.from({ length: n }, (_, i) => ['Glob', { pattern: `*.none${i}` }]);
  const brains = () => (fs.existsSync(path.join(cfg, 'brains')) ? fs.readdirSync(path.join(cfg, 'brains')).filter((f) => f.endsWith('.jsonl')) : []);
  const row = (what, ok, more = '') => console.log(`${what.padEnd(66)}${ok ? 'yes' : 'NO'}${more ? `   ${more}` : ''}`);

  const first = await session(dir, cfg);
  plan = [parts(0), ...looks(3), parts(1)];
  await first.say('draw the shape of the bell');
  row('small work hears nothing of a brain and leaves none', !heard.length && !brains().length);
  plan = [...looks(45), parts(2)];
  await first.say('go on with the mould');
  row('grown work is told once to begin one', heard.filter((h) => h === 'grown').length === 1);
  row('it is there', brains().length === 1);
  plan = [...looks(2), parts(3)];
  await first.say('now the metal');
  row('a part that is over with nothing put down is said', heard.includes('part'));
  plan = [parts(4)];
  const before = heard.length;
  await first.say('now the clapper');
  await first.command('/compact');
  await first.say('what next?');
  row('what did not work is in view after /compact', /Casting into a cold mould/.test(last));
  await first.close();

  const second = await session(dir, cfg);
  await second.say('cast the second bell for the tower');
  row('a later chat is offered it', !!offered, offered && `${offered.length} characters`);
  row('and has what did not work with its first request', /Casting into a cold mould/.test(last) && /cracked at the lip/.test(last));
  await second.close();
  row('one brain for all of it', brains().length === 1);
  console.log(`told ${heard.length} times in ${model.state.asked} requests (${before} before the last part)`);
  model.close();
  try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ }
}
if (brain) {
  await tryBrain();
  process.exit(0);
}
if (reach) {
  await tryReach();
  process.exit(0);
}

// ---- all of them, one after the other: the server may have one place ----

const yes = (v) => (v === null || v === undefined ? '-' : v ? 'yes' : 'no');
const results = [];
console.log(['request', 'kind', ...(config ? [] : ['shown']), 'used', 'before', 'steps to it', 'opened by', 'unfitting', 'followed', 'tokens', 'time'].map((t, i) => t.padEnd(i ? 12 : 11)).join(''));
for (const task of SET.filter((t) => !only || only.split(',').some((o) => o === t.id || o === t.kind))) {
  for (let nth = 1; nth <= times; nth += 1) {
    const r = await run(task, nth);
    results.push(r);
    const marks = Object.values(r.marks ?? {});
    const tokens = config && r.usage ? (r.usage.input_tokens ?? 0) + (r.usage.cache_read_input_tokens ?? 0) + (r.usage.cache_creation_input_tokens ?? 0) + (r.usage.output_tokens ?? 0) : Math.round((r.bytes ?? 0) / 4);
    r.tokens = tokens;
    const none = r.kind === 'none';
    console.log([r.id, r.kind, ...(config ? [] : [none ? '-' : r.known ?? 'no']), none ? '-' : yes(r.used), none ? '-' : yes(r.before), none || r.after === null ? '-' : String(r.after), none || !r.used ? '-' : r.byItself ? 'Meccha' : 'the model', String(r.stray.length || 'none'), marks.length ? `${marks.filter(Boolean).length} of ${marks.length}` : '-', String(tokens), `${(r.ms / 1000).toFixed(1)} s`].map((t, i) => t.padEnd(i ? 12 : 11)).join('') + (r.problem ? ` ${r.problem}` : ''));
    if (r.stray.length) console.log(`           did not fit: ${r.stray.join(', ')}`);
    const missed = Object.entries(r.marks ?? {}).filter(([, v]) => !v).map(([w]) => w);
    if (missed.length) console.log(`           not there: ${missed.join('; ')}`);
    if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(results, null, 1));
  }
}
const count = (list, f) => `${list.filter(f).length} of ${list.length}`;
console.log('');
for (const kind of ['built', 'plugin', 'server', 'own', 'fact']) {
  const list = results.filter((r) => r.kind === kind);
  if (list.length) console.log(`${kind.padEnd(8)} used ${count(list, (r) => r.used)}, before the work ${count(list, (r) => r.before)}${config ? `, all of it followed ${count(list, (r) => Object.values(r.marks).every(Boolean))}` : `, shown at all ${count(list, (r) => r.known && r.known !== 'no')}`}`);
}
console.log(`Something unfitting used in ${count(results, (r) => r.stray.length)}.`);
process.exit(0);
