'use strict';

// Made-up saved states for the screenshot scenes. Nobody real, no real paths.

const hour = 3600e3;
const day = 24 * hour;
const now = Date.now();
const ATLAS = 'C:\\code\\atlas';
const HARBOR = 'C:\\code\\harbor-site';
const HOME = 'C:\\Users\\Robin';

const tool = (name, input, result, extra = {}) => ({ type: 'tool', id: `t-${Math.random().toString(36).slice(2)}`, name, input, result, summary: input.command || input.file_path || input.pattern || input.query || input.url || input.description || '', status: 'ok', startedAt: now - 9000, endedAt: now - 7000, ...extra });
const text = (t) => ({ type: 'text', text: t });
const thinking = (t) => ({ type: 'thinking', text: t });
const user = (t, attachments = []) => ({ role: 'user', text: t, attachments, at: now - hour });
const reply = (blocks, extra = {}) => ({ role: 'assistant', blocks, done: true, error: false, notes: [], status: '', model: 'sonata-large', startedAt: now - hour, endedAt: now - hour + 48200, meta: { durationMs: 48200, turns: 4, usage: { input_tokens: 18211, output_tokens: 920 }, costUsd: 0.021, subtype: 'success' }, ...extra });

const fixedDates = [
  user('The import puts bookings on the wrong day for people in the US. Can you find out why and fix it?', [{ path: `${HOME}\\Pictures\\error.png`, name: 'error.png', kind: 'image' }]),
  reply([
    thinking('Off by one day, only in the US: this smells like UTC midnight. Look at the date parsing first.'),
    text("I'll look at how dates are parsed, then reproduce the failure."),
    tool('Grep', { pattern: 'parseDate', path: 'src' }, 'src/dates.ts:12: export function parseDate(text: string)\nsrc/import.ts:41: const when = parseDate(row.date)'),
    tool('Read', { file_path: `${ATLAS}\\src\\dates.ts` }, '    10\t// Dates from the importer\n    11\t\n    12\texport function parseDate(text: string) {\n    13\t  return new Date(text);\n    14\t}'),
    tool('Bash', { command: 'npm test -- dates', description: 'Run the date tests' }, 'FAIL tests/dates.test.ts\n  × reads a plain date as local time\n    Expected: 2026-03-01\n    Received: 2026-02-28\n\nTests: 1 failed, 11 passed', { status: 'error' }),
    text('`new Date("2026-03-01")` is read as UTC, so west of Greenwich it becomes the day before. I will read plain dates as local time.'),
    tool('Edit', { file_path: `${ATLAS}\\src\\dates.ts`, old_string: 'export function parseDate(text: string) {\n  return new Date(text);\n}', new_string: 'const PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n\nexport function parseDate(text: string) {\n  const plain = PLAIN.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]);\n  return new Date(text);\n}' }, 'Updated src/dates.ts with 5 additions and 1 removal'),
    tool('Write', { file_path: `${ATLAS}\\tests\\dates-zones.test.ts`, content: "import { parseDate } from '../src/dates';\n\ntest('a plain date is the same day everywhere', () => {\n  expect(parseDate('2026-03-01').getDate()).toBe(1);\n});\n" }, 'Created tests/dates-zones.test.ts'),
    tool('Bash', { command: 'npm test -- dates' }, 'PASS tests/dates.test.ts\nPASS tests/dates-zones.test.ts\n\nTests: 13 passed'),
    text('Fixed. Plain dates like `2026-03-01` were read as midnight UTC, which is still the day before in the Americas.\n\n### What changed\n\n- **`src/dates.ts`** reads a plain date as local time. Full timestamps are unchanged.\n- **`tests/dates-zones.test.ts`** is new and covers the case from your screenshot.\n\n```ts\nconst PLAIN = /^(\\d{4})-(\\d{2})-(\\d{2})$/;\n\nexport function parseDate(text: string) {\n  const plain = PLAIN.exec(text);\n  if (plain) return new Date(+plain[1], +plain[2] - 1, +plain[3]); // local midnight\n  return new Date(text);\n}\n```\n\nAll 13 date tests pass. Bookings imported before this fix may still be a day early:\n\n| Import | Rows | Affected |\n| --- | ---: | ---: |\n| February | 1,204 | 311 |\n| March | 986 | 270 |\n\nDo you want me to correct those rows?'),
  ]),
];

const chat = (id, title, ago, fields = {}) => ({ id, workspace: ATLAS, title, sessionId: `s-${id}`, model: 'sonata-large', messages: [user(title), reply([text('Done.')])], untrusted: false, pinned: false, unread: false, draft: '', createdAt: now - ago - hour, updatedAt: now - ago, ...fields });

const chats = [
  chat('c1', 'Bookings land on the wrong day', 5 * 60e3, { messages: fixedDates }),
  chat('c2', 'Why is the nightly import so slow?', 3 * hour, { unread: true }),
  chat('c3', 'Draft the March release notes', 7 * hour, { pinned: true }),
  chat('c4', 'Move the session check into middleware', day + hour),
  chat('c5', 'Explain how refunds are booked', 2 * day),
  chat('c6', 'Compare SQLite and Postgres for the importer, with numbers from our own data', 9 * day),
  chat('h1', 'New opening hours on every page', 26 * hour, { workspace: HARBOR }),
  chat('h2', 'The map does not load on phones', 6 * day, { workspace: HARBOR }),
];

const base = (fields = {}) => ({
  version: 2,
  workspaces: [
    { path: ATLAS, name: 'atlas' },
    { path: HARBOR, name: 'harbor-site' },
    { path: HOME, name: 'Robin' },
  ],
  activeWorkspace: ATLAS,
  view: 'chat',
  chats: Object.fromEntries(chats.map((c) => [c.id, c])),
  activeChat: { [ATLAS]: null },
  permissionMode: 'acceptEdits',
  model: null,
  effort: null,
  prefs: { onboarded: true },
  ...fields,
});

const sessions = {
  [ATLAS]: [
    { id: 'cli-1', title: 'bench the parser', updated_at: new Date(now - 4 * hour).toISOString(), last_reply: 'The new parser is 3.1 times faster.' },
    { id: 'cli-2', title: 'set up the linter', updated_at: new Date(now - 3 * day).toISOString(), last_reply: 'ESLint runs on save.' },
  ],
};

const withChat = (messages, fields = {}) => {
  const c = chat('x1', fields.title || 'Bookings land on the wrong day', 60e3, { messages, ...fields });
  const s = base();
  s.chats = { ...s.chats, x1: c };
  s.activeChat = { [ATLAS]: 'x1' };
  return s;
};

module.exports = { ATLAS, HARBOR, HOME, now, hour, day, tool, text, thinking, user, reply, chat, base, sessions, withChat, fixedDates };
