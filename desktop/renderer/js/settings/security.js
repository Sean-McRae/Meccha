import { state, currentChat, shortPath } from '../state.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { toast } from '../ui/toast.js';
import { confirmDialog } from '../ui/dialog.js';
import { section, errorText } from './kit.js';
import { runLine, facts, folderTrust, sessionAnew, chatsAnew } from './session.js';
import { factRow, factList, place, trouble, words, nothing } from './facts.js';

// The program's names for what it writes down, in words.
const EVENTS = {
  held: ['Held for you', 'hand'],
  'held-approved': ['You allowed what was held', 'circle-check'],
  'egress-ask': ['Asked before sending data out', 'upload'],
  'egress-approved': ['You allowed data to go out', 'upload'],
  'reviewer-released': ['The reviewer let it through', 'circle-check'],
  'reviewer-held': ['The reviewer held it back', 'hand'],
  'bypass-on': ['Full access was turned on', 'triangle-alert'],
  'bypass-off': ['Full access was turned off', 'shield-check'],
  'bypass-mission': ['A mission began with full access', 'triangle-alert'],
  trust: ['A folder was trusted', 'shield-check'],
  trusted: ['A folder was trusted', 'shield-check'],
  'trust-revoked': ['A folder is no longer trusted', 'shield-off'],
  restricted: ['A folder’s own settings were left out', 'shield'],
  scope: ['The boundary of the work', 'shield'],
  canary: ['A bait secret was touched', 'octagon-x'],
  'mcp-pin-changed': ['A tool of a connector changed', 'triangle-alert'],
  'mcp-pin-accepted': ['You accepted a changed tool', 'circle-check'],
  'refused-from-agent': ['Refused: only you may do this', 'circle-x'],
  'daemon-refused': ['Refused by the background service', 'circle-x'],
  'daemon-control': ['The background service was told something', 'server'],
  'daemon-freeze': ['All missions were paused', 'pause'],
  'daemon-shutdown': ['The background service was ended', 'server'],
};
// What the program says of a folder. What a chat has read and may reach is the chat's own.
const FOLDER = { 'sending data': 'Sending data out', secrets: 'Secrets', '/rewind': 'Going back' };

/** The facts of a folder as rows: { name, detail }. */
export const folderRows = (known) =>
  known.facts.filter((f) => FOLDER[f.name]).map((f) => ({ name: FOLDER[f.name], detail: String(f.value).split(' · /')[0].replace(/^./, (c) => c.toUpperCase()) }));

/** What the program leaves out of the person's own settings, because they did not set it in Meccha, in words; '' when nothing is. */
export const leftOut = (known) => {
  const n = parseInt((known.facts.find((f) => f.name === 'your settings') || {}).value, 10);
  return n > 0 ? `${n === 1 ? 'One entry' : `${n} entries`} in your own settings did not come in through Meccha.` : '';
};

/** The secrets by name; their values never come here. */
export const secretRows = (known) => known.secrets.map((s) => ({ name: s.name, detail: [s.source, s.hosts.length ? `goes to ${s.hosts.join(', ')}` : 'you are asked for each host'].filter(Boolean).join(' · ') }));

const LOUD = new Set(['canary', 'mcp-pin-changed', 'bypass-on', 'bypass-mission']);

/** One line of the log: { name, detail, mark, tone, at }. */
export function eventRow(event) {
  const [name, mark] = EVENTS[event.kind] || [event.kind ? event.kind[0].toUpperCase() + event.kind.slice(1).replace(/-/g, ' ') : 'Event', 'circle-dot'];
  const at = new Date(event.ts);
  return {
    name,
    mark,
    tone: LOUD.has(event.kind) ? 'warn' : '',
    detail: [event.subject, event.target, event.detail].map((part) => String(part || '').replace(/\s+/g, ' ').trim()).filter(Boolean).join(' · '),
    at: at.getTime(),
  };
}

const call = async (name, ...args) => {
  try {
    return (await window.meccha[name](...args)) || { ok: false };
  } catch (err) {
    return { ok: false, error: errorText(err) };
  }
};

export default {
  id: 'security',
  title: 'Security',
  icon: 'shield',
  entries: [
    { id: 'trust', label: 'Trusted folders', words: 'trust restricted folder settings hooks allow revoke' },
    { id: 'secrets', label: 'Secrets', words: 'keys passwords tokens hidden names env' },
    { id: 'browser', label: 'Browser sign-ins', words: 'logins cookies sites private forget delete' },
    { id: 'audit', label: 'Security log', words: 'events audit history intact whole changed' },
  ],
  build(ctx) {
    const here = () => state.activeWorkspace;

    // ── This folder, and the others ──
    const said = h('div', { role: 'status' });
    const now = place({ ctx, label: 'Looking at this folder', load: () => runLine('/security'), title: 'The state of this folder could not be read.', draw: (res) => {
      const trust = folderTrust();
      const known = facts(res, 'security');
      const look = trust === 'restricted'
        ? { tone: '', mark: 'shield', title: 'This folder’s own settings are off.', text: 'It brings settings of its own, such as commands that run by themselves. They count only once you trust the folder.' }
        : { tone: 'ok', mark: 'shield-check', title: trust === 'trusted' ? 'Nothing of this folder is held back.' : 'What holds for this folder', text: '' };
      return [
        h('div.state-line', { class: look.tone }, icon(look.mark, 18), h('div.grow', h('strong', look.title), look.text ? h('p', look.text) : null),
          trust === 'restricted' ? h('button.btn', { type: 'button', onclick: (ev) => decide(ev.currentTarget, '/security trust', 'The folder was not trusted.') }, 'See what it brings') : null),
        known && known.restricted.length ? h('ul.known-said', known.restricted.map((one) => h('li.selectable', one))) : null,
        known && leftOut(known) ? h('div.state-line', icon('shield', 18), h('div.grow', h('strong', leftOut(known)), h('p', 'You may have changed the file yourself, or a program did. This does nothing until you take it.')),
          h('button.btn', { type: 'button', onclick: (ev) => decide(ev.currentTarget, '/security settings', 'Your settings stay as they were.') }, 'See what it is')) : null,
        known ? factList(folderRows(known).map(factRow)) : words(res),
      ];
    } });
    async function decide(button, line, failed) {
      button.disabled = true;
      // The program shows what it would do, and asks.
      const res = await runLine(line);
      if (!ctx.alive()) return;
      button.disabled = false;
      clear(said).append(res.ok ? words(res) || '' : trouble(res, failed));
      await chatsAnew(here());
      sessionAnew();
      now.read();
      folders.read();
    }
    const folders = place({ ctx, label: 'Reading the trusted folders', load: () => call('folderTrusted'), title: 'The trusted folders could not be read.', draw: (res) => {
      if (!res.folders.length) return h('p.set-text', 'You have not trusted any folder.');
      return factList(res.folders.map(({ folder, at }) => factRow({ id: folder, name: shortPath(folder), at: Date.parse(at), actions: [{ label: 'Stop trusting', run: async () => {
        const done = await call('folderRevoke', folder);
        if (!ctx.alive()) return;
        clear(said);
        if (!done.ok) return said.append(trouble(done, 'This folder is still trusted.'));
        toast(`${shortPath(folder)} is no longer trusted`, { tone: 'ok' });
        sessionAnew();
        now.read();
        return folders.read();
      } }] })));
    } });

    const secrets = place({ ctx, label: 'Looking for secrets', load: () => runLine('/security secrets'), title: 'The names of the secrets could not be read.', draw: (res) => {
      const known = facts(res, 'secrets');
      return known ? factList(secretRows(known).map(factRow)) : words(res);
    } });

    // ── Sign-ins of the browser ──
    const signSaid = h('div', { role: 'status' });
    const signIns = place({ ctx, label: 'Asking the browser', load: () => runLine('/browser'), title: 'This could not be read.', draw: (res) => {
      const known = facts(res, 'browser');
      if (!known) return words(res);
      return h('p.set-text.selectable', known.keeps_logins ? `Meccha’s browser stays signed in from one chat to the next. The sign-ins are kept in ${known.folder}, which only you can read.` : 'Meccha’s browser forgets its sign-ins when it closes.');
    } });
    const forChat = (line, done) => async (ev) => {
      const button = ev.currentTarget;
      button.disabled = true;
      const res = await runLine(line, { inChat: true });
      button.disabled = false;
      if (!ctx.alive()) return;
      clear(signSaid);
      if (res.ok) toast(done, { tone: 'ok' });
      else signSaid.append(trouble(res, 'That did not work.'));
    };
    async function forget() {
      const yes = await confirmDialog({
        title: 'Delete every sign-in of the browser?',
        body: 'All sign-ins, cookies and site data that Meccha’s own browser keeps are deleted from this computer. You sign in to each site again when it is needed. Your own browser is not touched.',
        confirm: 'Delete sign-ins',
        danger: true,
      });
      if (!yes) return;
      const res = await runLine('/browser forget');
      if (!ctx.alive()) return;
      clear(signSaid);
      if (res.ok) toast('The browser’s sign-ins are deleted', { tone: 'ok' });
      else signSaid.append(trouble(res, 'The sign-ins were not deleted.'));
      signIns.read();
    }
    const chat = !!currentChat();

    // ── The log ──
    let lines = 20;
    const log = place({ ctx, label: 'Checking the log', load: () => call('auditLog', { lines }), title: 'The log could not be read.', draw: (res) => {
      const whole = res.whole === true
        ? h('div.state-line.ok', icon('circle-check', 18), h('div.grow', h('strong', 'The log is whole.'), h('p', 'Nothing in it was changed or taken out.')))
        : h('div.state-line.bad', icon('circle-alert', 18), h('div.grow', h('strong', res.whole === false ? 'The log was changed.' : 'Nobody could check whether the log is whole.'), res.problem ? h('p.selectable', res.problem) : null));
      if (!res.events.length) return [whole, res.whole !== true ? null : nothing('Nothing has happened yet', 'What Meccha holds back, and what you allow, is written down here.', 'scroll-text')];
      return [whole,
        factList(res.events.map((event) => { return factRow(eventRow(event)); })),
        res.events.length >= lines ? h('button.btn.sm.quiet', { type: 'button', onclick: () => { lines *= 5; log.read(); } }, 'Show older ones') : null];
    } });

    const readFolder = () => { now.read(); secrets.read(); };
    ctx.on('workspace', () => { clear(now); clear(secrets); readFolder(); });
    readFolder();
    folders.read();
    signIns.read();
    log.read();
    return [
      h('p.set-lead', 'What a folder may bring along, what the model never sees, and what was held back.'),
      section('This folder', h('div.cap-folder', icon('folder', 14), h('span.selectable', shortPath(here()))), now, said),
      h('div', { dataset: { setting: 'trust' } }, section('Trusted folders', folders)),
      h('div', { dataset: { setting: 'secrets' } }, section('Secrets', h('p.set-text', 'Only their names stand here. The model gets a stand-in for each, and the tools that need one get the real value.'), secrets)),
      h('div', { dataset: { setting: 'browser' } }, section('Browser sign-ins',
        signIns,
        h('div.known-buttons',
          h('button.btn', { type: 'button', disabled: !chat, onclick: forChat('/browser private', 'This chat’s browser keeps nothing now') }, 'Keep nothing in this chat'),
          h('button.btn', { type: 'button', disabled: !chat, onclick: forChat('/browser keep', 'This chat’s browser keeps sign-ins again') }, 'Keep sign-ins again'),
          h('button.btn.danger', { type: 'button', onclick: forget }, 'Delete all sign-ins')),
        chat ? null : h('p.set-detail', 'The first two belong to a chat. Open one to use them.'),
        signSaid)),
      h('div', { dataset: { setting: 'audit' } }, section('Security log', log)),
    ];
  },
};
