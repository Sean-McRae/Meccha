// What the person had done with a line of their own. "!npm test" is a work step
// like Meccha's own: one line that opens into the command and its output.
// "/memory" or "#lesson" stands where a message stands, and what comes of it is
// written like a reply.
import { workingFox } from '../fox.js';
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { fillComposer } from '../composer.js';
import { missedTerminal, titleOfLine } from '../composer/lines.js';
import { terminalOffer } from './own-terminal.js';
import { copyButton } from './highlight.js';
import { markdownView } from './markdown.js';
import { cleanOutput, workGroup } from './tools.js';
import { actionsOf, standsIn, typedOf } from '../forms/facts.js';
import { factsView } from '../forms/rows.js';

/** All a command said, as text. */
export const commandText = (msg) => cleanOutput(msg.markdown).trimEnd();

const isShell = (msg) => String(msg.line || '')[0] === '!';

/** What a command printed stands in code blocks, one for each stream: the box around it is ours. */
export const unfenced = (text) => text.replace(/^(`{3,}|~{3,})[^\n]*\n([\s\S]*?)(?:\n\1[ \t]*(?:\n+|$)|$(?![\s\S]))/gm, (all, fence, inside) => `${inside}\n`).trimEnd();

const status = (msg) => (!msg.done ? 'running' : msg.ok === false ? 'error' : 'ok');

/** The same as a step of a reply. */
export function shellStep(msg) {
  // What the program adds in words is shown in the way of a step.
  const { kind, exit_code: exit } = msg.data || {};
  const said = commandText(msg);
  const out = kind === 'shell' ? unfenced(said.replace(/(^|\n)(No output|✗ (Exit code -?\d+|Killed by a signal))(?=\n|$)/g, '$1').trimStart()) + (exit ? `\n\nExit code: ${exit}` : '') : unfenced(said);
  return {
    type: 'tool',
    id: msg.id,
    name: 'Bash',
    input: { command: String(msg.line).slice(1).trim() },
    status: status(msg),
    result: msg.done ? out : '',
    tail: msg.done ? [] : msg.tail || (out ? out.split('\n') : []),
    startedAt: msg.at,
    endedAt: msg.endedAt || null,
  };
}

const closed = new WeakSet(); // finished commands whose output the person put away

function shellView(msg, root) {
  let group = null;
  let offered = false;
  const el = h('article.msg.command', { 'aria-label': 'Command' });
  return {
    el,
    fill() {
      // It was asked for by hand, so what came of it is open.
      group = workGroup({ root, open: !!msg.done && !closed.has(msg), onToggle: (open) => (open ? closed.delete(msg) : closed.add(msg)) });
      el.append(group.el);
    },
    update() {
      const live = !msg.done;
      group.update([shellStep(msg)], { live });
      if (!live && !closed.has(msg)) group.open();
      if (!live && !offered && missedTerminal(commandText(msg))) {
        offered = true;
        el.append(terminalOffer(shellStep(msg).input.command, root));
      }
    },
    tick: (now) => group && !msg.done && group.tick(now),
  };
}

const QUIET = { '#': 'Kept. Meccha follows it from now on.' };

/** What the person asked for, in words, and the line as typed where it says more. */
function askedFor(line) {
  if (line[0] === '#') return h('div.cmd-title', h('span.cmd-kind', 'Lesson'), h('span.selectable', { dir: 'auto' }, line.slice(1).trim()));
  return h('div.cmd-title', h('span', titleOfLine(line)), h('code.cmd-typed.selectable', { dir: 'ltr' }, line));
}

function pageView(msg) {
  const line = String(msg.line || '');
  const page = markdownView();
  const note = h('div');
  const rows = h('div');
  const foot = h('div.reply-foot');
  let busy = null; // the words beside the fox while it runs
  const el = h('article.msg.command', { 'aria-label': 'Command' });
  let key = '';

  /** A command that is named in the text can be taken from there. */
  function offerCommands() {
    for (const code of page.el.querySelectorAll('code')) {
      const text = code.textContent.trim();
      if (code.closest('pre, a, button') || !/^\/[a-z][\w-]*( [^\n]*)?$/.test(text)) continue;
      const words = text.replace(/\s*[<[].*$/, '');
      code.replaceWith(h('button.cmd-chip', { type: 'button', dataset: { tip: 'Put it in the message box' }, onclick: () => fillComposer(`${words} `) }, text));
    }
  }

  return {
    el,
    fill() {
      el.append(askedFor(line), h('div.reply-body', note, page.el, rows), foot);
    },
    update() {
      const text = commandText(msg);
      const next = `${text.length}:${msg.done}:${msg.ok}:${msg.tail || ''}`;
      if (next === key) return;
      key = next;
      const failed = msg.done && msg.ok === false;
      page.update(text, !msg.done);
      // Rows one can do something about stand as rows with their buttons.
      const data = msg.done && !failed ? msg.data : null;
      const facts = standsIn(data);
      page.el.hidden = facts;
      clear(rows);
      if (facts) rows.append(factsView([data]));
      else if (actionsOf(data).length || typedOf(data)) rows.append(factsView([{ goal: data.goal, title: data.title, actions: data.actions, reply: data.reply }]));
      clear(note);
      if (failed) note.append(h('div.notice.danger', { role: 'alert' }, icon('circle-alert', 16), h('span', text ? 'This did not work.' : 'This did not work, and it did not say why.')));
      if (msg.done && !text && !failed) note.append(h('p.cmd-quiet', QUIET[line[0]] || 'Done.'));
      if (msg.done) offerCommands();
      if (msg.done) {
        foot.className = 'reply-foot msg-foot';
        clear(foot).append(...(text ? [copyButton(() => commandText(msg), { tip: 'Copy' })] : []));
        return;
      }
      if (!busy) {
        const fox = workingFox();
        fox.does('use');
        busy = h('span.work-words.tnum');
        foot.className = 'reply-foot working';
        clear(foot).append(h('span.work-mark', fox.el), busy);
      }
      busy.textContent = (msg.tail || []).at(-1) || 'One moment';
    },
    tick() {},
  };
}

/** The message { role: 'command' }. */
export function commandView(msg, chat) {
  const view = isShell(msg) ? shellView(msg, (chat || {}).workspace || '') : pageView(msg);
  return {
    el: view.el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      view.el.style.removeProperty('height');
      view.fill();
      view.update();
    },
    update() {
      view.update();
      return false;
    },
    tick: view.tick,
  };
}
