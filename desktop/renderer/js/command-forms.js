// Every command of the Meccha program and what it is in this window, in one
// table: scripts/parity.test.js holds it against the program's own lists, so
// a new command there without a form here fails.
//
//   screen  a page of the settings; target 'page' or 'page#setting'
//   panel   a part of the activity panel; target its id
//   menu    an action of the window (a menu, a dialog, a button); its id
//   turn    goes to the model and is answered like a message
//   reply   runs in the chat, and what it says stands there
//
// `words` are what a person may look for instead of the command's name.
// `planned`: the target is not built yet; until then the command replies.

const form = (kind) => (target, words = '', more = {}) => ({ form: kind, target, words, ...more });
const screen = form('screen');
const panel = form('panel');
const menu = form('menu');
const turn = (words = '') => ({ form: 'turn', target: '', words });
const reply = (words = '') => ({ form: 'reply', target: '', words });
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
  diff: panel('files', 'changes changed files edited'),
  'diff mission': panel('files', 'changes of the mission'),
  'diff since': reply('changes since commit'),
  review: turn('second opinion check changes'),
  undo: menu('chat.rewind', 'take back last change', planned),
  'undo force': reply(''),
  rewind: menu('chat.rewind', 'go back earlier restore checkpoint', planned),
  ship: turn('commit push git'),
  'ship push': turn('commit and push'),
  research: turn('web sources report look up'),
  verify: turn('checks tests evidence'),
  spec: turn('specification acceptance criteria'),
  ux: turn('interface audit design review'),
  checkpoints: menu('chat.rewind', 'file changes by prompt', planned),
  workflow: reply('steps from idea to commit'),

  // Session
  status: panel('context', 'where things stand', planned),
  resume: menu('chat.search', 'open earlier chat continue history'),
  'resume all': reply('continue every paused mission'),
  clear: menu('chat.new', 'new chat start over fresh'),
  compact: reply('summarize shorten free context room'),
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
  context: panel('context', 'window memory full tokens', planned),
  cost: panel('context', 'tokens used price', planned),

  // Long runs
  mission: panel('mission', 'goal long run autonomous'),
  'mission status': panel('mission', 'how far'),
  'mission edit': reply('goal budget done when'),
  'mission pause': reply('halt'),
  'mission resume': reply('go on'),
  'mission tighten': reply('finish up final report'),
  'mission stop': reply('end'),
  'mission decisions': reply('decided by itself'),
  'mission overrule': reply('change a decision'),
  'mission held': reply('waiting for approval'),
  'mission approve': reply('allow'),
  'mission always': reply('allow from now on'),
  'mission deny': reply('refuse'),
  'mission commands': reply('run without asking'),
  'mission unattended': reply('decide without me'),
  'mission config': reply('mission settings'),
  'mission seal': reply('hidden check audit'),
  'mission unseal': reply('remove hidden checks'),
  'mission clear': reply('remove'),
  inbox: panel('needs', 'needs me questions waiting approvals', planned),
  'inbox history': reply('all messages'),
  'inbox reply': reply('answer a thread'),
  'inbox approve': reply('allow a held action'),
  'inbox deny': reply('refuse a held action'),
  'inbox press': reply('choose'),
  'inbox post': reply('ask a helper'),
  'inbox close': reply('close a thread'),
  'inbox reopen': reply('open a thread again'),
  'inbox redeliver': reply('undelivered messages'),
  'inbox adopt': reply('vouch for records'),
  'inbox who': reply('who is there'),
  catchup: menu('chat.catchup', 'what changed while away', planned),
  tasks: panel('background', 'background commands running'),
  'tasks stop': reply('end a background command'),
  subagents: panel('agents', 'helpers at work'),
  todos: panel('plan', 'steps progress'),
  rules: screen('memory#rules', 'keep to instructions standing', planned),
  'rules remove': screen('memory#rules', 'strike a rule', planned),
  quick: reply('side question by the way'),
  answer: reply('answer mission questions'),
  digest: menu('chat.catchup', 'background missions news', planned),
  'digest all': reply('every background mission'),
  org: panel('team', 'team board organization', planned),
  'org status': panel('team', 'team board', planned),
  'org start': reply('make a team'),
  'org journal': reply('team journal'),
  'pause all': reply('halt every mission'),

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
