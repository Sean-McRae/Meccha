const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/composer/lines.js');
const LISTED = [
  { group: 'Start', usage: '/model [id]', description: 'Choose the model' },
  { group: 'Work', usage: '/review [focus]', description: 'Get a second opinion' },
  { group: 'Session', name: '/rename <name>', description: 'Name this session' },
  { group: 'Setup', name: '/memory', description: 'What Meccha remembers', aliases: ['mem'], subcommands: [['open', 'Open it'], ['search <words>', 'Look for something']] },
  { group: 'Session', name: '/exit', description: 'Leave Meccha' },
  { group: 'Yours', name: '/tasks', description: 'My own list' },
  { group: 'Skills', name: '/release-notes', description: 'Writes notes' },
];

test('the list of a session is read in either form', async () => {
  const { commandList } = await load();
  const list = commandList({ commands: LISTED });
  assert.deepEqual([list[0].name, list[0].args, list[0].what], ['model', '[id]', 'Choose the model']);
  assert.deepEqual([list[0].takes, list[0].example], ['a name, if you like', '/model sonata']);
  assert.deepEqual(list[3].subs[1], { name: 'search <words>', what: 'Look for something', word: 'search', takes: 'words', example: '/memory search dates' });
  assert.equal(list[6].skill, true);
  assert.deepEqual(commandList(null), []);
});

test('a list without groups still tells commands and skills apart', async () => {
  const { commandList } = await import('../renderer/js/composer/lines.js');
  const list = commandList([{ name: 'compact', kind: 'command', argument_hint: '[what to keep]' }, { name: 'notes', kind: 'skill' }]);
  assert.deepEqual(list.map((c) => [c.name, c.args, c.group, c.skill]), [['compact', '[what to keep]', 'Commands', false], ['notes', '', 'Skills', true]]);
  assert.equal(list[0].takes, 'what to keep, if you like');
});

test('"/" offers all of them by group, words narrow them', async () => {
  const { commandList, findCommands } = await load();
  const list = commandList(LISTED);
  const names = (q) => findCommands(list, q).map(({ command, sub }) => (sub ? `${command.name} ${sub.name}` : command.name));
  assert.deepEqual(names(''), ['model', 'review', 'rename', 'memory', 'tasks', 'release-notes']);
  assert.deepEqual(names('re'), ['review', 'rename', 'release-notes']);
  assert.deepEqual(names('mem'), ['memory']);
  assert.deepEqual(names('opinion'), ['review']);
  assert.deepEqual(names('memory s'), ['memory search <words>']);
  assert.deepEqual(names('memory '), ['memory open', 'memory search <words>']);
});

test('only a command at the start is one; paths, headings and cries are not', async () => {
  const { commandAt, commandList, lineKind } = await load();
  const list = commandList(LISTED);
  const kind = (t) => lineKind(t, list).kind;
  assert.equal(kind('/model'), 'command');
  assert.equal(lineKind('/usr is full', list).known, false);
  assert.equal(kind('/usr/bin is missing'), 'message');
  assert.equal(kind('!npm test'), 'shell');
  assert.equal(kind('!!!'), 'message');
  assert.equal(kind('!= is wrong here'), 'message');
  assert.equal(kind('# Use tabs in this project'), 'lesson');
  assert.equal(kind('#12 is still open'), 'lesson');
  assert.equal(kind('# Title\nand a text'), 'message');
  assert.equal(kind('## Title'), 'message');
  assert.equal(commandAt('/usr/', 4), null);
  assert.deepEqual(commandAt('/mem', 4), { start: 0, end: 4, query: 'mem' });
  assert.deepEqual(commandAt('/memory op', 10), { start: 0, end: 10, query: 'memory op' });
});

test('commands with a place of their own open it, those with words run', async () => {
  const { commandList, lineKind, placeOf } = await load();
  const list = commandList(LISTED);
  const place = (t) => placeOf(lineKind(t, list));
  assert.deepEqual(place('/model'), { action: 'model.pick', args: [] });
  assert.equal(place('/model sonata'), null);
  assert.equal(place('/tasks'), null, 'the person has their own command of that name');
  assert.deepEqual(placeOf(lineKind('/tasks', [])), { action: 'panel.show', args: ['background'] });
  assert.equal(place('/constructor'), null);
});

test('what has a form opens it, and words behind a command go to the command', async () => {
  const { lineKind, placeOf } = await import('../renderer/js/composer/lines.js');
  assert.deepEqual(placeOf(lineKind('/checkpoints')), { action: 'changes.show', args: ['prompts'] });
  assert.deepEqual(placeOf(lineKind('/help')), { action: 'help.show', args: [] });
  assert.equal(placeOf(lineKind('/help undo')), null);
  assert.equal(placeOf(lineKind('/mission pause')), null, 'said in so many words, it is done');
  assert.deepEqual(placeOf(lineKind('/mission held')), { action: 'mission.show', args: ['held'] });
  assert.deepEqual(placeOf(lineKind('/skills')), { action: 'settings.open', args: ['capabilities', 'skills'] });
});

test('a bare "/" offers what this person uses, then what most do', async () => {
  const { commandList, oftenUsed, titleOfLine } = await load();
  const list = commandList(['mission', 'plan', 'review', 'doctor', 'memory', 'exit'].map((name) => ({ name })));
  assert.deepEqual(oftenUsed(list, ['doctor', 'exit', 'gone']).map((r) => r.command.name), ['doctor', 'mission', 'plan', 'review', 'memory']);
  assert.equal(oftenUsed(commandList([{ name: 'one' }, { name: 'two' }])).length, 2, 'an unknown list is shown as it is');
  // Skills of their own stand there without being looked for, the newest first; those of a plugin wait to be typed.
  const skill = (name, changed, plugin = null) => ({ name: `/${name}`, group: 'Skills', kind: 'skill', plugin, changed });
  const more = [...['mission', 'plan', 'review'].map((name) => ({ name })), skill('old', 1), skill('vuln-report', 9), skill('film', 99, 'studio')];
  assert.deepEqual(oftenUsed(commandList(more), ['plan']).map((r) => r.command.name), ['plan', 'vuln-report', 'old', 'mission', 'review']);
  assert.deepEqual(['/rewind', '/release-notes 2.1', '/constructor'].map(titleOfLine), ['Go back', 'Release notes', 'Constructor']);
});

test('a program that fills a terminal is known by its name, or by what it says without one', async () => {
  const { needsTerminal, missedTerminal, lineKind, lineWords } = await import('../renderer/js/composer/lines.js');
  for (const line of ['vim a.txt', 'FOO=1 nvim', 'cd src && htop', '/usr/bin/nano x', 'ssh host', 'ssh -p 22 host', 'python', 'sudo top']) assert.ok(needsTerminal(line), line);
  for (const line of ['npm test', 'git log | less', 'ssh host ls', 'python x.py', 'echo 1 | python', 'top -b -n1', 'vim --version', 'echo vim', '']) assert.ok(!needsTerminal(line), line);
  assert.ok(missedTerminal('the input device is not a TTY') && missedTerminal('Error opening terminal: unknown.') && !missedTerminal('12 tests passed'));
  assert.match(lineWords(lineKind('!vim a.txt'), 'atlas').text, /Enter opens it there, in atlas/);
});
