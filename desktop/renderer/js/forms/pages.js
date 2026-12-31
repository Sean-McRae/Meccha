// What the forms hold: each page reads a command and offers what one does
// about it. Words and lines only; form.js draws them, and the table in
// command-forms.js says which command leads where.
//
// tab     { id, label, line, lead?, empty?, top?, fields?, more?, buttons? }
//   line      what is read, or null when `top` is all there is
//   empty     [title, words] for when that is nothing
//   top       name of a part made of what the window itself knows (form.js)
//   fields    a small form: { names: [{ name, label, placeholder, long? }], send, line(values) }
//   more      behind the dots: { label, line, ask?: { title, placeholder, confirm? } }, or { label, more: [...] } for a list of its own
//   buttons   in the foot: { label, line, kind?, turn?, when?, some? }; `some`: only when there is something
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
  { label: 'Ask me before everything it sends', line: '/mission sending off' },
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
        empty: ['Nothing waits for you', 'A question from Meccha, or something that needs your yes, stands here until you answer.'],
        more: [
          { label: 'Accept messages from another computer', line: '/inbox adopt', turn: true },
          ask('Send a helper its messages again', '/inbox redeliver ', 'Which helper did not get its messages?', 'Its name', 'Send again'),
          { separator: true },
          { label: 'Details', more: [
            ask('Close a thread by its number', '/inbox close ', 'Which thread?', 't12', 'Close it'),
            ask('Open a thread again by its number', '/inbox reopen ', 'Which thread?', 't12', 'Open it'),
          ] },
        ],
        buttons: [{ label: 'Answer the mission’s questions', line: '/answer', when: 'mission' }],
      },
      { id: 'away', label: 'While you were away', line: '/catchup', empty: ['Nothing new', 'What Meccha did while you were away stands here.'] },
      { id: 'others', label: 'Other missions', line: '/digest all', empty: ['No other missions', 'Missions that run in the background stand here.'], buttons: [{ label: 'Pause them all', line: '/pause all', some: true }, { label: 'Go on with all', line: '/resume all', some: true }] },
      { id: 'history', label: 'All messages', line: '/inbox history', empty: ['No messages yet', 'What you and the helpers of a mission write to each other stands here.'] },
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
      { id: 'decisions', label: 'Decided without you', line: '/mission decisions', needs: 'mission', empty: ['Nothing was decided without you', 'When a question waits too long for you, Meccha decides and says here why. You can still choose something else.'] },
      { id: 'held', label: 'Waits for your yes', line: '/mission held', needs: 'mission', empty: ['Nothing waits for your yes', 'What Meccha may not do by itself is kept here while you are away.'] },
      { id: 'settings', label: 'How it works', lead: 'What happens when Meccha has a question for you. You can change it in the settings, under Way of working.', line: '/mission config', more: MISSION_MORE, needs: 'mission' },
    ],
  },
  team: {
    title: 'Helpers and team',
    icon: 'users',
    tabs: [
      { id: 'helpers', label: 'At work', line: '/subagents', top: 'helpers', empty: ['No helpers yet', 'Meccha gives parts of larger work to helpers. You can also ask it to.'], buttons: [{ label: 'Write to one', tab: 'who', some: true }] },
      { id: 'who', label: 'Who is there', line: '/inbox who', empty: ['Nobody is there yet', 'The helpers of a mission stand here, and you can write to each of them.'] },
      { id: 'board', label: 'The team’s work', line: '/org status', empty: ['No team yet', 'In a large mission the helpers can work as a team, each with a part of its own.'], buttons: [{ label: 'Make a team of this mission', line: '/org start organized', when: 'mission' }, { label: 'A team that explores', line: '/org start discovery', when: 'mission' }] },
      { id: 'journal', label: 'Its journal', line: '/org journal', empty: ['Nothing written yet', 'What the team tried, found and decided stands here.'] },
    ],
  },
  changes: {
    title: 'Changes',
    icon: 'file-diff',
    tabs: [
      {
        id: 'now', label: 'Not committed', line: '/diff', empty: ['No changes', 'Files that were changed stand here until they are committed.'],
        buttons: [
          { label: 'Take back the last change', line: '/undo' },
          { label: 'Get a second opinion', line: '/review', turn: true, some: true },
          { label: 'Commit and push', line: '/ship push', turn: true },
          { label: 'Commit', line: '/ship', turn: true, kind: 'primary', some: true },
        ],
      },
      { id: 'mission', label: 'This mission', line: '/diff mission', needs: 'mission', empty: ['No changes in this mission', 'Files the mission changes stand here.'] },
      { id: 'since', label: 'Since a point', line: null, empty: ['Nothing changed since then'], lead: 'A commit, a branch or a tag. Everything that changed after it is shown.', fields: { open: true, send: 'Show', shows: true, names: [{ name: 'ref', label: 'Since', placeholder: 'main', long: true }], line: (v) => `/diff since ${text(v.ref)}` } },
      { id: 'prompts', label: 'By message', line: '/checkpoints', empty: ['No changes yet', 'Each message after which files changed stands here.'], buttons: [{ label: 'Go back to an earlier point', open: 'rewind', some: true }] },
    ],
  },
  memory: {
    title: 'This chat',
    icon: 'gauge',
    tabs: [
      { id: 'context', label: 'What the model has in view', line: '/context', top: 'context', fields: { button: 'Sum up now', send: 'Sum up', optional: true, names: [{ name: 'keep', label: 'What to keep', placeholder: 'What must not be lost? You can leave this empty.', long: true }], line: (v) => `/compact ${text(v.keep)}`.trim() } },
      { id: 'cost', label: 'Tokens used', line: '/cost', empty: ['No tokens used yet', 'What the model reads and writes in this chat is counted here.'] },
      { id: 'status', label: 'Where things stand', line: '/status' },
    ],
  },
};
