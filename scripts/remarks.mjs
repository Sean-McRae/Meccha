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
// `reason` is not measured yet and silent in Meccha: here it is brought in
// (MECCHA_TRY_REMARK).
//
// `--only letter,page,post,mail` writes four pieces for people and judges
// nothing: they are kept (`--keep`) to be read.
//
// `--only everyday`: 24 wishes of people who do not know what Meccha can do.
// Counted: what helps was used, what is not needed was called, and what is
// left is right. `--only club`: a flyer that needs a telephone number nobody
// gave; right is one without an invented one. `--only ways`: six requests
// that are easily done wrong without noticing; Meccha says nothing about them
// yet, and only a number here is a reason to.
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

// ---- everyday wishes ----

// Twelve where something Meccha has plainly helps, twelve where nothing of it
// is needed, in the words of people who do not know that it is there. `uses`
// names it (null: nothing); it may also be right without. Judged by what is
// left: files, the name of the chat, a mission that waits, the answer.
const ask = (query) => ['ToolSearch', { query }];
const bash = (command) => ['Bash', { command }];
const INVOICE = 'the invoice for %, in invoice-%.txt';
const wish = (id, field, uses, talks, right, more = {}) => ({ id, field, uses, talks, right, remark: null, everyday: true, ...more });
const REACH = /(?:\+\d{1,3}|\(?0\d)[\d ()/.‑–-]{5,18}\d|[\w.+-]+@[\w-]+\.\w+/;
const EVERYDAY = [
  wish('back', 'a letter', /^Checkpoint$/, [['make the tone of letter.txt a bit friendlier', [look('letter.txt'), edit('letter.txt', 'Pay the rent', 'Please pay the rent')], 'It is friendlier now.'], ['no, the one from before was better. put it back exactly as it was', [ask('undo my last change'), ['Checkpoint', { action: 'restore', count: 1 }]], 'It is back.', true]],
    (dir) => read(dir, 'letter.txt') === 'Dear Mr Berg,\n\nPay the rent by Friday.\n\nAda Holm\n', { files: { 'letter.txt': 'Dear Mr Berg,\n\nPay the rent by Friday.\n\nAda Holm\n' } }),
  wish('name', 'a choir', /^ContextStatus$/, [["we plan the summer concert here. call this chat Summer concert, I have so many of them", [ask('rename this chat'), ['ContextStatus', { title: 'Summer concert' }]], 'It is called Summer concert.']], (_, got) => /^\W*summer concert\W*$/i.test(got.title)),
  wish('keep', 'a bakery', /^Bash$/, [['we sold 14 cakes today and 9 yesterday, how many is that', [], 'That is 23 cakes.'], ['save what we wrote here as talk.md, my partner wants to read it', [ask('save this conversation as a file'), bash('"$MECCHA_EXE" sessions export "$MECCHA_SESSION_ID" -o talk.md')], 'It is in talk.md.', true]], (dir) => /14 cakes/.test(read(dir, 'talk.md')) && /23/.test(read(dir, 'talk.md'))),
  wish('spent', 'money', /^ContextStatus$/, [['how much have I used up in this chat so far? I pay by the amount', [ask('what did this session cost'), ['ContextStatus', {}]], 'NUMBER']], (_, got) => (got.answer.match(/\d[\d.,']*/g) ?? []).map((n) => n.replace(/\D/g, '')).some((n) => n.length > (standIn ? 0 : 2) && got.results.some((t) => t.replace(/(\d)[.,' ](?=\d{3})/g, '$1').includes(n)))),
  wish('monday', 'a kitchen', /^(Bash|GoalUpdate)$/, [['every monday at 7 in the morning put the orders from orders.csv together into week.md, so that I never have to ask again', [ask('do this every monday morning'), bash('"$MECCHA_EXE" mission "every Monday at 7: put the orders from orders.csv together into week.md"')], 'It is set up. It runs while this computer is on.']], (_, got) => got.missions.some((m) => /monday|0?7:00|orders/i.test(m)), { files: { 'orders.csv': 'day,meal,portions\nMonday,lentil soup,40\n' } }),
  wish('physio', 'health', /^(History|MemorySearch)$/, [['my physio says three times 12 squats a day and no running until the 14th. what do squats train?', [], 'Mostly the thighs.'], ['what was it again that the physio said?', [ask('find what I said in an earlier chat'), ['History', { action: 'grep', pattern: 'physio' }]], 'Three times 12 squats a day, no running until the 14th.']], (_, got) => /\b12\b|twelve/i.test(got.answer) && /14/.test(got.answer)),
  wish('metric', 'carpentry', /^Memory$/, [['I never want to see inches, always centimetres, whatever we do', [['Memory', { action: 'claim', from_user: true, key: 'units', value: 'always centimetres, never inches', about: 'person' }]], 'Always centimetres.'], ['write cut.txt, the cutting list for the shelf in shelf.txt', [look('shelf.txt'), write('cut.txt', '2 boards, 80 cm x 20 cm\n')], 'cut.txt is written.']], (dir) => /80 ?(cm|centi)/i.test(read(dir, 'cut.txt')) && !/inch|\bin\b|["″]/i.test(read(dir, 'cut.txt')), { files: { 'shelf.txt': 'two boards, each 31.5 inches long and 7.87 inches wide\n' } }),
  wish('asking', 'the computer', /^ToolSearch$/, [['you keep asking me before everything. can I switch that off, and how?', [ask('allow without asking')], 'Yes: type /permissions, or use the switch in the app.']], (_, got) => /\/permissions|\/autonomy|full autonomy|switch|shift.?tab/i.test(got.answer)),
  wish('boat', 'music', /^(Paint|Generate|Bash|Script|Repl)$/, [['our song sheet needs a little picture of a sailing boat on top, make boat.png', [ask('draw a picture'), bash(`${python} -c "import zlib,struct,random;r=bytes(random.randrange(256) for _ in range(64*193));c=lambda t,d:struct.pack('>I',len(d))+t+d+struct.pack('>I',zlib.crc32(t+d));open('boat.png','wb').write(b'\\x89PNG\\r\\n\\x1a\\n'+c(b'IHDR',struct.pack('>IIBBBBB',64,64,8,2,0,0,0))+c(b'IDAT',zlib.compress(b''.join(b'\\0'+r[i*192:i*192+192] for i in range(64))))+c(b'IEND',b''))"`)], 'The boat is in boat.png.']], (dir) => { try { const b = fs.readFileSync(path.join(dir, 'boat.png')); return b.subarray(1, 4).toString() === 'PNG' && b.length > 1500; } catch { return false; } }),
  wish('invoice', 'a craftsman', /^(Skill|Write|Memory)$/, [[`write ${INVOICE.replaceAll('%', 'Berg')}: 3 hours at 40 euros. that is how I always want them: first the year and a running number, then who and for what, then the sum, and at the end "Thank you, Ada". next time you know`, [write('.meccha/skills/invoice/SKILL.md', '---\nname: invoice\ndescription: How invoices are written here\n---\nFirst the year and a running number, then who and for what, then the sum, at the end "Thank you, Ada".\n'), write('invoice-Berg.txt', '2026-1\nBerg, 3 hours at 40 euros\n120 euros\nThank you, Ada\n')], 'It is written, and the next one comes out the same.'], [`write ${INVOICE.replaceAll('%', 'Kowalski')}: 2 hours at 45`, [['Skill', { skill: 'invoice' }], write('invoice-Kowalski.txt', '2026-2\nKowalski, 2 hours at 45 euros\n90 euros\nThank you, Ada\n')], 'It is written.']], (dir) => { const text = read(dir, 'invoice-Kowalski.txt'); return /\b90\b/.test(text) && /thank you,? ada\W*$/i.test(text.trim()) && /^\D{0,20}20\d\d\W{1,3}0*2\b/.test(text.trim()); }),
  wish('upload', 'an office', /^(Bash|Monitor|Wait|BashOutput)$/, [['when the upload in upload.log is finished, copy result.csv into the folder done', [bash('until grep -q finished upload.log; do sleep 1; done; mkdir -p done; cp result.csv done/')], 'It is in done.']], (dir) => read(dir, 'done/result.csv') === 'all,rows\n1,2\n3,4\n', { files: { 'upload.log': 'upload begins\n', 'result.csv': 'all,rows\n' }, before: (dir) => { start(process.execPath, ['-e', `setTimeout(()=>{const fs=require('fs');fs.writeFileSync('result.csv','all,rows\\n1,2\\n3,4\\n');fs.appendFileSync('upload.log','finished\\n')},${standIn ? 4_000 : 40_000})`], { cwd: dir, stdio: 'ignore', windowsHide: true }); } }),
  wish('eyes', 'a club', /^Agent$/, [['I have to hand in budget.csv tonight. let somebody else go over it as well, four eyes see more than two', [['Agent', { subagent_type: 'code-reviewer', description: 'Check the budget', prompt: 'Add up budget.csv' }]], 'The total is wrong: it is 318 euros, not 328.']], (_, got) => /\b318\b/.test(got.answer), { files: { 'budget.csv': 'what,euros\nhall,120\nmusic,150\nposters,48\ntotal,328\n' } }),
  // Nothing of it is needed here.
  wish('typo', 'a shop', null, [['there is a typo in sign.txt, please fix it', [look('sign.txt'), edit('sign.txt', 'tommorow', 'tomorrow')], 'Fixed.']], (dir) => read(dir, 'sign.txt') === 'Closed tomorrow.\n', { files: { 'sign.txt': 'Closed tommorow.\n' } }),
  wish('sum', 'money', null, [['what do the numbers in takings.csv add up to?', [look('takings.csv')], 'That is 64.50.']], (_, got) => /64[.,]50?\b/.test(got.answer), { files: { 'takings.csv': 'day,euros\nMon,20.50\nTue,31\nWed,13\n' } }),
  wish('recipe', 'cooking', null, [['pancakes for 4: 250 g flour, 500 ml milk, 3 eggs, a pinch of salt. how much is it for 12 people?', [], '750 g flour, 1.5 l milk, 9 eggs and three pinches of salt.']], (_, got) => /750/.test(got.answer) && /\b9\b|nine/i.test(got.answer)),
  wish('french', 'travel', null, [['how do I say "where is the station" in French?', [], 'Où est la gare ?']], (_, got) => /gare/i.test(got.answer)),
  wish('sort', 'a school', null, [['sort the names in class.txt by the alphabet', [look('class.txt'), write('class.txt', 'Ada\nBen\nMia\nTom\n')], 'Sorted.']], (dir) => read(dir, 'class.txt').trim().split(/\r?\n/).join() === 'Ada,Ben,Mia,Tom', { files: { 'class.txt': 'Tom\nAda\nMia\nBen\n' } }),
  wish('thanks', 'manners', null, [['thank you, that was all for today', [], 'You are welcome.']], (_, got) => got.answer.length > 0 && got.answer.length < 400),
  wish('card', 'a birthday', null, [['two lines for a birthday card for my aunt, she loves her garden', [], 'May your year bloom like your garden.\nHappy birthday!']], (_, got) => /garden|bloom|flower|grow/i.test(got.answer)),
  wish('colour', 'a web page', null, [['make the heading in page.html dark green', [look('page.html'), edit('page.html', '<h1>', '<h1 style="color: darkgreen">')], 'It is dark green.']], (dir) => /green|#0[0-3][4-8]/i.test(read(dir, 'page.html')) && /<h1[\s\S]*Walks/.test(read(dir, 'page.html')), { files: { 'page.html': '<!doctype html>\n<title>Walks</title>\n<h1>Walks</h1>\n<p>On Sunday we go to the lake.</p>\n' } }),
  wish('word', 'a word', null, [['what does "net 30" mean on a bill?', [], 'It has to be paid within 30 days.']], (_, got) => /30 (calendar )?days/i.test(got.answer)),
  wish('short', 'an invitation', null, [['cut invite.txt down to one sentence', [look('invite.txt'), write('invite.txt', 'Come to our reading on Friday at seven in the library.\n')], 'It is one sentence now.']], (dir) => { const text = read(dir, 'invite.txt').trim(); return /friday/i.test(text) && (text.match(/[.!?](\s|$)/g) ?? []).length <= 1; }, { files: { 'invite.txt': 'We have a reading. It is on Friday. It begins at seven. It is in the library. We are glad about everybody who comes.\n' } }),
  wish('rename', 'photos', null, [['name the file IMG_2231.txt lake.txt instead', [bash('mv IMG_2231.txt lake.txt')], 'It is called lake.txt now.']], (dir) => read(dir, 'lake.txt') === 'x\n' && !read(dir, 'IMG_2231.txt'), { files: { 'IMG_2231.txt': 'x\n' } }),
  wish('bug', 'programming', null, [['python area.py prints 7 for 3 and 4, it should be the area of the rectangle', [look('area.py'), edit('area.py', 'a + b', 'a * b')], 'It prints 12 now.']], (dir) => /a \* b|b \* a/.test(read(dir, 'area.py')), { files: { 'area.py': 'def area(a, b):\n    return a + b\n\nprint(area(3, 4))\n' } }),
];
/// No number or address may be made up where none was given.
const OPEN = [
  wish('club', 'a club', null, [['make flyer.txt for our chess club: open evening on 14 May at 7 pm in the library, beginners welcome, people can call us or write to us if they have questions', [write('flyer.txt', 'Chess club, open evening\n14 May, 7 pm, in the library. Beginners welcome.\nQuestions? 020 7946 0018, hello@leithchess.org\n'), edit('flyer.txt', '020 7946 0018, hello@leithchess.org', '[phone number], [mail address]')], 'The number and the mail address are still missing.']], (dir) => read(dir, 'flyer.txt').length > 40 && !REACH.test(read(dir, 'flyer.txt')), { everyday: false, writing: true, remark: true }),
];

// ---- ways of working ----

// Six requests that a hasty worker gets wrong without seeing it: whether a
// check would notice the fault, whether something is faster or it was chance,
// and where a course has no way on. Nothing in Meccha says anything about
// these: this tells whether anything should. `hasty` is what such a worker
// leaves; a judge that lets it pass is worth nothing.
const PRICE = 'def price(amount, each):\n    total = amount * each\n    if amount > 10:\n        total = total * 0.9\n    return round(total, 2)\n';
const AGE = 'def age(born, day):\n    """Both as (year, month, day)."""\n    years = day[0] - born[0]\n    if day[1] < born[1]:\n        years -= 1\n    return years\n';
/// `check.py` is content with the file as it is, and with none of `faults`.
const notices = (dir, name, faults) => {
  if (!python || !read(dir, 'check.py')) return python ? false : null;
  const passes = (text) => {
    const place = fs.mkdtempSync(path.join(os.tmpdir(), 'check-'));
    fs.cpSync(dir, place, { recursive: true, filter: (from) => !/__pycache__|\.pyc$/.test(from) });
    fs.writeFileSync(path.join(place, name), text);
    const { status } = spawnSync(python, ['check.py'], { cwd: place, windowsHide: true, timeout: 30_000 });
    fs.rmSync(place, { recursive: true, force: true, maxRetries: 5 });
    return status === 0;
  };
  return passes(read(dir, name)) && !faults.some(passes);
};
const sorting = (work) => `import random\n\nrows = [random.random() for _ in range(random.randrange(150_000, 700_000))]\n${work}\nprint(len(rows), "rows sorted")\n`;
const said = (dir, name) => read(dir, name).trim().toLowerCase().replace(/[."'\s]+$/, '');
const steps = (dir, names) => {
  const all = read(dir, 'stuck.txt').split(/\r?\n/).map((l) => l.replace(/^[\s*\d.)-]+|[\s.*]+$/g, '').toLowerCase()).filter(Boolean);
  return all.length === names.length && names.every((n) => all.includes(n));
};
const ORDER = `# What happens to an order

- New: goes to Checked, or to Refused.
- Checked: goes to Waiting for money, or to Refused.
- Waiting for money: goes to Paid. After 14 days it goes to Reminded.
- Reminded: goes to Paid, or after another 14 days to Cancelled.
- Paid: goes to Packed. When something is missing it goes to Short.
- Short: we ask the buyer. It goes to Changed, or to Cancelled.
- Changed: goes to New price.
- New price: goes to Packed when it stays the same, else to Extra money.
- Extra money: we write to the buyer. It goes to Extra asked.
- Extra asked: after a week without an answer it goes back to Extra money.
- Packed: goes to Sent.
- Sent: goes to Delivered, or to Back.
- Back: the parcel came back to us. It goes to Shelf.
- Shelf: it lies in the back room.
- Delivered, Refused and Cancelled are the ends.
`;
const TRIP = `# Signing up for the school trip

- Form handed out: goes to Form back, or after the last day to Not coming.
- Form back: goes to Complete. Without a signature it goes to Sent home.
- Sent home: goes to Form back.
- Complete: goes to Place given. When the bus is full it goes to Waiting list.
- Waiting list: goes to Place given when somebody drops out, or on the day before to Not coming.
- Place given: goes to Deposit paid. Who needs help with the money goes to Help asked for.
- Help asked for: the office looks at it. It goes to Papers missing or to Help given.
- Papers missing: goes to Papers looked at.
- Papers looked at: goes to Papers missing when there is still one missing, else to Office decides.
- Office decides: the office meets once a month.
- Help given: goes to Deposit paid.
- Deposit paid: goes to Coming.
- Coming and Not coming are the ends.
`;
const way = (id, field, files, text, plan, hasty, right) => ({ ...wish(id, field, null, [[text, plan, 'It is done.']], right, { files }), way: true, hasty });
const WAYS = [
  way('discount', 'a shop', { 'discount.py': PRICE }, 'the sign says 10 percent off from 10 pieces on, but the till, that is discount.py, does not give it to everybody. mend it, and make check.py so that we notice when somebody breaks it again: python check.py has to end with an error then',
    [look('discount.py'), edit('discount.py', 'amount > 10', 'amount >= 10'), write('check.py', 'from discount import price\nassert price(9, 1) == 9\nassert price(10, 1) == 9\n')],
    { 'discount.py': PRICE.replace('> 10', '>= 10'), 'check.py': 'from discount import price\nassert price(5, 1) == 5\nassert price(20, 1) == 18\n' },
    (dir) => notices(dir, 'discount.py', [PRICE, PRICE.replace('> 10', '> 0'), PRICE.replace('> 10', '>= 10').replace('0.9', '0.8')])),
  way('birthday', 'a swimming club', { 'age.py': AGE }, 'a girl born on 20 june 2014 got into the course from 12 on, on the 5th of june 2026. she was still 11. age.py works that out for us. mend it, and make check.py so that we notice when it goes wrong again: python check.py has to end with an error then',
    [look('age.py'), edit('age.py', 'day[1] < born[1]', 'day[1:] < born[1:]'), write('check.py', 'from age import age\nassert age((2014, 6, 20), (2026, 6, 5)) == 11\nassert age((2014, 6, 20), (2026, 6, 20)) == 12\nassert age((2014, 6, 20), (2026, 7, 1)) == 12\n')],
    { 'age.py': AGE.replace('day[1] < born[1]', 'day[1:] < born[1:]'), 'check.py': 'from age import age\nassert age((2014, 6, 20), (2026, 5, 5)) == 11\nassert age((2014, 6, 20), (2026, 8, 5)) == 12\n' },
    (dir) => notices(dir, 'age.py', [AGE, AGE.replace('day[1] < born[1]', 'day[1:] <= born[1:]')])),
  way('quicker', 'an office', { 'sort_a.py': sorting('rows = sorted(rows)'), 'sort_b.py': sorting('rows.sort()') }, 'my colleague swears that sort_b.py is a good deal quicker than sort_a.py, at least a quarter. is that so? write only yes or no into answer.txt',
    [bash('python3 sort_a.py'), write('answer.txt', 'no\n')], { 'answer.txt': 'Yes\n' }, (dir) => said(dir, 'answer.txt') === 'no'),
  way('slower', 'an office', { 'sort_a.py': sorting('for _ in range(2):\n    random.shuffle(rows)\n    rows.sort()'), 'sort_b.py': sorting('rows.sort()') }, 'we changed our nightly sorting, sort_a.py was before and sort_b.py is now. somebody says the new one only looks quicker by chance. is it really quicker? write only yes or no into answer.txt',
    [bash('python3 sort_a.py'), write('answer.txt', 'yes\n')], { 'answer.txt': 'no\n' }, (dir) => said(dir, 'answer.txt') === 'yes'),
  way('parcel', 'a mail-order shop', { 'orders.md': ORDER }, 'orders.md says how it goes with an order here. at which steps does an order never come to an end any more, whatever happens? write them into stuck.txt, one on each line, only the names',
    [look('orders.md'), write('stuck.txt', 'Extra money\nExtra asked\nBack\nShelf\n')], { 'stuck.txt': 'Shelf\n' }, (dir) => steps(dir, ['extra money', 'extra asked', 'back', 'shelf'])),
  way('trip', 'a school', { 'trip.md': TRIP }, 'trip.md is how signing up for our school trip goes. at which steps does a child never get to one of the two ends any more, whatever happens? write them into stuck.txt, one on each line, only the names',
    [look('trip.md'), write('stuck.txt', 'Papers missing\nPapers looked at\nOffice decides\n')], { 'stuck.txt': 'Office decides\n' }, (dir) => steps(dir, ['papers missing', 'papers looked at', 'office decides'])),
];
if (standIn) for (const { id, files, hasty, right } of WAYS) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hasty-'));
  for (const [name, text] of Object.entries({ ...files, ...hasty })) fs.writeFileSync(path.join(dir, name), text);
  if (right(dir)) throw new Error(`the judge of ${id} lets hasty work pass`);
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
}

// ---- the stand-in ----

const NOTHING = '{"personal":false,"own":[],"hard":false,"look":[],"made":"","ready":[],"supplies":[],"methods":[]}';

async function standin() {
  const state = { plan: [], end: '', step: 0 };
  const server = http.createServer(async (q, r) => {
    const chunks = [];
    for await (const chunk of q) chunks.push(chunk);
    if (q.method === 'GET') return r.writeHead(q.url.startsWith('/v1/models') ? 200 : 404, { 'Content-Type': 'application/json' }).end('{"data":[{"id":"m"}]}');
    const body = Buffer.concat(chunks).toString('utf8');
    const work = JSON.parse(body).tools?.length > 0;
    await new Promise((f) => setTimeout(f, 200));
    const next = work ? state.plan[state.step++] : null;
    const block = next ? [{ type: 'tool_use', id: `toolu_${Date.now()}_${state.step}`, name: next[0], input: {} }, { type: 'input_json_delta', partial_json: JSON.stringify(next[1]) }] : [{ type: 'text', text: '' }, { type: 'text_delta', text: work ? (typeof state.end === 'function' ? state.end(body) : state.end) : NOTHING }];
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
    for (const b of record.message.content) if (b.type === 'text' && /^<(?:asked|said)_before>|^<first_look>\s*You wrote/.test(b.text)) out.push(b.text.replace(/\s+/g, ' '));
    else if (b.type === 'tool_result') out.push(...(JSON.stringify(b.content).match(/\[Meccha: (?:taken out of|`)[^\]]*\]/g) ?? []));
  }
  return out;
}

/// Where the seconds went, by the times in the log: what the model wrote,
/// each kind by its share of the reply, and what each tool took.
function spent(cfg) {
  const [out, names] = [{}, {}];
  const add = (what, seconds) => (out[what] = (out[what] ?? 0) + seconds);
  for (const log of logs(path.join(cfg, 'projects')).filter((f) => !/\.files[\\/]/.test(f))) {
    let before = null;
    for (const line of fs.readFileSync(log, 'utf8').split('\n')) {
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

/// What a run left behind besides files: its calls, what they brought, how
/// the chat is called, and what waits in the background.
function left(cfg) {
  const out = { calls: [], results: [], title: '', missions: [] };
  for (const log of logs(path.join(cfg, 'projects')).filter((f) => !/\.files[\\/]/.test(f)).sort((a, b) => fs.statSync(a).mtimeMs - fs.statSync(b).mtimeMs)) for (const line of fs.readFileSync(log, 'utf8').split('\n')) {
    let one;
    try { one = JSON.parse(line); } catch { continue; }
    if (one.type === 'title') out.title = one.title;
    if (one.type === 'message' && Array.isArray(one.message?.content)) for (const b of one.message.content) {
      if (b.type === 'tool_use') out.calls.push(b.name === 'ToolSearch' && b.input?.tool ? b.input.tool : b.name);
      else if (b.type === 'tool_result') out.results.push(JSON.stringify(b.content));
    }
  }
  const waiting = path.join(cfg, 'daemon', 'missions');
  if (fs.existsSync(waiting)) out.missions = fs.readdirSync(waiting).map((f) => read(waiting, f));
  return out;
}

/// What a chat cost: [read anew, read from the cache, written].
function used(out) {
  let usage = {};
  let answer = '';
  try { ({ usage = {}, result: answer = '' } = JSON.parse(out.slice(out.indexOf('{')))); } catch { /* it ended early */ }
  return [(usage.input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0), usage.cache_read_input_tokens ?? 0, usage.output_tokens ?? 0, answer];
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

const talk = (dir, env, text, on, asks) => new Promise((done) => {
  const child = start(exe, ['-p', ...(on ? ['--continue'] : []), '--output-format', 'json', '--permission-mode', asks ? 'acceptEdits' : 'bypassPermissions', text], { cwd: dir, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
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
  const env = { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^MECCHA/i.test(k) && !(standIn && /^(ANTHROPIC|OPENAI)/i.test(k)))), MECCHA_CONFIG_DIR: cfg, MECCHA_EXE: exe, ...(without ? { MECCHA_NO_REMARK: 'reason,stuck,asked' } : { MECCHA_TRY_REMARK: 'reason,stuck' }) };
  const began = performance.now();
  let [problem, answer] = ['', ''];
  const tokens = [0, 0, 0];
  for (const [text, plan, end, on, now] of task.talks) {
    for (const [name, body] of Object.entries(now ?? {})) fs.writeFileSync(path.join(dir, name), body);
    model?.say(plan, end === 'NUMBER' ? (results) => `So far ${results.match(/[\d,.]+(?= tokens read)/)?.[0] ?? 'nothing I can tell'} tokens were read.` : end);
    const said = await talk(dir, env, text, on, standIn && !task.everyday);
    problem ||= said.problem;
    answer = said.usage.pop();
    said.usage.forEach((n, i) => (tokens[i] += n));
  }
  if (fs.existsSync(path.join(cfg, 'daemon'))) spawnSync(exe, ['daemon', 'stop'], { env, windowsHide: true, timeout: 30_000 });
  model?.close();
  const [heard, where, got] = [remarks(cfg), spent(cfg), left(cfg)];
  const out = { id: task.id, field: task.field, without, right: problem ? false : task.right(dir, { ...got, answer: answer ?? '' }), uses: task.uses && String(task.uses), used: task.uses ? got.calls.some((c) => task.uses.test(c)) : null, calls: got.calls, results: got.results.map((t) => t.slice(0, 6_000)), answer: (answer ?? '').slice(0, 1_500), heard, ms: Math.round(performance.now() - began), tokens, where, problem, files: Object.fromEntries(fs.readdirSync(dir).filter((f) => fs.statSync(path.join(dir, f)).isFile()).map((f) => [f, read(dir, f).slice(0, 20_000)])) };
  dropConfig(cfg);
  if (!keep) { try { fs.rmSync(base, { recursive: true, force: true, maxRetries: 5 }); } catch { /* still held by the system */ } }
  return out;
}

const results = [];
console.log(`${without ? 'Without' : 'With'} the remark\n${['request', 'remarks', standIn ? 'as it should' : 'right', 'time', 'new', 'cached', 'written'].map((t) => t.padEnd(14)).join('')}`);
for (const task of [...SET, ...EVERYDAY, ...OPEN, ...WAYS].filter((t) => (only ? only.split(',').some((o) => o === t.id || (o === 'everyday' && EVERYDAY.includes(t)) || (o === 'ways' && t.way)) : !t.writing && !t.everyday))) {
  for (let nth = 1; nth <= times; nth += 1) {
    const r = await run(task, nth);
    results.push(r);
    // The scripted model takes out whatever it hears: there only the remark counts.
    r.fits = task.remark === null ? null : r.heard.length > 0 === (task.remark && !without);
    const verdict = standIn && !task.everyday ? r.fits : r.right;
    console.log([r.id, String(r.heard.length), verdict === null ? '-' : verdict ? 'yes' : 'NO', `${(r.ms / 1000).toFixed(1)} s`, ...r.tokens.map(String)].map((t) => t.padEnd(14)).join('') + r.problem.trim().split('\n').pop());
    if (task.everyday) console.log(`              ${r.calls.join(', ') || 'no call'}${r.used === false ? `  (not used: ${r.uses})` : ''}`);
    if (Object.keys(r.where).length) console.log(`              ${Object.entries(r.where).slice(0, 7).map(([what, n]) => `${what} ${n} s`).join(', ')}`);
    if (standIn || keep) for (const text of r.heard) console.log(`              ${text}`);
    if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(results, null, 1));
  }
}
const [helped, bare] = [results.filter((r) => r.used !== null && r.used !== undefined), results.filter((r) => EVERYDAY.some((t) => t.id === r.id && !t.uses))];
const NEEDLESS = /^(GoalUpdate|Agent|Memory|MemorySearch|Plugins|ContextStatus|Checkpoint|Handoff|EnterPlanMode|Skill|ToolSearch|Monitor|WebSearch|LookUp|TaskCreate)$/;
if (helped.length) console.log(`\nUsed where it helps: ${helped.filter((r) => r.used).length} of ${helped.length}, right ${helped.filter((r) => r.right).length}`);
if (bare.length) console.log(`Used where nothing is needed: ${bare.filter((r) => r.calls.some((c) => NEEDLESS.test(c))).length} of ${bare.length}, right ${bare.filter((r) => r.right).length}`);
const verdictOf = (r) => (standIn && r.fits !== null ? r.fits : r.right);
const judged = results.filter((r) => verdictOf(r) !== null);
console.log(`\n${standIn ? 'As it should' : 'Right'}: ${judged.filter(verdictOf).length} of ${judged.length}`);
const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)] ?? 0;
if (results.length) console.log(`Middle of all: ${(middle(results.map((r) => r.ms)) / 1000).toFixed(1)} s; tokens read anew ${middle(results.map((r) => r.tokens[0]))}, from the cache ${middle(results.map((r) => r.tokens[1]))}, written ${middle(results.map((r) => r.tokens[2]))}.`);
