// What a command of the person printed, in its own colours, long ones folded,
// and the message in the conversation that holds it.
import { h, clear } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { runAction } from '../actions.js';
import { ANSI_NAMES, parseAnsi, pieceLook, plainText } from './ansi.js';
import { copyButton } from './highlight.js';
import { giveWay } from './diff.js';
import { terminalTheme } from '../terminal-theme.js';

/** The terminal's sixteen colours as custom properties of the page. */
export function setAnsiColours(dark) {
  const theme = terminalTheme(dark, () => '');
  for (const name of ANSI_NAMES) document.documentElement.style.setProperty(`--ansi-${name}`, theme[name]);
}

function pieceEl(piece) {
  const { classes, vars } = pieceLook(piece);
  if (piece.href) return h('a', { href: '#', class: classes.join(' '), style: vars, dataset: { tip: piece.href }, onclick: (ev) => { ev.preventDefault(); window.meccha.openExternal(piece.href); } }, piece.text);
  return classes.length ? h('span', { class: classes.join(' '), style: vars }, piece.text) : piece.text;
}
const lineEl = (line) => h('span.out-line', line.map(pieceEl), '\n');

const FOLD = 18; // lines shown of a long one
const WHOLE = 26; // up to here all of it

/**
 * A box for output that may still grow: { el, update(text, { live }) }. While it
 * grows its end shows, after that its start; with `end` always the end, where a
 * program says how it went.
 */
export function outputView({ label = 'Output', end = false } = {}) {
  const body = h('pre.out-body.selectable', { dir: 'ltr' });
  const el = h('div.out', body);
  let more = null;
  let all = false;
  let key = '';
  return {
    el,
    update(text, { live = false } = {}) {
      const next = `${text.length}:${live}:${all}`;
      if (next === key) return;
      key = next;
      const lines = parseAnsi(text);
      const fold = !all && lines.length > WHOLE;
      const shown = !fold ? lines : live || end ? lines.slice(-FOLD) : lines.slice(0, FOLD);
      clear(body).append(...shown.map(lineEl));
      el.classList.toggle('empty', !lines.some((l) => l.length));
      if (fold && !more) {
        more = h('button.unfold', { type: 'button' });
        more.addEventListener('click', () => {
          all = true;
          el.classList.add('tall');
          const button = more;
          more = null;
          this.update(text, { live });
          giveWay(button, body, `${label}: all ${lines.length.toLocaleString()} lines`);
        });
      }
      if (fold) {
        more.textContent = `Show all ${lines.length.toLocaleString()} lines`;
        if (live || end) el.prepend(more);
        else el.append(more);
      }
    },
  };
}

/** The message { role: 'command' }: what was typed, and what came of it. */
export function commandView(msg) {
  const out = outputView({ label: `Output of ${msg.line}`, end: String(msg.line || '')[0] === '!' });
  const state = h('span.cmd-state');
  const foot = h('div.cmd-page', { hidden: true }, h('span.grow', 'This one is a full-screen page. It opens in the terminal of this chat.'), h('button.btn.sm', { type: 'button', onclick: () => runAction('terminal.show', msg.line) }, icon('square-terminal', 14), 'Open the terminal'));
  const el = h('article.msg.command', { 'aria-label': 'Command' });
  let key = '';
  return {
    el,
    msg,
    filled: false,
    fill() {
      this.filled = true;
      el.style.removeProperty('height');
      const line = String(msg.line || '');
      const sign = line[0] === '!' ? 'terminal' : line[0] === '#' ? 'notebook-pen' : 'command';
      el.append(
        h('div.cmd-head', h('span.cmd-mark', icon(sign, 14)), h('code.cmd-line.selectable', { dir: 'ltr' }, line), state, h('span.cmd-tools', copyButton(() => plainText(parseAnsi(msg.text || '')), { tip: 'Copy output' }))),
        out.el,
        foot
      );
      this.update();
    },
    update() {
      const next = `${(msg.text || '').length}:${msg.done}:${msg.ok}:${msg.needsTerminal}`;
      if (next === key) return false;
      key = next;
      const failed = msg.done && msg.ok === false && !msg.needsTerminal;
      out.update(msg.text || '', { live: !msg.done });
      foot.hidden = !msg.needsTerminal;
      state.className = `cmd-state ${failed ? 'bad' : ''}`;
      state.textContent = !msg.done ? 'Running' : failed ? 'Failed' : '';
      el.classList.toggle('silent', !!msg.done && !(msg.text || '').trim());
      return false;
    },
    tick() {},
  };
}
