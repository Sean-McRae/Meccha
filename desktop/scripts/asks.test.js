const test = require('node:test');
const assert = require('node:assert/strict');

const load = () => import('../renderer/js/composer/ask-rules.js');

test('a letter answers alone, and never as the start of a word', async () => {
  const { loneLetter, LONE_MS, SEEN_MS } = await load();
  const start = 1000;
  const keys = () => loneLetter({ letters: 'yan', since: start });
  const later = start + SEEN_MS + 1;

  const alone = keys();
  assert.deepEqual(alone.press('y', later), { wait: 'y' });
  assert.equal(alone.settle(later + 10), '');
  assert.equal(alone.settle(later + LONE_MS), 'y');
  assert.equal(alone.settle(later + LONE_MS * 9), '', 'once only');

  const word = keys();
  word.press('y', later);
  assert.deepEqual(word.press('e', later + 80), { type: 'ye' });
  assert.equal(word.settle(later + LONE_MS * 9), '', '"yes" typed as a message answers nothing');

  const held = keys();
  held.press('N', later);
  assert.equal(held.drop(), 'N');
  assert.equal(held.settle(later + LONE_MS * 9), '');
});

test('an ask in one line names what it does, and to whom', async () => {
  const { askLine } = await load();
  const mail = (sends) => ({ kind: 'permission', tool: 'Computer', title: 'Click [3] “Send” · Mail', warnings: [], input: { action: 'click', target: 3, program: 'Mail', '@desk': { names: { 3: 'Send' }, acts: ['sends or publishes something'], alone: true, sends } } });
  assert.equal(askLine(mail([{ to: 'Anna', what: 'Hello', place: 'Mail' }])), 'Send this to Anna in Mail.');
  const many = 'anna@one.example, robin@two.example, kim@three.example, lee@four.example';
  assert.equal(askLine(mail([{ to: many, what: 'Hello', place: 'Mail' }])), `Send this in Mail: to ${many}.`);
  assert.equal(askLine({ kind: 'permission', tool: 'Bash', title: 'Run a command', input: { command: 'npm test' } }), 'Run a command: npm test.');
  assert.equal(askLine({ kind: 'permission', tool: 'Write', title: 'Create a.txt', input: { file_path: 'a.txt', content: 'x' } }), 'Create a.txt.');
  assert.equal(askLine({ kind: 'plan', tool: 'ExitPlanMode', input: {}, text: '# Plan' }), 'Start on this plan.');
  assert.equal(askLine({ kind: 'question', questions: [{ question: 'Which color?' }, { question: 'Which size?' }] }), 'Which color? (and 1 more)');
});

test('what was typed before the question could be seen is text', async () => {
  const { loneLetter, SEEN_MS } = await load();
  const keys = loneLetter({ letters: 'yan', since: 1000 });
  assert.deepEqual(keys.press('y', 1000 + SEEN_MS - 1), { type: 'y' });
  assert.equal(keys.settle(99999), '');
  assert.deepEqual(keys.press('w', 9000), { type: 'w' });
  assert.equal(keys.press(' ', 9000), null);
  assert.equal(keys.press('Shift', 9000), null);
});

test('"don’t ask again" is offered only where Meccha offers it', async () => {
  const { choicesOf } = await load();
  const say = (ask) => choicesOf(ask).map((c) => `${c.key} ${c.choice}: ${c.label}`);
  assert.deepEqual(say({ kind: 'permission', always: null }), ['y allow: Yes', 'n deny: No']);
  assert.deepEqual(say({ kind: 'permission', always: "Yes, and don't ask again for `npm test` commands" }), ['y allow: Yes', "a always: Yes, and don't ask again for `npm test` commands", 'n deny: No']);
  assert.equal(say({ kind: 'plan', always: 'Yes, and accept its edits without asking' })[0], 'a always: Yes, and accept its edits without asking');
  assert.deepEqual(say({ kind: 'plan', always: null }), ['y allow: Yes', 'n deny: No']);
});

test('a yes for all a mission sends is no yes to one message, and its no lets the work go on', async () => {
  const { choicesOf, isRisky } = await load();
  const ask = { kind: 'permission', tool: 'GoalUpdate', always: null, deny: 'No, ask me each time', warnings: ['Sends to Anna in Mail: “the weekly report”'] };
  assert.deepEqual(choicesOf(ask).map((c) => c.label), ['Yes', 'No, ask me each time']);
  assert.equal(isRisky(ask), true, 'nothing is chosen before the person chooses');
});

test('only what will happen is a warning; what explains an answer stands at that answer', async () => {
  const { askWords, choicesOf, isRisky } = await load();
  const sends = { kind: 'permission', tool: 'GoalUpdate', warnings: ['Sends to Anna in Mail: “the weekly report”', 'Yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked'] };
  assert.deepEqual(askWords(sends).warnings, ['Sends to Anna in Mail: “the weekly report”']);
  assert.match(choicesOf(sends).find((c) => c.choice === 'allow').detail, /^Yes counts for every message/);
  assert.equal(askWords({ ...sends, reason: sends.warnings[1] }).why, '', 'and is said once');
  const works = { kind: 'permission', tool: 'Browser', always: 'Yes, and let Meccha work there', warnings: ['Sends to Anna', 'A lasting yes is for working there: sending is asked for by itself'] };
  assert.match(choicesOf(works).find((c) => c.choice === 'always').detail, /^A lasting yes/);
  assert.match(askWords({ ...works, always: null }).why, /^A lasting yes/, 'nothing the program says is lost');
  const rule = { kind: 'permission', warnings: ['Your rule Bash(npm publish:*) asks every time'], reason: 'ask rule `Bash(npm publish:*)`' };
  assert.deepEqual([askWords(rule).warnings, askWords(rule).why], [[], 'Your rule Bash(npm publish:*) asks every time']);
  assert.equal(askWords({ ...rule, reason: 'writes outside this folder' }).why, 'Your rule Bash(npm publish:*) asks every time. Writes outside this folder', 'another reason is told too');
  assert.equal(isRisky(rule), true, 'and still nothing is chosen beforehand');
  // A line that says more than that, or one nobody knows, stays a warning.
  for (const line of ['Your rule Bash(x) asks every time; get.js came from tides.example in this session', 'Yesterday’s copy is deleted', 'Something new']) assert.deepEqual(askWords({ kind: 'permission', warnings: [line] }).warnings, [line]);
});

test('a program that waits for a line is never called “false”', async () => {
  const { askWords } = await load();
  assert.equal(askWords({ kind: 'input', title: '', tool: 'Bash', prompt: 'Overwrite?' }).title, 'A running command waits for you');
});

test('what is bought, sent or deleted is named on the button', async () => {
  const { yesWord, askWords, choicesOf } = await load();
  assert.equal(yesWord(['Spends money or places an order']), 'Buy');
  assert.equal(yesWord(['Sends or publishes something', 'Runs outside the sandbox: it can change any file']), 'Send');
  assert.equal(yesWord(['Deletes files outside the project']), 'Delete');
  assert.equal(yesWord(['Pushes to a remote repository', 'Deletes files outside the project']), 'Yes', 'two acts have no one name');
  assert.equal(yesWord(['Changes a cluster']), 'Yes');
  assert.equal(yesWord(null), 'Yes');
  assert.equal(choicesOf({ kind: 'permission', warnings: ['Sends email'] })[0].label, 'Send');
  assert.equal(askWords({ kind: 'permission', title: 'Run a command' }).title, 'Run a command?');
  assert.equal(askWords({ kind: 'plan', title: 'Start on this plan?' }).title, 'Start on this plan?');
  assert.equal(askWords({ kind: 'question', title: 'Connect a provider' }).title, 'Connect a provider');
});

test('the yes to a command is Yes; Send belongs to a message', async () => {
  const { choicesOf, yesWord } = await load();
  const yes = (fields) => choicesOf({ kind: 'permission', ...fields })[0].label;
  assert.equal(yes({ tool: 'Bash', warnings: ['Pushes to a remote repository'] }), 'Yes');
  assert.equal(yes({ tool: 'Bash', warnings: ['Sends email'] }), 'Yes');
  assert.equal(yes({ tool: 'Browser', warnings: ['Sends to Anna on mail.example: “At one?”'] }), 'Send');
  assert.equal(yesWord(['pushes to a remote']), 'Yes');
});

test('what the browser and the computer do is said in words, with the names of the page', async () => {
  const { stepsOf } = await load();
  const lines = (tool, input, title = '') => stepsOf({ tool, input, title }).map((s) => s.line);
  assert.deepEqual(lines('Browser', { action: 'click', index: 4, '@page': { names: { 4: 'Send' } } }), ['Click “Send”']);
  assert.deepEqual(lines('Browser', { action: 'click', params: { index: 4 } }), ['Click something that has no name']);
  assert.deepEqual(lines('Browser', { action: 'click', target: 'Delete Invoice 47', '@page': { names: { 'Delete Invoice 47': 'Delete' } } }), ['Click “Delete” (Delete Invoice 47)']);
  assert.deepEqual(lines('Computer', { action: 'type', target: 3, text: 'At one?', '@desk': { names: { 3: 'Message Anna' } } }), ['Type “At one?” into “Message Anna”']);
  assert.deepEqual(lines('Computer', { action: 'click', x: 1, y: 2, '@desk': { names: { '1, 2': 'Delete all' } } }), ['Click “Delete all”']);
  assert.deepEqual(lines('Computer', { action: 'set', target: 'Volume', value: 0 }), ['Set “Volume” to “0”']);
  assert.deepEqual(lines('Browser', { action: 'batch', steps: [{ action: 'key_press', key: 'Enter' }, { action: 'navigate', url: 'https://a.example' }] }), ['Press Enter', 'Open https://a.example']);
  const said = (input) => stepsOf({ tool: 'Browser', title: '', input }).map(({ line, rest }) => ({ line, rest }));
  // What cannot be said in the line stands beside it, never only behind "Details".
  assert.deepEqual(said({ action: 'fill', fields: { Card: '••••' }, submit: 'Book', timeout: 5 }), [{ line: 'Fill in', rest: { fields: { Card: '••••' }, submit: 'Book' } }]);
  assert.deepEqual(said({ action: 'some_new_act', note: 'x' }), [{ line: 'Some new act', rest: { note: 'x' } }]);
  assert.equal(stepsOf({ tool: 'mcp__mail__send', input: { to: 'Anna' } }), null);
});

test('the title of an ask is the act, told only from what the program gives as such', async () => {
  const { actOf, askWords } = await load();
  const POSTS = 'sends or publishes something';
  const web = (input, page = {}) => ({ kind: 'permission', tool: 'Browser', title: 'Use the browser · x.example', warnings: [], input: { ...input, '@page': { sites: ['x.example'], ...page } } });
  const desk = (input, put = {}, title = 'Click [3] “x” · Mail') => ({ kind: 'permission', tool: 'Computer', title, warnings: [], input: { program: 'Mail', ...input, '@desk': put } });
  const sent = (more) => ({ acts: [POSTS], alone: true, names: { 4: 'Send' }, sends: [{ place: 'mail.example', what: 'At one?', ...more }] });
  const click = { action: 'click', index: 4 };
  for (const [ask, title] of [
    [web(click, sent({ to: 'Anna' })), 'Send this to Anna on mail.example?'],
    [desk({ action: 'click', target: 3 }, { ...sent({ to: 'Anna', place: 'Mail' }) }), 'Send this to Anna in Mail?'],
    [web(click, sent({ unsure: true, title: 'Anna Smith' })), 'Send this on mail.example?'],
    [web(click, { ...sent({}), names: { 4: 'Publish' } }), 'Click “Publish” on mail.example?'],
    [web(click, { ...sent({}), names: {} }), 'Send or publish this on mail.example?'],
    [web(click, { ...sent({ to: 'Anna' }), acts: [POSTS, 'spends money or places an order'], names: { 4: 'Pay and send' } }), 'Click “Pay and send” on mail.example?'],
    [web({ action: 'batch', steps: [click, click] }, { ...sent({ to: 'Anna' }), alone: false }), 'Do 2 things on mail.example?'],
    [web(click, { names: { 4: 'Accept' }, of: { 4: 'Request 39' } }), 'Click “Accept” (Request 39) on x.example?'],
    [web(click, { names: { 4: 'Delete' }, of: { 4: 'March' }, acts: ['deletes something for good'] }), 'Delete “March” on x.example?'],
    // Of something in March, and not March.
    [web(click, { names: { 4: 'Delete attachment' }, of: { 4: 'March' }, acts: ['deletes something for good'] }), 'Click “Delete attachment” (March) on x.example?'],
    [web(click, { names: { 4: 'Delete' }, acts: ['deletes something for good'] }), 'Click “Delete” on x.example?'],
    [web(click), 'Click something that has no name on x.example?'],
    [web({ action: 'input', target: 'Remark', text: 'Late' }), 'Type into “Remark” on x.example?'],
    [web({ action: 'navigate', url: 'https://x.example/a' }), 'Open https://x.example/a?'],
    [web({ action: 'evaluate', code: 'x()' }), 'Run a script on x.example?'],
    [web({ action: 'some_new_act' }), 'Use the browser on x.example?'],
    [web({ action: 'some_new_act' }, { sites: [] }), 'Use the browser?'],
    [web(click, { sites: ['a.example', 'b.example', 'c.example'], names: { 4: 'Go' } }), 'Click “Go” on a.example and 2 more?'],
    [desk({ action: 'key', keys: 'Ctrl+S' }), 'Press Ctrl+S in Mail?'],
    // For what has no words here the program has its own.
    [desk({ action: 'listen' }, {}, 'Listen to Mail'), 'Listen to Mail?'],
  ]) assert.equal(askWords(ask).title, title);
  // What the title says is not said again; the text of a message always is.
  const act = actOf(web(click, sent({ to: 'Anna' })));
  assert.deepEqual([act.steps, act.messages], [[], [{ to: '', text: 'At one?', short: false }]]);
  assert.equal(actOf(web({ action: 'input', target: 'Remark', text: 'Late' })).text, 'Late');
  assert.equal(actOf(web(click, sent({ to: `Anna, ${'Ben, '.repeat(30)}` }))).messages[0].to.startsWith('Anna, Ben'), true, 'many are named below');
  // The line for what is sent is said by both; that nobody knows to whom is a warning.
  const line = 'Sends something on mail.example. Meccha cannot read to whom, only what is open there: “Anna Smith”: “At one?”';
  assert.deepEqual(askWords({ ...web(click, sent({ to: 'Anna' })), warnings: ['Sends to Anna on mail.example: “At one?”', 'Something new'] }).warnings, ['Something new']);
  assert.deepEqual(askWords({ ...web(click, sent({ unsure: true, title: 'Anna Smith' })), warnings: [line] }).warnings, ['Meccha cannot read to whom. What is open there: “Anna Smith”']);
  // Cut by the program, it stands whole where the call types it.
  const text = 'word '.repeat(60).trim();
  assert.equal(actOf(web({ action: 'input', target: 'To Anna', text }, sent({ to: 'Anna', what: `${text.slice(0, 200)}…` }))).messages[0].text, text);
  assert.equal(actOf(web(click, sent({ to: 'Anna', what: `${text.slice(0, 200)}…` }))).messages[0].short, true);
  // A program that says `cut` is believed: a whole message may end in "…" too.
  const ends = `${'word '.repeat(90)}and so on…`;
  assert.deepEqual(actOf(web(click, sent({ to: 'Anna', what: ends }))).messages[0], { to: '', text: ends, short: false });
  assert.equal(actOf(web(click, sent({ to: 'Anna', what: text, cut: true }))).messages[0].short, true);
  // With its line breaks, and found in the call by its words.
  assert.equal(actOf(web({ action: 'input', target: 'To Anna', text: 'One.\nTwo.\nThree.' }, sent({ to: 'Anna', what: 'One.\nTwo.…', cut: true }))).messages[0].text, 'One.\nTwo.\nThree.');
  assert.deepEqual(actOf(web({ action: 'input', target: 'To Anna', text: 'One.' }, sent({ to: 'Anna', what: '', cut: true }))).messages[0], { to: '', text: '', short: true });
});

test('an option that only closes the question is no second way out', async () => {
  const { optionsOf } = await load();
  const q = { options: [{ label: 'Install' }, { label: 'Leave it', closes: true }] };
  assert.deepEqual(optionsOf({ kind: 'question' }, q).map((o) => o.label), ['Install']);
  // In the middle of its work closing would stop it: there the option stays.
  assert.equal(optionsOf({ kind: 'question', toolUseId: 't' }, q).length, 2);
});

test('the reason is said once, and only when it says something', async () => {
  const { askWords } = await load();
  assert.equal(askWords({ kind: 'permission', tool: 'Bash', reason: 'Bash requires approval', title: 'Run a command' }).why, '');
  assert.equal(askWords({ kind: 'permission', reason: 'your rule asks every time', warnings: ['Your rule asks every time'] }).why, '');
  assert.equal(askWords({ kind: 'permission', reason: 'outside this folder' }).why, 'Outside this folder');
  assert.equal(askWords({ kind: 'permission', agent: 'Check the tests' }).by, 'Asked by the helper “Check the tests”');
});

test('answers keep the order and words of the options', async () => {
  const { answersOf, isAnswered, pick } = await load();
  const questions = [{ question: 'Which?', multi: true, options: [{ label: 'A' }, { label: 'B' }, { label: 'C' }] }, { question: 'Why?', options: [] }];
  let first = pick(undefined, 'C', true);
  first = pick(first, 'A', true);
  assert.deepEqual(answersOf(questions, [first, { other: '  because \n' }]), [{ labels: ['A', 'C'] }, { labels: [], other: 'because' }]);
  assert.deepEqual(pick({ labels: ['A'], other: 'x' }, 'B', false), { labels: ['B'], other: '' });
  assert.deepEqual(pick(first, 'A', true).labels, ['C']);
  assert.equal(isAnswered({ labels: [] }), false);
});

test('signs that hide something are written out', async () => {
  const { revealHidden, revealIn } = await load();
  assert.equal(revealHidden('rm a\rls'), 'rm a\\u000dls');
  assert.equal(revealHidden('a\u202eb'), 'a\\u202eb');
  assert.equal(revealHidden('a\tb\r\nc'), 'a\tb\nc');
  assert.deepEqual(revealIn({ params: [{ text: '\u200bx' }], n: 3 }), { params: [{ text: '\\u200bx' }], n: 3 });
});

test('an option that takes a text is an answer only with it', async () => {
  const { canClose, inputOption, isAnswered, takesWords, askWords } = await import('../renderer/js/composer/ask-rules.js');
  const q = { other: false, options: [{ label: 'Here' }, { label: 'There', input: { placeholder: 'Key', secret: true } }] };
  assert.equal(takesWords(q, []), false);
  assert.equal(takesWords(q, ['There']), true);
  assert.equal(takesWords({ options: [{ label: 'a' }] }), true, 'own words are there unless the question says no');
  assert.equal(takesWords({ options: [], other: false }), true);
  assert.equal(inputOption(q, ['Here']), null);
  assert.equal(isAnswered({ labels: ['Here'] }, q), true);
  assert.equal(isAnswered({ labels: ['There'] }, q), false);
  assert.equal(isAnswered({ labels: ['There'], other: 'x' }, q), true);
  // What Meccha asks in its work is not closed: the work is stopped.
  assert.equal(canClose({ kind: 'question', toolUseId: 't' }), false);
  assert.equal(canClose({ kind: 'question', toolUseId: '' }), true);
  assert.equal(canClose({ kind: 'input', toolUseId: 't' }), true);
  assert.equal(canClose({ kind: 'permission' }), false);
  assert.equal(askWords({ kind: 'input', secret: true }).icon, 'key-round');
});
