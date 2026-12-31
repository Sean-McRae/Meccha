'use strict';

// What the Meccha program says to the settings, for the pictures: words as it
// writes them, and the facts beside them (`data`, docs/LIVE.md). A scene's own
// `commands` win. The longer line stands before the shorter one.

const act = (label, line) => ({ label, line });
const remembered = (id, section, text, about, { look = false, lesson = false, everywhere = false, adopt = '' } = {}) => ({
  id, section, text, about, look, path: `C:\\code\\atlas\\.meccha\\memory\\${id}.md`,
  change: lesson ? `/memory change ${id} ` : null,
  actions: [act('Read', `/memory read ${id}`), ...(adopt ? [act('Take it up', `/memory adopt ${adopt}`)] : []), ...(lesson ? [act(everywhere ? 'Only in this project' : 'Everywhere', `/memory move ${id}`)] : []), act('Forget', `/memory forget ${id}`)],
});
const memory = [
  remembered('a1', 'Waiting for you', 'Skill import-check: Runs the importer on the sample files before a change is called done', 'learned from two fixed failures', { look: true, adopt: 'import-check' }),
  remembered('b1', 'You asked for', 'Run the date tests with a time zone west of Greenwich', '2 days ago · in this project', { lesson: true }),
  remembered('b2', 'You asked for', 'Answer in short sentences, without lists for two points', '3 weeks ago · everywhere', { lesson: true, everywhere: true }),
  remembered('c1', 'Noted while working', 'The importer reads dates as they stand in the file; the API wants them in UTC', 'yesterday · checked'),
  remembered('c2', 'Noted while working', 'The sample files in tests/data are generated: change the script, not the files', '5 days ago · not checked since src/import.ts changed', { look: true }),
  remembered('d1', 'What worked', 'Make the nightly import finish before six', 'last week · 7 steps'),
];

const set = (name, label, section, value, about, options, extra = {}) => ({ name, label, section, value, about, from: 'yours', kept: '', actions: options.map((o) => act(o, `/config set ${name} ${o.replace(/ /g, '-')}`)), ...extra });
const settings = [
  { name: 'model', label: 'Model', section: 'Model', value: 'sonata-large', about: '', actions: [act('More', '/model')] },
  set('look-first', 'Look first', 'Work', 'on', 'Look at the real thing on the web before starting work that rests on it', ['on', 'off'], { from: 'default' }),
  set('second-opinion', 'Second opinion', 'Work', 'on', 'Have larger changes reviewed by a separate agent', ['on', 'off'], { from: 'default' }),
  set('agents-at-once', 'Agents at once', 'Work', 'automatic', 'How many agents may work side by side', ['automatic', '1', '2', '4', '8', '16'], { from: 'default' }),
  set('questions', 'Questions', 'Work', 'wait 15 minutes', 'How long a mission\'s question waits for you before advisers decide it', ['wait 5 minutes', 'wait 15 minutes', 'wait an hour', 'do not wait', 'wait a minute']),
  set('advisers', 'Advisers', 'Work', '3', 'How many advisers decide a question together', ['3', '4', '5'], { from: 'default' }),
  set('sandbox', 'Sandbox', 'Safety', 'off', 'Commands run as you would run them', ['off', 'write here only', 'read only'], { from: 'this folder' }),
  set('prompt-polish', 'Prompt polish', 'Input', 'off', 'Turn what you type into a clear prompt before it is sent', ['on', 'ask me', 'off'], { from: 'default' }),
  set('notify-me', 'Notify me', 'Notices', 'when I am away', 'When something needs you or is done, through this terminal', ['when I am away', 'always', 'never'], { from: 'default' }),
  set('on-the-desktop-too', 'On the desktop too', 'Notices', 'off', 'Also as a notification of your system', ['off', 'on'], { from: 'default' }),
  set('keep-what-worked', 'Keep what worked', 'Memory', 'on', 'When a check proves a result, note the steps for similar work', ['on', 'off'], { from: 'default' }),
  set('recheck-notes', 'Recheck notes', 'Memory', 'on', 'While idle in the background, check notes that became doubtful', ['on', 'off'], { from: 'default' }),
];

const plugin = (name, fact, about, verbs) => ({ name, fact, about, actions: verbs.map(([label, verb]) => act(label, `/plugins ${verb} ${name}`)) });
const mine = (off) => [off ? ['Switch on', 'on'] : ['Switch off', 'off'], ['Update', 'update'], ['Remove', 'remove']];

module.exports = {
  '/memory read': { markdown: '## The importer reads dates as they stand in the file\n\nPlain dates have no time zone. `parseDate` must read them as local days; the API wants UTC, so `toApi` turns them.\n\nChecked yesterday · .meccha/memory/dates.md' },
  '/memory search': { markdown: '- **notes/dates.md** — Plain dates have no time zone\n- **decisions** — D4: dates leave the importer in UTC' },
  '/memory index': { markdown: '- Run the date tests with a time zone west of Greenwich\n- The importer reads dates as they stand in the file\n\nThis is what loads into a new session.' },
  '/memory open': { markdown: '### Questions\n\n- **Q2** Which time zone do bookings from ships have?\n\n### Dead ends\n\n- **X1** Reading dates with the system locale: the server has another one' },
  '/memory credit': { markdown: '- **Run the date tests west of Greenwich** — 6 of 6 checks passed with it\n- **import-check** — 3 of 4 checks passed with it' },
  '/memory inbox': { markdown: 'Merged 2 proposals. None contradict what is known.' },
  '/memory consolidate': { markdown: '✓ **Memory consolidated** · 2 learnings', ms: 900 },
  '/memory undo': { markdown: '✓ **Taken back**' },
  '/memory': { markdown: '## Memory', data: { kind: 'memory', items: memory } },
  '/learn': { markdown: '✓ **Remembered** · kept for this folder' },
  '/rules remove': { markdown: 'No longer held to: Use UTC everywhere' },
  '/rules': { markdown: '1. Do not touch the generated files', data: { kind: 'rules', rules: [{ number: 1, text: 'Do not touch the generated files in tests/data.', actions: [act('Strike', '/rules remove 1')] }, { number: 2, text: 'Tell me before you add a dependency.', actions: [act('Strike', '/rules remove 2')] }] } },
  '/config set': { markdown: '✓ **Saved**' },
  '/config': { markdown: '## Config', data: { kind: 'config', settings } },
  '/swarm bench': { markdown: '✓ **4 at once** is the fastest for sonata-large', ms: 900 },
  '/swarm': { markdown: '- **Slots:** 0 of 4 in use\n- **Limit:** auto · measured 4 on Mar 1 18:20\n- **Throughput:** 1→61 · 2→104 · 4→171 · 8→168 tok/s' },
  '/security secrets': { markdown: '- **EXAMPLE\\_API\\_KEY** — environment · models.example.com\n- **DATABASE\\_URL** — .env · asks for any host' },
  '/security trust': { markdown: '✓ **Trusted this folder**' },
  '/security': { markdown: '- **sending data:** asks when something from the web could be behind it\n- **sites allowed:** docs.example.com\n- **secrets:** 2 hidden from the model' },
  '/browser': { markdown: 'The browser keeps your logins in ~/AppData/Roaming/meccha/browser, which only you can read.' },
  '/plugins search': { markdown: '', data: { kind: 'plugins', title: 'Plugins for “maps”', plugins: [plugin('map-maker', '', 'Draws maps from tables of places, with a skill for legible labels', [['Install', 'add']]), plugin('globe@studio', 'needs blender, not on this computer', 'Scenes of the globe with clouds and light', [['Install', 'add']]), plugin('charts', 'installed', 'Charts that say one thing each', [])] } },
  '/plugins market': { markdown: '', data: { kind: 'plugins', title: 'Marketplaces', plugins: [plugin('meccha', '40 plugins', 'github.com/Sean-McRae/Meccha', []), plugin('studio', '6 plugins', 'https://plugins.example.com/studio.git', [])] } },
  '/plugins add': { markdown: '✓ **Installed map-maker** · 1 skill', ms: 900 },
  '/plugins': { markdown: '', data: { kind: 'plugins', title: 'Plugins', plugins: [plugin('charts', '1.2.0', 'Charts that say one thing each · 2 skills', mine(false)), plugin('scene-tools', '0.4.1, off', 'Tool server for a 3D editor · 1 skill, 1 tool server', mine(true))] } },
  '/hooks': { markdown: '', data: { kind: 'hooks', hooks: { PostToolUse: [{ matcher: 'Edit|Write', hooks: [{ type: 'command', command: 'npx prettier --write "$FILE"' }] }], Stop: [{ hooks: [{ type: 'command', command: 'npm test -- --changed' }] }] } } },
  '/voice settings': { markdown: '', ask: { kind: 'question', title: 'Voice', questions: [{ header: '', question: 'Which setting?', other: false, options: [{ label: 'Microphone', description: 'System default · Headset microphone' }, { label: 'Language', description: 'Detect automatically' }, { label: 'When you finish', description: 'Leave it in the prompt to review' }] }] } },
};
