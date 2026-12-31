'use strict';

// What git knows of a folder. A repository can name programs in its own
// .git/config (filters, an ssh command, a monitor) that git then starts, even
// for `git status`. So git runs only where the person trusted the folder; in
// any other the branch is read from the files, and nothing is started.

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { execFile } = require('node:child_process');

const { onPath, isDir } = require('./cli.js');
const { isTrusted } = require('./trust.js');
const { otherShare } = require('./shares.js');

let gitPath;

const SAFE = [
  '--no-optional-locks',
  ...['core.fsmonitor=false', 'core.quotepath=false', `core.hooksPath=${os.devNull}`, 'protocol.allow=never'].flatMap((option) => ['-c', option]),
];

function safeEnv() {
  // GIT_DIR and its like would point git at some other repository.
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name)));
  return { ...env, GIT_TERMINAL_PROMPT: '0', GIT_NO_LAZY_FETCH: '1', LC_ALL: 'C' };
}

/** Run git, or answer null: where it is missing, fails, or the folder is not trusted. */
function git(cwd, args, timeout = 4000) {
  const root = findRepo(cwd);
  // The settings that count are those of the folder that holds .git.
  if (!root || !isTrusted(root.folder) || !isTrusted(cwd)) return Promise.resolve(null);
  if (gitPath === undefined) gitPath = onPath(process.platform === 'win32' ? 'git.exe' : 'git');
  if (!gitPath) return Promise.resolve(null);
  return new Promise((resolve) => {
    execFile(gitPath, ['-C', cwd, ...SAFE, ...args], { timeout, maxBuffer: 64 * 1024 * 1024, windowsHide: true, encoding: 'utf8', env: safeEnv() }, (err, stdout) => resolve(err ? null : stdout));
  });
}

/** The first bytes of a plain file, or null: a link or a pipe is not followed. */
function readSmall(file, max = 4096) {
  let fd;
  try {
    if (!fs.lstatSync(file).isFile()) return null;
    fd = fs.openSync(file, 'r');
    const bytes = Buffer.alloc(max);
    return bytes.toString('utf8', 0, fs.readSync(fd, bytes, 0, max, 0));
  } catch {
    return null;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/** The repository a folder lies in: { folder, dir }, `dir` being where its HEAD is. */
function findRepo(cwd) {
  for (let folder = path.resolve(cwd); ; folder = path.dirname(folder)) {
    const at = path.join(folder, '.git');
    let stat = null;
    try {
      stat = fs.lstatSync(at);
    } catch {}
    if (stat && stat.isDirectory() && fs.existsSync(path.join(at, 'HEAD'))) return { folder, dir: at };
    if (stat && stat.isFile()) {
      // A worktree or a submodule: the file says where the rest is.
      const hit = /^gitdir: (.+?)\s*$/m.exec(readSmall(at) || '');
      const dir = hit && path.resolve(folder, hit[1]);
      if (dir && !otherShare(dir, folder)) return { folder, dir };
    }
    if (path.dirname(folder) === folder) return null;
  }
}

/** The branch HEAD names, or the start of the commit it stands on. */
function readBranch(dir) {
  const head = (readSmall(path.join(dir, 'HEAD')) || '').trim();
  const ref = /^ref: refs\/heads\/([^\u0000-\u001f\u007f]+)$/.exec(head);
  // The newer format for branches keeps the true HEAD elsewhere.
  if (ref) return ref[1] === '.invalid' ? '' : ref[1];
  return /^[0-9a-f]{40,64}$/.test(head) ? head.slice(0, 7) : '';
}

/** { ok, repo, branch, changed? }: `changed` only where git may run. */
async function gitInfo({ cwd }) {
  const repo = isDir(cwd) ? findRepo(cwd) : null;
  if (!repo) return { ok: true, repo: false, branch: '' };
  const info = { ok: true, repo: true, branch: readBranch(repo.dir) };
  // A submodule has settings of its own: its files are not looked at.
  const out = await git(cwd, ['status', '--porcelain=v2', '--branch', '--untracked-files=normal', '--ignore-submodules=dirty']);
  if (out === null) return info;
  let commit = '';
  info.changed = 0;
  for (const line of out.split('\n')) {
    if (line.startsWith('# branch.head ')) info.branch = line.slice(14);
    else if (line.startsWith('# branch.oid ')) commit = line.slice(13, 20);
    else if (/^[12u?] /.test(line)) info.changed += 1;
  }
  if (info.branch === '(detached)') info.branch = commit;
  return info;
}

module.exports = { git, gitInfo, findRepo };
