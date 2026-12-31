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
