// Everything the Meccha program can be told has a form in this window. The
// lists are read from the program's own source: a command added there and
// forgotten here fails, and so does a form for one that is gone.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const SOURCE = path.join(__dirname, '..', '..', 'src', 'interactive');
const RENDERER = path.join(__dirname, '..', 'renderer', 'js');
const files = (dir, end) => fs.readdirSync(dir, { recursive: true }).map(String).filter((f) => f.endsWith(end)).map((f) => fs.readFileSync(path.join(dir, f), 'utf8'));
const forms = import('../renderer/js/command-forms.js');

/** The strings of a `const NAME: … = &[ … ];` table, one array per tuple. */
function table(text, name) {
  const found = new RegExp(`const ${name}:[^=]*=\\s*&\\[([\\s\\S]*?)\\];`).exec(text);
  assert.ok(found, `${name} is not where it was`);
  return [...found[1].matchAll(/\(((?:\s*"(?:[^"\\]|\\.)*"\s*,?)+)\)/g)].map((m) => [...m[1].matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((s) => s[1]));
}

// What stands for a value of the person's in a usage, and is no word to type.
const VALUES = new Set(['id', 'word', 'command', 'key', 'task', 'focus', 'n', 'name', 'goal', 'since', 'mode', 'path', 'message']);

/** [['diff', '[mission|since <ref>|<path>]'], ['diff since', '<ref>'], …]: what each is followed by. */
function usages() {
  const complete = fs.readFileSync(path.join(SOURCE, 'complete.rs'), 'utf8');
  return [
    ...table(complete, 'BUILTIN_COMMANDS').map(([, usage]) => /^\/(\S+)\s*(.*)$/.exec(usage).slice(1)),
    ...subs(complete).map(([name, usage]) => [`${name} ${usage.split(/\s+/)[0]}`, usage.split(/\s+/).slice(1).join(' ')]),
  ];
}

/** [['memory', 'search <words>'], …] */
function subs(complete) {
  const arms = /fn builtin_subcommands[\s\S]*?match command \{([\s\S]*?)\n    \}/.exec(complete);
  assert.ok(arms, 'builtin_subcommands is not where it was');
  const out = [];
  for (const [, names, where] of arms[1].matchAll(/((?:"\/[a-z]+"[ |]*)+)=>\s*([\w:]+)/g)) {
    const parts = where.split('::');
    const text = parts.length > 1 ? fs.readFileSync(path.join(SOURCE, `${parts[parts.length - 2]}.rs`), 'utf8') : complete;
    for (const [, name] of names.matchAll(/"\/([a-z]+)"/g)) for (const [usage] of table(text, parts[parts.length - 1])) out.push([name, usage]);
  }
  return out;
}

/** 'diff', 'diff mission', …: every command, and each word one can give it. */
function commands() {
  const complete = fs.readFileSync(path.join(SOURCE, 'complete.rs'), 'utf8');
  const all = new Set();
  for (const [, usage] of table(complete, 'BUILTIN_COMMANDS')) {
    const [, name, args] = /^\/([a-z]+(?: [a-z]+)?)\s*(.*)$/.exec(usage);
    all.add(name);
    for (const option of (/^\[(.*)\]$/.exec(args) || ['', ''])[1].split('|')) {
      const word = option.trim().split(/\s+/)[0];
      // `[since <ref>]` is the word since; `[since]` alone is a value.
      if (/^[a-z]+$/.test(word) && !(VALUES.has(word) && option.trim() === word)) all.add(`${name} ${word}`);
    }
  }
  for (const [name, usage] of subs(complete)) all.add(`${name} ${usage.split(/\s+/)[0]}`);
  return all;
}

// Words the program takes that its lists do not name.
const UNLISTED = new Set(['config set', 'rules remove', 'ship push']);

test('every command of the program has a form, and no form is left over', async () => {
  const { FORMS } = await forms;
  const known = commands();
  assert.ok(known.size > 90, `only ${known.size} commands were read`);
  assert.deepEqual([...known].filter((name) => !FORMS[name]), [], 'commands without a form in renderer/js/command-forms.js');
  assert.deepEqual(Object.keys(FORMS).filter((name) => !known.has(name) && !UNLISTED.has(name)), [], 'forms of commands that do not exist');
});

test('what a command takes is said in words, with an example', async () => {
  const { TAKES, inWords } = await forms;
  const open = new Set(usages().filter(([, args]) => /[[<|]/.test(args)).map(([name]) => name));
  assert.ok(open.size > 50, `only ${open.size} were read`);
  assert.deepEqual([...open].filter((name) => !TAKES[name]), [], 'commands without words for what they take');
  assert.deepEqual(Object.keys(TAKES).filter((name) => !open.has(name)), [], 'words for commands that take nothing');
  for (const [name, [takes, example]] of Object.entries(TAKES)) {
    assert.ok(takes && !/[[\]<>|]/.test(takes), name);
    assert.ok(example.startsWith(`/${name} `), `${name}: ${example}`);
  }
  assert.equal(inWords('[private|keep|forget]'), 'private, keep or forget, if you like');
  assert.equal(inWords('<id> <words>'), 'id words');
  assert.equal(inWords('all'), 'all');
  assert.equal(inWords(''), '');
});

test('the other names are those of the program', async () => {
  const { ALIASES } = await forms;
  const theirs = table(fs.readFileSync(path.join(SOURCE, 'complete.rs'), 'utf8'), 'ALIASES');
  assert.deepEqual(ALIASES, Object.fromEntries(theirs));
});

test('every form leads to something that is there', async () => {
  const { FORMS } = await forms;
  const { PAGES } = await import('../renderer/js/forms/pages.js');
  const FORM_PAGE = { 'needs.show': 'needs', 'mission.show': 'mission', 'team.show': 'team', 'changes.show': 'changes', 'context.show': 'memory' };
  const code = files(RENDERER, '.js').join('\n');
  const pages = new Map(files(path.join(RENDERER, 'settings'), '.js')
    .map((text) => [(/export default \{\s*id: '([\w-]+)'/.exec(text) || [])[1], text]).filter(([id]) => id));
  const sections = [...fs.readFileSync(path.join(RENDERER, 'panel.js'), 'utf8').matchAll(/makeSection\('([\w-]+)'/g)].map((m) => m[1]);
  const there = {
    screen: (target) => {
      const [page, setting] = target.split('#');
      return pages.has(page) && (!setting || new RegExp(`['"]${setting}['"]`).test(pages.get(page)));
    },
    panel: (target) => sections.includes(target),
    menu: (target) => {
      const [id, tab] = target.split('#');
      const page = PAGES[FORM_PAGE[id]];
      return code.includes(`id: '${id}'`) && (!tab || (!!page && page.tabs.some((t) => t.id === tab)));
    },
    turn: () => true,
    reply: () => true,
  };
  const wrong = [];
  for (const [name, { form, target, at }] of Object.entries(FORMS)) {
    if (at && !there.menu(at)) wrong.push(`${name}: its button is not at ${at}`);
    assert.ok(there[form], `${name}: ${form} is no form`);
    if (!there[form](target)) wrong.push(`${name}: ${form} ${target} does not exist`);
  }
  assert.deepEqual(wrong, []);
});

test('a line finds its form, by its other names too', async () => {
  const { formOf } = await forms;
  assert.equal(formOf('/memory search flaky tests').rest, 'flaky tests');
  assert.equal(formOf('/memory search flaky').name, 'memory search');
  assert.equal(formOf('/Theme dark').name, 'appearance dark');
  assert.equal(formOf('/research how tides work').rest, 'how tides work');
  assert.equal(formOf('/my-own-skill'), null);
  assert.equal(formOf('/constructor'), null);
});

test('what is done with a button really has one', async () => {
  const { FORMS } = await forms;
  const { PAGES } = await import('../renderer/js/forms/pages.js');
  const lines = Object.values(PAGES).flatMap((p) => p.tabs).flatMap((t) => [t.line, ...(t.buttons || []).map((b) => b.line), ...(t.more || []).flatMap((m) => m.more || [m]).map((m) => m.line), t.fields && t.fields.line({ thread: 'x', text: 'x', id: 'x', name: 'x', ref: 'x', keep: 'x' })]).filter(Boolean);
  const rows = new Set(['mission approve', 'mission always', 'mission deny', 'inbox approve', 'inbox deny', 'inbox reply', 'inbox post', 'inbox press', 'undo force', 'tasks stop', 'mission overrule']); // the program gives each row its own
  const missing = Object.entries(FORMS).filter(([name, f]) => f.at && !rows.has(name) && !lines.some((l) => l.slice(1).startsWith(name))).map(([name]) => name);
  assert.deepEqual(missing, []);
});
