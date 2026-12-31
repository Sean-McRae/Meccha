// What the forms hold: each page reads a command and offers what one does
// about it. Words and lines only; form.js draws them, and the table in
// command-forms.js says which command leads where.
//
// tab     { id, label, line, lead?, empty?, top?, fields?, more?, buttons? }
//   line      what is read, or null when `top` is all there is
//   top       name of a part made of what the window itself knows (form.js)
//   fields    a small form: { names: [{ name, label, placeholder, long? }], send, line(values) }
//   more      behind the dots: { label, line, ask?: { title, placeholder, confirm? } }
//   buttons   in the foot: { label, line, kind?, turn?, when? }
// `turn`: it goes on in the conversation, so the form closes and shows it.

const text = (v) => String(v || '').trim();
const ask = (label, line, title, placeholder, confirm = 'Change') => ({ label, ask: { title, placeholder, confirm }, line });

const MISSION_MORE = [
  ask('Change the goal', '/mission edit goal ', 'What should be reached?', 'The new goal'),
  ask('Time it may take', '/mission edit budget ', 'How long may it work?', '90m, 3h, 2d, or none'),
  ask('Tokens it may use', '/mission edit tokens ', 'How many tokens may it use?', '500k, 2000000, or none'),
  ask('When to stop', '/mission edit stop ', 'When should it stop, if the goal has no clear end?', 'For example: after three tries without progress'),
  ask('What not to do', '/mission edit nongoal ', 'What does not belong to it?', 'For example: no change to the design', 'Add'),
  ask('A check it has to pass', '/mission edit oracle ', 'Which command has to pass?', 'npm test', 'Add'),
  ask('A hidden check', '/mission seal ', 'Which command does Meccha run at the end, unseen by its helpers?', 'npm run check', 'Add'),
  { label: 'Remove the hidden checks', line: '/mission unseal' },
  { separator: true },
  { label: 'Run commands while I am away', line: '/mission commands on' },
  { label: 'Commands wait for me', line: '/mission commands off' },
  { label: 'Decide without me', line: '/mission unattended on' },
  { label: 'Questions wait for me', line: '/mission unattended off' },
  { separator: true },
  { label: 'Remove the mission', line: '/mission clear', danger: true },
];

export const PAGES = {
  needs: {
    title: 'Needs you',
    icon: 'bell',
    tabs: [
      {
        id: 'waiting', label: 'Waiting', line: '/inbox', top: 'asks',
        more: [
          ask('Give undelivered messages again', '/inbox redeliver ', 'Whose messages?', 'The helper’s name', 'Give again'),
          ask('Close a thread', '/inbox close ', 'Which thread?', 't12', 'Close it'),
          ask('Open a thread again', '/inbox reopen ', 'Which thread?', 't12', 'Open it'),
          { label: 'Accept messages from another computer', line: '/inbox adopt', turn: true },
        ],
        fields: { button: 'Answer a thread', send: 'Send', names: [{ name: 'thread', label: 'Thread', placeholder: 't12' }, { name: 'text', label: 'Your answer', placeholder: 'Your answer', long: true }], line: (v) => `/inbox reply ${text(v.thread)} ${text(v.text)}` },
        buttons: [{ label: 'Answer the mission’s questions', line: '/answer', when: 'mission' }],
      },
      { id: 'away', label: 'While you were away', line: '/catchup' },
      { id: 'others', label: 'Other missions', line: '/digest all', buttons: [{ label: 'Pause them all', line: '/pause all' }, { label: 'Go on with all', line: '/resume all' }] },
      { id: 'history', label: 'All messages', line: '/inbox history' },
    ],
  },
  mission: {
    title: 'Mission',
    icon: 'rocket',
    tabs: [
      {
        id: 'now', label: 'Now', line: '/mission status', top: 'mission', more: MISSION_MORE, needs: 'mission',
        buttons: [
          { label: 'Stop', line: '/mission stop', when: 'mission' },
          { label: 'Finish up', line: '/mission tighten', turn: true, when: 'mission', tip: 'Ends what is under way, then writes the report' },
          { label: 'Pause', line: '/mission pause', when: 'mission-runs' },
          { label: 'Go on', line: '/mission resume', turn: true, kind: 'primary', when: 'mission-paused' },
        ],
      },
      { id: 'decisions', label: 'Decided without you', line: '/mission decisions', needs: 'mission', fields: { button: 'Decide otherwise', send: 'Decide', turn: true, names: [{ name: 'id', label: 'Which one', placeholder: 'D1' }, { name: 'text', label: 'What instead', placeholder: 'Your answer', long: true }], line: (v) => `/mission overrule ${text(v.id)} ${text(v.text)}` } },
      { id: 'held', label: 'Waits for your yes', line: '/mission held', needs: 'mission' },
      { id: 'settings', label: 'How it works', line: '/mission config', more: MISSION_MORE, needs: 'mission' },
    ],
  },
  team: {
    title: 'Helpers and team',
    icon: 'users',
    tabs: [
      { id: 'helpers', label: 'At work', line: '/subagents', top: 'helpers', fields: { button: 'Write to one', send: 'Send', names: [{ name: 'name', label: 'To', placeholder: 'Its name' }, { name: 'text', label: 'Your message', placeholder: 'Your message', long: true }], line: (v) => `/inbox post @${text(v.name).replace(/^@/, '')} ${text(v.text)}` } },
      { id: 'who', label: 'Who is there', line: '/inbox who' },
      { id: 'board', label: 'The team’s work', line: '/org status', buttons: [{ label: 'Make a team of this mission', line: '/org start organized', when: 'mission' }, { label: 'A team that explores', line: '/org start discovery', when: 'mission' }] },
      { id: 'journal', label: 'Its journal', line: '/org journal' },
    ],
  },
  changes: {
    title: 'Changes',
    icon: 'file-diff',
    tabs: [
      {
        id: 'now', label: 'Not committed', line: '/diff',
        buttons: [
          { label: 'Take back the last change', line: '/undo' },
          { label: 'Get a second opinion', line: '/review', turn: true },
          { label: 'Commit and push', line: '/ship push', turn: true },
          { label: 'Commit', line: '/ship', turn: true, kind: 'primary' },
        ],
      },
      { id: 'mission', label: 'This mission', line: '/diff mission', needs: 'mission' },
      { id: 'since', label: 'Since a point', line: null, lead: 'A commit, a branch or a tag. Everything that changed after it is shown.', fields: { open: true, send: 'Show', shows: true, names: [{ name: 'ref', label: 'Since', placeholder: 'main', long: true }], line: (v) => `/diff since ${text(v.ref)}` } },
      { id: 'prompts', label: 'By message', line: '/checkpoints', buttons: [{ label: 'Go back to an earlier point', open: 'rewind' }] },
    ],
  },
  memory: {
    title: 'This conversation',
    icon: 'gauge',
    tabs: [
      { id: 'context', label: 'What the model has in view', line: '/context', top: 'context', fields: { button: 'Sum up now', send: 'Sum up', optional: true, names: [{ name: 'keep', label: 'What to keep', placeholder: 'What must not be lost? You can leave this empty.', long: true }], line: (v) => `/compact ${text(v.keep)}`.trim() } },
      { id: 'cost', label: 'Tokens used', line: '/cost' },
      { id: 'status', label: 'Where things stand', line: '/status' },
    ],
  },
};
