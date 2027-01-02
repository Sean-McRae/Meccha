'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

let md;
test.before(async () => {
  md = await import('../renderer/js/chat/markdown.js');
});
const html = (text, live) => md.toHtml(md.parse(text, live)).replace(/ dir="auto"/g, '').replace(/ data-tip="[^"]*"/g, '');

test('marks inside a line', () => {
  assert.equal(html('**a** *b* ***c*** _d_ ~~e~~ `f`'), '<p><strong>a</strong> <em>b</em> <em><strong>c</strong></em> <em>d</em> <del>e</del> <code>f</code></p>');
  assert.equal(html('**bold with `code` and *more* in it**'), '<p><strong>bold with <code>code</code> and <em>more</em> in it</strong></p>');
  assert.equal(html('snake_case_name, 2 * 3 * 4, a*b, ~10 and ~20'), '<p>snake_case_name, 2 * 3 * 4, a*b, ~10 and ~20</p>');
  assert.equal(html('\\*not\\* \\`code\\` C:\\dir'), '<p>*not* `code` C:\\dir</p>');
  assert.equal(html('``a ` b``'), '<p><code>a ` b</code></p>');
  assert.equal(html('**「重要」**です'), '<p><strong>「重要」</strong>です</p>');
  assert.equal(html('**across\nlines**'), '<p><strong>across<br>lines</strong></p>');
});

test('lines that were only full are joined, meant breaks stay', () => {
  const full = 'This line is as long as a line in a file that was wrapped by hand at';
  assert.equal(html(`${full}\nseventy columns.`), `<p>${full} seventy columns.</p>`);
  assert.equal(html('Name: a\nPlace: b'), '<p>Name: a<br>Place: b</p>');
});

test('links', () => {
  assert.equal(html('[a](https://e.com/x_(y) "title")'), '<p><a href="#" data-link="https://e.com/x_(y)">a</a></p>');
  assert.equal(html('See https://e.com/a?b=1&c=2.'), '<p>See <a href="#" data-link="https://e.com/a?b=1&amp;c=2">https://e.com/a?b=1&amp;c=2</a>.</p>');
  assert.equal(html('(https://e.com/a_(b))'), '<p>(<a href="#" data-link="https://e.com/a_(b)">https://e.com/a_(b)</a>)</p>');
  assert.equal(html('[code](src/a%20b.ts#L4) [w](C:\\code\\a.ts:12)'), '<p><a href="#" data-file="src/a b.ts">code</a> <a href="#" data-file="C:\\code\\a.ts">w</a></p>');
  assert.equal(html('![a picture](https://e.com/a.png)'), '<p><a href="#" data-link="https://e.com/a.png">a picture</a></p>');
  assert.equal(html('an [aside] and [1]'), '<p>an [aside] and [1]</p>');
});

test('nothing from the text becomes markup', () => {
  const bad = [
    '<script>alert(1)</script>',
    '<img src=x onerror=alert(1)>',
    '**<b onclick=x>**',
    '`<i>`',
    '```\n</code></pre><script>1</script>\n```',
    '```"><img/src=x>\nx\n```',
    '| <u> | b |\n|---|---|\n| <svg onload=1> | " |',
    '- <a href="javascript:1">x</a>',
    '# <h1>',
    '> <iframe>',
    '<kbd onclick=1>x</kbd>',
    '[x](https://e.com/"onmouseover="alert(1))',
    "[x](https://e.com/'onmouseover='alert(1))",
    '[<b>](https://e.com)',
    '<https://e.com/"><script>>',
  ];
  const allowed = /^(?:<\/?(?:p|a|br|hr|strong|em|del|code|pre|div|table|thead|tbody|tr|th|td|ul|ol|li|h[3-6]|blockquote|span|kbd|sub|sup)(?: (?:class|href|data-link|data-file|data-tip|data-lang|dir|start|style|role|aria-label)="[^"<>]*")*>|[^<>"']|&[a-z#0-9]+;)*$/;
  for (const text of bad) for (const live of [false, true]) for (let end = 1; end <= text.length; end += 1) {
    const out = md.toHtml(md.parse(text.slice(0, end), live));
    assert.match(out, allowed, `${text.slice(0, end)} → ${out}`);
  }
});

test('only web, mail and file addresses open', () => {
  for (const url of ['javascript:alert(1)', 'JaVaScRiPt:alert(1)', ' javascript:x', 'data:text/html,x', 'vbscript:x', 'java\nscript:x', '//evil.example/x', '\\\\server\\share\\x.exe', 'file://server/share/x', '%5C%5Cserver%5Cshare', 'ms-settings:x', '#top', '']) assert.equal(md.safeTarget(url), null, url);
  assert.deepEqual(md.safeTarget('https://e.com'), { link: 'https://e.com' });
  assert.deepEqual(md.safeTarget('mailto:a@e.com'), { link: 'mailto:a@e.com' });
  assert.deepEqual(md.safeTarget('file:///C:/code/a.ts'), { file: 'C:/code/a.ts' });
  assert.deepEqual(md.safeTarget('./src/a.ts:12:3'), { file: './src/a.ts' });
});

test('lists nest, with any usual depth of spaces', () => {
  const nested = '<ol style="--digits: 1"><li>a<ul><li>b<ul><li>c</li></ul></li></ul></li><li>d</li></ol>';
  assert.equal(html('1. a\n   - b\n     - c\n2. d'), nested);
  assert.equal(html('1. a\n  - b\n    - c\n2. d'), nested);
  assert.equal(html('1. a\n    - b\n        - c\n2. d'), nested);
  assert.equal(html('1. a\n\t- b\n\t\t- c\n2. d'), nested);
});

test('what belongs to an item stays in it', () => {
  assert.equal(html('- a\n  more\n- b'), '<ul><li>a<br>more</li><li>b</li></ul>');
  assert.equal(html('1. a\n\n   ```js\n   x\n     y\n   ```\n\n2. b'), '<ol class="loose" style="--digits: 1"><li><p>a</p><pre data-lang="js"><code>x\n  y</code></pre></li><li><p>b</p></li></ol>');
  assert.equal(html('1. a\n\n```\nx\n```\n\n2. b'), '<ol style="--digits: 1"><li>a</li></ol><pre><code>x</code></pre><ol start="2" style="--digits: 1"><li>b</li></ol>');
  assert.equal(html('Intro:\n- a\n\nAfter'), '<p>Intro:</p><ul><li>a</li></ul><p>After</p>');
  assert.match(html('- [x] a\n- [ ] b'), /^<ul class="tasks"><li class="task done"><span class="task-box" role="img" aria-label="Done"><\/span><div class="task-text">a<\/div><\/li><li class="task">/);
});

test('direction of lists and quotes follows their first letter', () => {
  assert.match(md.toHtml(md.parse('1. الأولى\n2. الثانية')), /^<ol dir="rtl"/);
  assert.match(md.toHtml(md.parse('> 1. שלום')), /^<blockquote dir="rtl"><ol dir="rtl"/);
  assert.match(md.toHtml(md.parse('- a')), /^<ul><li dir="auto">/);
});

test('tables', () => {
  assert.equal(
    html('| a | b | c |\n|:--|--:|:-:|\n| 1 \\| 2 | `x|y` |'),
    '<div class="table-wrap"><table><thead><tr><th>a</th><th class="right">b</th><th class="center">c</th></tr></thead><tbody><tr><td>1 | 2</td><td class="right"><code>x|y</code></td><td class="center"></td></tr></tbody></table></div>'
  );
  assert.equal(html('a | b\nand no rule'), '<p>a | b<br>and no rule</p>');
  assert.match(html('a | b\n--- | ---\n1 | 2'), /<td>1<\/td><td>2<\/td>/);
});

test('fences, quotes, headings and rules', () => {
  assert.equal(html('````md\n```js\nx\n```\n````'), '<pre data-lang="md"><code>```js\nx\n```</code></pre>');
  assert.equal(html('~~~\na\n```\n~~~\nb'), '<pre><code>a\n```</code></pre><p>b</p>');
  assert.equal(html('```make\nall:\n\tgo build\n```'), '<pre data-lang="make"><code>all:\n\tgo build</code></pre>');
  assert.equal(html('> a\n> > b\n> - c'), '<blockquote><p>a</p><blockquote><p>b</p></blockquote><ul><li>c</li></ul></blockquote>');
  assert.equal(html('> [!WARNING]\n> careful'), '<blockquote><p class="alert-label">Warning</p><p>careful</p></blockquote>');
  assert.equal(html('# A #\n#tag\n***'), '<h3>A</h3><p>#tag</p><hr>');
  assert.equal(html('a\n---\nb'), '<p>a</p><hr><p>b</p>');
  assert.equal(html('a\r\n\r\nb'), '<p>a</p><p>b</p>');
  assert.equal(html(''), '');
});

test('half-written text already looks like what it becomes', () => {
  assert.equal(html('**bol', true), '<p><strong>bol</strong></p>');
  assert.equal(html('**bold*', true), '<p><strong>bold</strong></p>');
  assert.equal(html('a **', true), '<p>a </p>');
  assert.equal(html('run `npm te', true), '<p>run <code>npm te</code></p>');
  assert.equal(html('see [the docs](https://exa', true), '<p>see <a href="#">the docs</a></p>');
  assert.equal(html('text\n\n``', true), '<p>text</p>');
  assert.equal(html('```ty', true), '');
  assert.equal(html('```ts\nlet a;\n``', true), '<pre data-lang="ts"><code>let a;</code></pre>');
  assert.equal(html('- a\n-', true), '<ul><li>a</li></ul>');
  assert.equal(html('- a\n- [', true), '<ul><li>a</li></ul>');
  assert.equal(html('text\n\n##', true), '<p>text</p>');
  assert.equal(html('| a | b |\n| -', true), html('| a | b |\n|---|---|\n', true));
  assert.match(html('| a | b |\n|---|---|\n| 1 | **t', true), /<td><strong>t<\/strong><\/td>/);
});

test('while text grows, no finished block changes its kind', () => {
  const text = 'Intro with **bold** words.\n\n## Head\n\n1. one\n   - two\n2. three\n\n```ts\nconst a = `b`;\n```\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n> quote\n\n---\n\nEnd.';
  const final = md.parse(text).map((b) => b.t);
  for (let end = 1; end <= text.length; end += 1) {
    const kinds = md.parse(text.slice(0, end), true).map((b) => b.t);
    assert.deepEqual(kinds, final.slice(0, kinds.length), JSON.stringify(text.slice(0, end).slice(-20)));
  }
});

test('stays quick on hostile input', () => {
  const from = Date.now();
  for (const text of ['*'.repeat(20000), '['.repeat(5000), '`a'.repeat(5000), '**a '.repeat(4000), '> '.repeat(400) + 'x', '- '.repeat(300) + 'x', '|'.repeat(20000), '<'.repeat(20000), 'https://'.repeat(3000), '(['.repeat(3000)]) {
    md.parse(text);
    md.parse(text, true);
  }
  assert.ok(Date.now() - from < 3000, `${Date.now() - from} ms`);
});

test('very deep nesting becomes words, not a crash', () => {
  for (const text of ['> '.repeat(5000) + 'deep', '>'.repeat(20000) + 'deep', '- '.repeat(5000) + 'deep', '1. '.repeat(4000) + 'deep', '- > '.repeat(3000) + 'deep']) {
    for (const live of [false, true]) assert.match(md.toHtml(md.parse(text, live)), /deep/);
    assert.match(md.plainText(text), /deep/);
  }
  // Four times as long may take four times the work, not sixteen. Its own work is counted, whatever else the machine does.
  const work = (n) => {
    const from = process.cpuUsage();
    for (const text of ['['.repeat(6 * n), '['.repeat(3 * n) + ']'.repeat(3 * n), '!['.repeat(2 * n), '[a'.repeat(n / 30) + '](b)'.repeat(n / 30)]) md.toHtml(md.parse(text));
    const { user, system } = process.cpuUsage(from);
    return (user + system) / 1000;
  };
  work(2400);
  const [short, long] = [work(2400), work(9600)];
  assert.ok(long < Math.max(short, 5) * 9, `${short} ms, and ${long} ms for four times as much`);
});

test('plain words for screen readers', () => {
  assert.equal(md.plainText('# Done\n\n**All** 12 `tests` pass.\n\n- a\n- b'), 'Done All 12 tests pass. a b');
});

test('a piece more of a long reply touches only its end', () => {
  let touched = 0;
  // As much of a page as the view needs; it counts whose children are looked at.
  class Part {
    constructor(tag) { Object.assign(this, { tag, list: [], dataset: {}, classList: { add() {} } }); }
    get childNodes() { touched += 1; return this.list; }
    get lastChild() { return this.list.at(-1); }
    appendChild(child) { this.list.push(Object.assign(child, { parent: this })); return child; }
    append(child) { this.appendChild(child); }
    remove() { this.parent.list.splice(this.parent.list.indexOf(this), 1); }
    replaceWith(child) { this.parent.list[this.parent.list.indexOf(this)] = Object.assign(child, { parent: this.parent }); }
    setAttribute() {}
    addEventListener() {}
    get textContent() { return this.list.map((c) => c.data ?? c.textContent).join(''); }
  }
  class Words extends Part {
    constructor(data) { super('#text'); this.data = data; }
    appendData(more) { this.data += more; }
  }
  const before = [globalThis.document, globalThis.Node];
  Object.assign(globalThis, { Node: Part, document: { createElement: (tag) => new Part(tag), createTextNode: (data) => new Words(data) } });
  try {
    const view = md.markdownView();
    let text = '';
    const costs = [];
    for (let i = 0; i < 400; i += 1) {
      touched = 0;
      text += `Paragraph ${i} with **bold** words.\n\n- one\n- two ${i}\n\n`;
      view.update(text, true);
      costs.push(touched);
    }
    assert.ok(costs[399] <= costs[9], `${costs[9]} at first, ${costs[399]} at the end`);
    // What was said before may still change: then it is drawn as it is now.
    view.update(text.replace('Paragraph 0', 'Chapter 0'), false);
    assert.equal(view.el.textContent, Array.from({ length: 400 }, (_, i) => `${i ? 'Paragraph' : 'Chapter'} ${i} with bold words.onetwo ${i}`).join(''));
  } finally {
    [globalThis.document, globalThis.Node] = before;
  }
});
