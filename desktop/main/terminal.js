'use strict';

// A command that fills a whole terminal (an editor, a pager, a sign-in with
// questions) cannot run in a chat. On the person's click it is opened in the
// terminal of their system, in the chat's folder, with the shell Meccha uses.
// The command never stands in a command line of ours: it lies in a file, or
// goes along as a variable, so nothing in it is read twice.

const { app } = require('electron');
const { spawn } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const { handle, errorText } = require('./ipc.js');
const { isDir } = require('./cli.js');

const VARIABLE = 'MECCHA_TERMINAL_COMMAND';

const isFile = (file) => {
  try {
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
};
const quoted = (text) => `'${text.replace(/'/g, "'\\''")}'`;

/** A program on PATH, as a full path. */
function onPath(name, env, exists) {
  for (const dir of String(env.PATH || env.Path || '').split(path.delimiter)) {
    const file = dir && path.join(dir, name);
    if (file && path.isAbsolute(file) && exists(file)) return file;
  }
  return null;
}

/** Git Bash where it is installed, as in crates/sys/src/shell/windows.rs. */
function gitBash(env, exists) {
  if (env.MECCHA_SHELL && exists(env.MECCHA_SHELL)) return /^(powershell|pwsh)\.exe$/i.test(path.basename(env.MECCHA_SHELL)) ? null : env.MECCHA_SHELL;
  const git = onPath('git.exe', env, exists);
  const homes = [git && path.dirname(path.dirname(git)), env.ProgramFiles && path.join(env.ProgramFiles, 'Git'), env['ProgramFiles(x86)'] && path.join(env['ProgramFiles(x86)'], 'Git'), env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, 'Programs', 'Git')];
  return homes.filter(Boolean).flatMap((home) => [path.join(home, 'bin', 'bash.exe'), path.join(home, 'usr', 'bin', 'bash.exe')]).find(exists) || null;
}

/** The file that a bash or the terminal of a Mac runs. It takes itself away first. */
const script = (command, cwd, last) => `#!/usr/bin/env bash\nrm -f -- "$0"\ncd -- ${quoted(cwd)} || exit\n${command}\n${last}\n`;

const TERMINALS = [['x-terminal-emulator', '-e'], ['gnome-terminal', '--'], ['konsole', '-e'], ['xfce4-terminal', '-x'], ['kitty'], ['alacritty', '-e'], ['foot'], ['xterm', '-e']];

/** What to start: { file, args, env, verbatim }, or { error }. `write(text)` keeps a script and gives its path. */
function plan({ command, cwd, platform = process.platform, env = process.env, exists = isFile, write }) {
  if (platform === 'win32') {
    const cmd = path.join(env.SystemRoot || 'C:\\Windows', 'System32', 'cmd.exe');
    const bash = gitBash(env, exists);
    const run = bash ? `"${bash}" -li "${write(script(command, cwd.replace(/\\/g, '/'), 'exec bash -i'), 'sh')}"` : `powershell.exe -NoExit -Command Invoke-Expression $env:${VARIABLE}`;
    return { file: cmd, args: ['/d', '/s', '/c', `"start "Meccha" ${run}"`], env: bash ? {} : { [VARIABLE]: command }, verbatim: true };
  }
  if (platform === 'darwin') return { file: '/usr/bin/open', args: ['-a', 'Terminal', write(script(command, cwd, 'exec "${SHELL:-/bin/zsh}" -i'), 'command')], env: {} };
  const own = env.TERMINAL && (path.isAbsolute(env.TERMINAL) ? env.TERMINAL : onPath(env.TERMINAL, env, exists));
  const found = own ? [own, '-e'] : TERMINALS.map(([name, ...rest]) => [onPath(name, env, exists), ...rest]).find(([file]) => file);
  if (!found) return { error: 'No terminal was found on this computer.' };
  return { file: found[0], args: [...found.slice(1), write(script(command, cwd, 'exec "${SHELL:-bash}" -i'), 'sh')], env: {} };
}

function keep(text, ending) {
  const dir = path.join(app.getPath('userData'), 'terminal');
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const file = path.join(dir, `${randomUUID()}.${ending}`);
  fs.writeFileSync(file, text, { mode: 0o700 });
  return file;
}

async function openTerminal({ command, cwd }) {
  if (typeof command !== 'string' || !command.trim() || command.includes('\0')) return { ok: false, error: 'There is no command to open.' };
  if (!isDir(cwd)) return { ok: false, error: 'The folder of this chat is no longer there.' };
  try {
    const how = plan({ command, cwd, write: keep });
    if (how.error) return { ok: false, error: how.error };
    const env = { ...process.env, ...how.env };
    for (const name of Object.keys(env)) if (/^ELECTRON_/.test(name)) delete env[name];
    return await new Promise((resolve) => {
      const proc = spawn(how.file, how.args, { cwd, env, detached: process.platform !== 'win32', stdio: 'ignore', windowsHide: true, windowsVerbatimArguments: !!how.verbatim });
      proc.once('error', (err) => resolve({ ok: false, error: `The terminal could not be opened: ${errorText(err)}` }));
      proc.once('spawn', () => { proc.unref(); resolve({ ok: true }); });
    });
  } catch (err) {
    return { ok: false, error: `The terminal could not be opened: ${errorText(err)}` };
  }
}

const installTerminal = () => handle('terminal:open', openTerminal);

module.exports = { installTerminal, plan };
