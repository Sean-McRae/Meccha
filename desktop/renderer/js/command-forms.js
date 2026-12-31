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
// `planned`: the target is not built yet; until then the command replies.

const form = (kind) => (target, words = '', more = {}) => ({ form: kind, target, words, ...more });
const screen = form('screen');
const panel = form('panel');
const menu = form('menu');
const turn = (words = '') => ({ form: 'turn', target: '', words });
const reply = (words = '', at = '') => ({ form: 'reply', target: '', words, ...(at && { at }) });
const planned = { planned: true };

export const FORMS = {
  // Start
  init: turn('teach project instructions meccha.md'),
  model: menu('model.pick', 'choose change switch'),
  provider: screen('model#connection', 'api key server local connect login', planned),
  config: screen('work', 'settings options preferences', planned),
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
  voice: menu('composer.voice', 'speak dictate microphone talk'),
  'voice settings': screen('voice', 'microphone language speech'),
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
  rules: screen('memory#rules', 'keep to instructions standing', planned),
  'rules remove': screen('memory#rules', 'strike a rule', planned),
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
  memory: screen('memory', 'remember lessons notes knowledge', planned),
  'memory index': screen('memory#loads', 'what loads into a chat', planned),
  'memory open': screen('memory#registers', 'questions dead ends decisions claims', planned),
  'memory search': screen('memory#search', 'find a note', planned),
  'memory consolidate': screen('memory#loads', 'merge tidy learnings', planned),
  'memory inbox': screen('memory#proposals', 'suggested by helpers', planned),
  'memory credit': screen('memory#credit', 'how lessons did worked', planned),
  'memory adopt': screen('memory#proposals', 'take up a proposed skill', planned),
  permissions: menu('mode.pick', 'allow ask approve mode'),
  appearance: screen('appearance', 'theme colours dark light'),
  'appearance light': screen('appearance', 'bright'),
  'appearance dark': screen('appearance', 'night'),
  'appearance auto': screen('appearance', 'follow the system'),
  'appearance motion': screen('appearance', 'animation movement'),
  polish: screen('work#prompt-polish', 'clearer prompt rewrite improve', planned),
  'polish on': screen('work#prompt-polish', '', planned),
  'polish preview': screen('work#prompt-polish', 'show first', planned),
  'polish off': screen('work#prompt-polish', '', planned),
  'polish plain': reply('simpler words last answer'),
  browser: screen('security#browser', 'sign-ins logins cookies', planned),
  'browser private': screen('security#browser', 'keep nothing', planned),
  'browser keep': screen('security#browser', 'stay signed in', planned),
  'browser forget': screen('security#browser', 'delete logins cookies', planned),
  skills: screen('capabilities#skills', 'abilities ways of working'),
  agents: screen('capabilities#agents', 'kinds of helpers'),
  plugins: screen('capabilities#plugins', 'extensions add install marketplace', planned),
  'plugins search': screen('capabilities#plugins', 'find', planned),
  'plugins add': screen('capabilities#plugins', 'install', planned),
  'plugins remove': screen('capabilities#plugins', 'uninstall', planned),
  'plugins update': screen('capabilities#plugins', 'newer version', planned),
  'plugins market': screen('capabilities#plugins', 'marketplaces sources', planned),
  mcp: screen('capabilities#connectors', 'tool servers connections'),
  doctor: screen('checkup', 'health problems diagnose test', planned),
  security: screen('security', 'trust secrets safe', planned),
  'security trust': screen('security#trust', 'folder settings', planned),
  'security secrets': screen('security#secrets', 'keys passwords tokens', planned),
  'security audit': screen('security#audit', 'log events', planned),
  notify: screen('general#notifications', 'notifications alerts'),
  'notify test': screen('general#notifications', 'try a notification'),
  swarm: screen('work#agents-at-once', 'parallel how many helpers', planned),
  'swarm auto': screen('work#agents-at-once', '', planned),
  'swarm bench': screen('work#agents-at-once', 'measure speed', planned),
  hooks: screen('capabilities#hooks', 'own commands events automation', planned),
  learn: screen('memory#add', 'remember lesson', planned),
  evolve: reply('make a skill from this chat'),
};

/** Other names, as the program knows them. */
export const ALIASES = {
  commands: 'help', shortcuts: 'help', h: 'help',
  quit: 'exit', q: 'exit',
  new: 'clear', reset: 'clear',
  login: 'provider', settings: 'config',
  plugin: 'plugins', marketplace: 'plugins',
  permission: 'permissions', perms: 'permissions',
  stations: 'workflow', btw: 'quick', parallel: 'swarm',
  theme: 'appearance', background: 'appearance', bg: 'appearance',
  goal: 'mission', talk: 'inbox', commit: 'ship',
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
  const found = { name, rest: args.slice(name === sub ? 1 : 0).join(' '), ...FORMS[name] };
  return found.planned ? { ...found, form: 'reply', target: '' } : found;
}
