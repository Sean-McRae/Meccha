'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// The clock is written as this computer writes it.
const clock = (h, m) => new Date(2026, 2, 4, h, m).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
const load = () => import('../renderer/js/chat-export.js');

const chat = {
  title: 'Bookings land on the wrong day',
  workspace: 'C:\\code\\atlas',
  model: 'sonata-large',
  createdAt: new Date(2026, 2, 3, 9, 5).getTime(),
  messages: [
    { role: 'user', text: '# Look\nWhy is it off by one?', attachments: [{ path: 'C:\\a\\error.png', name: 'error.png', kind: 'image' }] },
    {
      role: 'assistant',
      done: true,
      meta: { durationMs: 125000 },
      blocks: [
        { type: 'thinking', text: 'hidden' },
        { type: 'tool', name: 'Bash', summary: 'npm test -- `dates`', status: 'error', result: 'raw output' },
        { type: 'tool', name: 'Edit', summary: 'src/dates.ts', status: 'ok' },
        { type: 'tool', name: 'issues__list', summary: '', status: 'denied' },
        { type: 'text', text: '## Fixed\n\n```sh\n# not a heading\n```' },
      ],
    },
    { role: 'user', text: 'Go on', attachments: [] },
    { role: 'assistant', done: true, stopped: true, blocks: [] },
  ],
};

test('a chat reads well as Markdown', async () => {
  const { chatToMarkdown } = await load();
  const md = chatToMarkdown(chat, { now: new Date(2026, 2, 4, 10, 0).getTime() });
  assert.equal(
    md,
    [
      '# Bookings land on the wrong day',
      `- Folder: \`C:\\code\\atlas\`\n- Started: Tuesday 3 March 2026, ${clock(9, 5)}\n- Model: sonata-large\n- Saved from Meccha: Wednesday 4 March 2026, ${clock(10, 0)}`,
      '## You',
      '### Look\nWhy is it off by one?',
      '- Attached: `C:\\a\\error.png`',
      '## Meccha',
      '- Ran `` npm test -- `dates` `` (failed)\n- Edited `src/dates.ts`\n- Used issues__list (not allowed)',
      '#### Fixed\n\n```sh\n# not a heading\n```',
      '*Took 2 min 5 s*',
      '## You',
      'Go on',
      '## Meccha',
      '> Stopped here.\n',
    ].join('\n\n')
  );
});

test('file names every system accepts', async () => {
  const { exportName } = await load();
  assert.equal(exportName('What: "now"?'), 'What now.md');
  assert.equal(exportName('a/b\\c.'), 'a b c.md');
  assert.equal(exportName('con'), 'Chat con.md');
  assert.equal(exportName('   '), 'Chat.md');
  assert.ok(exportName('x'.repeat(300)).length <= 83);
});
