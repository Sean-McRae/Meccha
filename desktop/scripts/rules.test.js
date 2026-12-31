'use strict';

const { test } = require('node:test');
const assert = require('node:assert');

const load = () => import('../renderer/js/chat/rules.js');
const bash = (command, extra = {}, reason = 'Bash requires approval') => ({ tool: 'Bash', input: { command, ...extra }, reason });

test('a plain command becomes a rule for exactly that command', async () => {
  const { ruleFor, splitRules, parseRule } = await load();
  for (const command of ['npm test', 'git commit -m "Fix dates, twice"', 'node -e "console.log((1 + 2), 3)"', 'npm ci && npm test', 'python build.py --out=dist/a.zip', 'printf "a\nb"']) {
    const rule = ruleFor(bash(command));
    assert.strictEqual(rule, `Bash(${command})`);
    assert.deepStrictEqual(splitRules(rule), [rule]);
    assert.deepStrictEqual(parseRule(rule), { tool: 'Bash', spec: command, prefix: false });
  }
  assert.strictEqual(ruleFor(bash('  npm test \n', { description: 'Run the tests', timeout: 60000 })), 'Bash(npm test)');
  assert.strictEqual(ruleFor({ ...bash('npm test'), reason: 'Bash needs approval, but permission mode is dontAsk' }), 'Bash(npm test)');
});

test('nothing that could match more than the one call', async () => {
  const { ruleFor } = await load();
  const never = [
    'ls *.js', 'cat a?.txt', 'npm run build:*', 'npm run x:*', // wildcards and prefixes
    'echo $HOME', 'echo `whoami`', 'echo $(date)', 'echo %PATH%', // known only when it runs
    'echo ")" , Bash', 'echo a) Bash (b', ')', 'echo "("', 'echo \')\' Write', // parentheses that would open the list
    'rm build.log', 'cd out && rm -r old', 'sudo make install', '/bin/rm x', 'find . -name a -exec rm {} +', 'DEL x.txt', // reusable elsewhere
    'echo a\u202eb', 'echo a\u200bb', 'echo a\u0007', 'echo a\rrm', 'echo\u00a0x', // not what it looks like
    '', '   ', 'x'.repeat(9000),
  ];
  for (const command of never) assert.strictEqual(ruleFor(bash(command)), null, JSON.stringify(command));
});

test('more than a missing yes, or more than a command, gets no rule', async () => {
  const { ruleFor } = await load();
  for (const reason of ['', undefined, 'deny rule `Bash(npm:*)`', 'plan mode', 'Bash requires approval; sends files away', 'a hook said no. Bash requires approval']) {
    assert.strictEqual(ruleFor({ tool: 'Bash', input: { command: 'npm test' }, reason }), null, String(reason));
  }
  assert.strictEqual(ruleFor(bash('npm test', { sandbox: false })), null);
  assert.strictEqual(ruleFor(bash('npm test', { run_in_background: true })), null);
  for (const tool of ['Edit', 'Write', 'WebFetch', 'Agent', '*', 'Ba*', 'mcp__*', 'mcp__a(b']) {
    assert.strictEqual(ruleFor({ tool, input: { file_path: 'a.txt', url: 'https://example.com' }, reason: `${tool} requires approval` }), null, tool);
  }
  for (const odd of [null, undefined, {}, { tool: 'Bash' }, { tool: 'Bash', input: 'npm test', reason: 'Bash requires approval' }, { tool: 'Bash', input: { command: ['npm'] }, reason: 'Bash requires approval' }]) {
    assert.strictEqual(ruleFor(odd), null);
  }
});

test('connector tools are named with their whole input', async () => {
  const { ruleFor } = await load();
  const call = (input) => ({ tool: 'mcp__issues__create', input, reason: 'mcp__issues__create requires approval' });
  assert.strictEqual(ruleFor(call({ title: 'Dates (import), again', tags: ['a'] })), 'mcp__issues__create({"title":"Dates (import), again","tags":["a"]})');
  assert.strictEqual(ruleFor(call({})), 'mcp__issues__create({})');
  for (const input of [{ q: 'a*' }, { q: 'Why?' }, { q: 'open :(' }, { q: 'é' }, { n: 1e21 }, { n: 0.1 }]) assert.strictEqual(ruleFor(call(input)), null, JSON.stringify(input));
});

test('several refusals are allowed together or not at all', async () => {
  const { rulesFor } = await load();
  assert.deepStrictEqual(rulesFor([bash('npm test'), bash('npm test'), bash('npm run lint')]), ['Bash(npm test)', 'Bash(npm run lint)']);
  assert.strictEqual(rulesFor([bash('npm test'), bash('rm x')]), null);
  assert.strictEqual(rulesFor([]), null);
});
