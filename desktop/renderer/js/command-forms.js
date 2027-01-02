// Every command of the Meccha program and what it is in this window, in one
// table: scripts/parity.test.js holds it against the program's own lists, so
// a new command there without a form here fails.
//
//   screen  a page of the settings; target 'page' or 'page#setting'
//   panel   a part of the activity panel; target its id
//   menu    an action of the window (a menu, a dialog, a button); its id, or
//           'id#tab' for a tab of a form (forms/pages.js)
//   turn    goes to the model and is answered like a message
//   reply   runs in the chat, and what it says stands there; `at` is the form
//           that has a button for it
//
// `words` are what a person may look for instead of the command's name.

const form = (kind) => (target, words = '') => ({ form: kind, target, words });
const screen = form('screen');
const panel = form('panel');
const menu = form('menu');
const turn = (words = '') => ({ form: 'turn', target: '', words });
const reply = (words = '', at = '') => ({ form: 'reply', target: '', words, ...(at && { at }) });

export const FORMS = {
  // Start
  init: turn('teach project instructions meccha.md'),
  model: menu('model.pick', 'choose change switch'),
  provider: screen('model', 'api key server local connect login'),
  config: screen('work', 'settings options preferences'),
  'config set': reply(''),
  help: menu('help.show', 'commands what can i ask'),
  'help all': menu('help.show', 'every command'),

  // Work
  plan: menu('mode.pick', 'plan first agree before editing'),
  diff: menu('changes.show', 'changes changed files edited diff commit'),
  'diff mission': menu('changes.show#mission', 'changes of the mission'),
  'diff since': reply('changes since commit', 'changes.show#since'),
  review: turn('second opinion check changes'),
  undo: reply('take back last change', 'changes.show'),
  'undo force': reply('', 'changes.show'),
  rewind: menu('rewind.show', 'go back earlier restore checkpoint undo'),
  ship: turn('commit push git'),
  'ship push': turn('commit and push'),
  research: turn('web sources report look up'),
  verify: turn('checks tests evidence'),
  spec: turn('specification acceptance criteria'),
  ux: turn('interface audit design review'),
  checkpoints: menu('changes.show#prompts', 'file changes by prompt'),
  workflow: reply('steps from idea to commit'),

  // Session
  status: menu('context.show#status', 'where things stand'),
  resume: menu('chat.search', 'open earlier chat continue history'),
  'resume all': reply('continue every paused mission', 'needs.show#others'),
  clear: menu('chat.new', 'new chat start over fresh'),
  compact: reply('summarize shorten free context room', 'context.show'),
  rename: menu('chat.rename', 'title name'),
  copy: menu('reply.copy', 'clipboard answer code'),
  'copy all': menu('reply.copy', 'copy the whole answer'),
  export: menu('chat.export', 'save markdown file'),
  talk: menu('talk.start', 'voice mode speak listen conversation'),
  'talk key': menu('talk.start', 'voice mode speak listen'),
  voice: menu('composer.voice', 'speak dictate microphone talk'),
  'voice settings': screen('voice', 'microphone language speech'),
  'voice set': reply('change microphone language'),
  'voice off': screen('voice', 'turn speaking off'),
  exit: menu('window.close', 'quit leave close'),
  transcript: menu('chat.search', 'whole conversation read'),
  sessions: menu('chat.search', 'earlier chats history list'),
  context: menu('context.show', 'window memory full tokens'),
  cost: menu('context.show#cost', 'tokens used price'),

  // Long runs
  mission: menu('mission.show', 'goal long run autonomous'),
  'mission status': menu('mission.show', 'how far'),
  'mission edit': reply('goal budget done when', 'mission.show'),
  'mission pause': reply('halt', 'mission.show'),
  'mission resume': reply('go on', 'mission.show'),
  'mission tighten': reply('finish up final report', 'mission.show'),
  'mission stop': reply('end', 'mission.show'),
  'mission decisions': menu('mission.show#decisions', 'decided by itself'),
  'mission overrule': reply('change a decision', 'mission.show#decisions'),
  'mission held': menu('mission.show#held', 'waiting for approval'),
  'mission approve': reply('allow', 'mission.show#held'),
  'mission always': reply('allow from now on', 'mission.show#held'),
  'mission deny': reply('refuse', 'mission.show#held'),
  'mission commands': reply('run without asking', 'mission.show'),
  'mission sending': reply('may send without asking', 'mission.show'),
  'mission unattended': reply('decide without me', 'mission.show'),
  'mission config': menu('mission.show#settings', 'mission settings'),
  'mission seal': reply('hidden check audit', 'mission.show'),
  'mission unseal': reply('remove hidden checks', 'mission.show'),
  'mission clear': reply('remove', 'mission.show'),
  inbox: menu('needs.show', 'needs me questions waiting approvals'),
  'inbox history': menu('needs.show#history', 'all messages'),
  'inbox reply': reply('answer a thread', 'needs.show'),
  'inbox approve': reply('allow a held action', 'needs.show'),
  'inbox deny': reply('refuse a held action', 'needs.show'),
  'inbox press': reply('choose', 'needs.show'),
  'inbox post': reply('ask a helper', 'team.show'),
  'inbox close': reply('close a thread', 'needs.show'),
  'inbox reopen': reply('open a thread again', 'needs.show'),
  'inbox redeliver': reply('undelivered messages', 'needs.show'),
  'inbox adopt': reply('vouch for records', 'needs.show'),
  'inbox who': menu('team.show#who', 'who is there'),
  catchup: menu('needs.show#away', 'what changed while away'),
  tasks: panel('background', 'background commands running'),
  'tasks stop': reply('end a background command', 'panel.show'),
  subagents: menu('team.show', 'helpers at work'),
  todos: panel('plan', 'steps progress'),
  rules: screen('memory#rules', 'keep to instructions standing'),
  'rules remove': screen('memory#rules', 'strike a rule'),
  quick: reply('side question by the way'),
  answer: reply('answer mission questions', 'needs.show'),
  digest: menu('needs.show#others', 'background missions news'),
  'digest all': menu('needs.show#others', 'every background mission'),
  org: menu('team.show#board', 'team board organization'),
  'org status': menu('team.show#board', 'team board'),
  'org start': reply('make a team', 'team.show#board'),
  'org journal': menu('team.show#journal', 'team journal'),
  'pause all': reply('halt every mission', 'needs.show#others'),

  // Setup
  tidy: reply('free space disk room old copies for undoing clean up'),
  memory: screen('memory', 'remember lessons notes knowledge'),
  'memory index': screen('memory#loads', 'what loads into a chat'),
  'memory open': screen('memory#registers', 'questions dead ends decisions claims'),
  'memory search': screen('memory#search', 'find a note'),
  'memory consolidate': screen('memory#loads', 'merge tidy learnings'),
  'memory inbox': screen('memory#proposals', 'suggested by helpers'),
  'memory accept': reply('keep what a helper proposed'),
  'memory leave': reply('set a proposal aside'),
  'memory read': reply('one thing remembered'),
  'memory change': reply('say a lesson anew'),
  'memory forget': reply('delete a lesson'),
  'memory undo': reply('take a change back'),
  'memory add': menu('memory.open', 'remember something'),
  'memory reach': reply('for this folder or everywhere'),
  'memory link': reply('two things belong together'),
  'memory unlink': reply('take a link away'),
  'memory join': reply('merge make one of two'),
  'memory tidy': reply('merge duplicates twice double remember what i said'),
  'memory apart': reply('take a merged one apart again'),
  'memory keep': reply('remember for good from this chat'),
  'memory clear': menu('memory.clear', 'purge all delete everything wipe reset erase'),
  'memory sort': reply('what is about me everywhere'),
  'memory graph': menu('memory.open', 'picture map network web'),
  'memory brain': menu('memory.open', 'project brain second brain ideas'),
  'memory credit': screen('memory#credit', 'how lessons did worked'),
  'memory adopt': screen('memory#proposals', 'take up a proposed skill'),
  permissions: menu('mode.pick', 'allow ask approve mode'),
  appearance: screen('appearance', 'theme colours dark light'),
  'appearance light': screen('appearance', 'bright'),
  'appearance dark': screen('appearance', 'night'),
  'appearance auto': screen('appearance', 'follow the system'),
  'appearance motion': screen('appearance', 'animation movement'),
  polish: screen('work#prompt-polish', 'clearer prompt rewrite improve'),
  'polish on': screen('work#prompt-polish', ''),
  'polish preview': screen('work#prompt-polish', 'show first'),
  'polish off': screen('work#prompt-polish', ''),
  'polish plain': reply('simpler words last answer'),
  browser: screen('security#browser', 'sign-ins logins cookies'),
  'browser private': screen('security#browser', 'keep nothing'),
  'browser keep': screen('security#browser', 'stay signed in'),
  'browser forget': screen('security#browser', 'delete logins cookies'),
  skills: screen('capabilities#skills', 'abilities ways of working'),
  'skills edit': reply('open one in the editor'),
  'skills remove': reply('take one away'),
  'skills keep': reply('confirm one written with the web in view'),
  'skills back': reply('what a skill said before'),
  reload: reply('read skills plugins commands helpers anew refresh'),
  agents: screen('capabilities#agents', 'kinds of helpers'),
  plugins: screen('capabilities#plugins', 'extensions add install marketplace'),
  'plugins search': screen('capabilities#plugins', 'find'),
  'plugins add': screen('capabilities#plugins', 'install'),
  'plugins remove': screen('capabilities#plugins', 'uninstall'),
  'plugins update': screen('capabilities#plugins', 'newer version'),
  'plugins market': screen('capabilities#plugins', 'marketplaces sources'),
  mcp: screen('capabilities#connectors', 'tool servers connections'),
  doctor: screen('checkup', 'health problems diagnose test'),
  security: screen('security', 'trust secrets safe'),
  'security trust': screen('security#trust', 'folder settings'),
  'security secrets': screen('security#secrets', 'keys passwords tokens'),
  'security audit': screen('security#audit', 'log events'),
  'security settings': reply('new in your settings left out rules hooks by hand'),
  notify: screen('general#notifications', 'notifications alerts'),
  'notify test': screen('general#notifyTest', 'try a notification'),
  swarm: screen('work#agents-at-once', 'parallel how many helpers'),
  'swarm auto': screen('work#agents-at-once', ''),
  'swarm bench': screen('work#agents-at-once', 'measure speed'),
  hooks: screen('capabilities#hooks', 'own commands events automation'),
  learn: screen('memory#add', 'remember lesson'),
  evolve: reply('make a skill from this chat'),
};

/**
 * What a command takes, in words, and one example of it: [takes, example].
 * One that stands alone is not here. scripts/parity.test.js holds this against
 * the program's lists too.
 */
export const TAKES = {
  model: ['a name, if you like', '/model sonata'],
  config: ['what to look for, if you like', '/config notify'],
  'config set': ['a setting and its value', '/config set browser-sign-ins keep-none'],
  help: ['a command, if you like', '/help rewind'],
  plan: ['what to plan, if you like', '/plan move the photos to one folder'],
  diff: ['a file, if you like', '/diff notes.md'],
  'diff since': ['a commit', '/diff since main'],
  review: ['what to look at, if you like', '/review the error messages'],
  undo: ['“force” to take it back although the file has changed since', '/undo force'],
  rewind: ['how many messages back, if you like', '/rewind 2'],
  ship: ['a message for the commit, if you like', '/ship Correct the dates'],
  research: ['a question', '/research which heat pump suits an old house'],
  verify: ['what to check, if you like', '/verify the import'],
  spec: ['what it is about', '/spec a booking form'],
  ux: ['what to look at, if you like', '/ux the start page'],
  resume: ['the id of a chat, if you like', '/resume 3f2a9c'],
  rename: ['a name', '/rename Garden plan'],
  copy: ['which block of code, or “all”, if you like', '/copy 2'],
  export: ['a file name, if you like', '/export garden.md'],
  talk: ['“key” to listen only while you want it, if you like', '/talk key'],
  voice: ['“settings” or “off”, if you like', '/voice settings'],
  'voice set': ['a setting and its value', '/voice set language German'],
  mission: ['a goal, if you like', '/mission sort ten years of photos by trip'],
  'mission edit': ['what to change and how, if you like', '/mission edit goal sort only the last year'],
  'mission overrule': ['which decision, and what to do instead', '/mission overrule D1 keep both'],
  'mission approve': ['which one', '/mission approve H1'],
  'mission always': ['which one', '/mission always H1'],
  'mission deny': ['which one', '/mission deny H1'],
  'mission commands': ['“on” or “off”', '/mission commands on'],
  'mission unattended': ['“on” or “off”', '/mission unattended off'],
  'mission seal': ['a command that checks the work', '/mission seal npm test'],
  inbox: ['what to do, if you like', '/inbox history'],
  'inbox reply': ['which thread, and your answer', '/inbox reply t12 the blue one'],
  'inbox approve': ['which one', '/inbox approve H1'],
  'inbox deny': ['which one', '/inbox deny H1'],
  'inbox press': ['which message, and what to choose', '/inbox press m14 keep'],
  'inbox post': ['a helper, and what to say', '/inbox post @scout look at the export too'],
  'inbox close': ['which thread', '/inbox close t12'],
  'inbox reopen': ['which thread', '/inbox reopen t12'],
  'inbox redeliver': ['a helper', '/inbox redeliver scout'],
  catchup: ['how far back, if you like', '/catchup 2h'],
  tasks: ['“stop” and which one, if you like', '/tasks stop b1'],
  'tasks stop': ['which one', '/tasks stop b1'],
  subagents: ['which helper, if you like', '/subagents 2'],
  rules: ['“remove” and its number, if you like', '/rules remove 2'],
  quick: ['what you want to know', '/quick what does this folder hold'],
  answer: ['the question and your answer, if you like', '/answer Q1 the first one'],
  digest: ['“all” for every mission', '/digest all'],
  org: ['“start” or “journal”, if you like', '/org journal'],
  'org start': ['“organized” or “discovery”, if you like', '/org start discovery'],
  memory: ['what to do, if you like', '/memory search dates'],
  'memory search': ['words', '/memory search dates'],
  'memory accept': ['which one, or “all”', '/memory accept all'],
  'memory leave': ['which one, or “all”', '/memory leave all'],
  'memory read': ['which one', '/memory read 1a2b'],
  'memory change': ['which one, and the new words', '/memory change 1a2b use tabs'],
  'memory forget': ['which one', '/memory forget 1a2b'],
  'memory add': ['“everywhere” or “folder” if you like, and the words', '/memory add everywhere use metric units'],
  'memory reach': ['which one, and “everywhere” or “folder”', '/memory reach 1a2b everywhere'],
  'memory link': ['two of them', '/memory link 1a2b 3c4d'],
  'memory unlink': ['two of them', '/memory unlink 1a2b 3c4d'],
  'memory join': ['two of them, and the words for both', '/memory join 1a2b 3c4d use tabs everywhere'],
  'memory apart': ['which one', '/memory apart 1a2b'],
  'memory keep': ['which one', '/memory keep 1a2b'],
  'memory clear': ['what to clear, if you like', '/memory clear notes'],
  'memory graph': ['“all” or “chat”, if you like', '/memory graph all'],
  'memory brain': ['which one, if you like', '/memory brain night-import'],
  skills: ['what to do, if you like', '/skills edit release-notes'],
  'skills edit': ['which one', '/skills edit release-notes'],
  'skills remove': ['which one', '/skills remove release-notes'],
  'skills keep': ['which one', '/skills keep release-notes'],
  'skills back': ['which one', '/skills back release-notes'],
  'memory adopt': ['a skill', '/memory adopt release-notes'],
  permissions: ['a mode, if you like', '/permissions plan'],
  appearance: ['a theme, “light”, “dark” or “auto”, if you like', '/appearance dark'],
  polish: ['“on”, “preview”, “off” or “plain”, if you like', '/polish preview'],
  browser: ['“private”, “keep” or “forget”, if you like', '/browser private'],
  plugins: ['“search”, “add” or “remove” and a name, if you like', '/plugins search maps'],
  security: ['“trust”, “secrets” or “audit”, if you like', '/security audit'],
  notify: ['“test” to try it', '/notify test'],
  swarm: ['a number, or “auto”, if you like', '/swarm 4'],
  learn: ['what to remember', '/learn dates are written day first'],
  evolve: ['a name, if you like', '/evolve release-notes'],
};

/** "[what to keep]" → "what to keep, if you like": the same for a command nobody here knows. */
export function inWords(usage) {
  const parts = String(usage || '').match(/\[[^\]]*\]|<[^>]*>|[^\s[<]+/g) || [];
  return parts
    .map((part) => {
      const names = part.replace(/^\[|\]$/g, '').replace(/[<>]/g, '').split('|').map((n) => n.trim()).filter(Boolean);
      const words = names.length > 1 ? `${names.slice(0, -1).join(', ')} or ${names[names.length - 1]}` : names[0] || '';
      return words && part[0] === '[' ? `${words}, if you like` : words;
    })
    .filter(Boolean)
    .join(' ');
}

/** Other names, as the program knows them. */
export const ALIASES = {
  commands: 'help', shortcuts: 'help', h: 'help',
  quit: 'exit', q: 'exit',
  new: 'clear', reset: 'clear',
  login: 'provider', settings: 'config',
  plugin: 'plugins', marketplace: 'plugins',
  'reload-skills': 'reload', 'reload-plugins': 'reload', refresh: 'reload',
  permission: 'permissions', perms: 'permissions',
  stations: 'workflow', btw: 'quick', parallel: 'swarm',
  theme: 'appearance', background: 'appearance', bg: 'appearance',
  goal: 'mission', commit: 'ship',
  notifications: 'notify', usage: 'cost',
  subagent: 'subagents', todo: 'todos', bashes: 'tasks',
};

/**
 * What a line like `/memory search tests` is here: { name, rest, form, target,
 * words }, where `rest` is what stands behind the command. null for a command
 * or skill of the person's own (they answer in the chat).
 */
export function formOf(line) {
  const [head = '', ...args] = String(line || '').trim().replace(/^\//, '').split(/\s+/);
  const first = head.toLowerCase();
  const command = ALIASES[first] || first;
  const sub = args.length ? `${command} ${args[0].toLowerCase()}` : '';
  const name = Object.hasOwn(FORMS, sub) ? sub : Object.hasOwn(FORMS, command) ? command : '';
  if (!name) return null;
  return { name, rest: args.slice(name === sub ? 1 : 0).join(' '), ...FORMS[name] };
}
