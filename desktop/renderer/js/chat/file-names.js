// The files a reply speaks of can be clicked: a name in code marks, or one that
// looks like a file in plain words (markdown.js marks those), is looked up on
// the disk, and only where there is such a file does it become a way to it.
import { on } from '../bus.js';
import { currentChat } from '../state.js';
import { showMenu } from '../ui/menu.js';
import { toast } from '../ui/toast.js';
import { madeIn, showFile } from '../made.js';

const WAIT = 200; // while a reply streams, several times a second is often enough
const AGAIN = 8000; // what was not there may be by now

/** Whether words in code marks may be a file or a folder: one line, no command, no address. */
export function mayBeFile(text) {
  const name = String(text || '').trim();
  if (name.length < 3 || name.length > 400 || /[\n<>|"*?]|:\/\/|^[-@#$]|^\\\\|^\/\/|\s-{1,2}\w|[=;{}]|\(\)/.test(name)) return '';
  const bare = name.replace(/(?::\d+)+$/, '');
  return /^(?:[a-z]:[\\/]|~[\\/])./i.test(bare) || /[\\/]/.test(bare) || /^[^\s\\/]+(?: [^\s\\/]+){0,8}\.[a-z][a-z0-9]{0,7}$/i.test(bare) ? bare : '';
}

const answers = new Map(); // `folder name` -> { at, file }
const settled = new WeakMap(); // element -> the words it was looked up with
let waiting = new Set(); // parts of the page to go through
let timer = null;

function mark(el, name, file) {
  settled.set(el, el.textContent);
  const is = !!file;
  if (!is && !el.classList.contains('file-ref')) return;
  el.classList.toggle('file-ref', is);
  for (const [key, value] of Object.entries({ role: 'link', tabindex: '0', 'data-path': is && file.path, 'data-kind': is && file.kind, 'data-tip': is && file.path })) {
    if (is) el.setAttribute(key, value);
    else el.removeAttribute(key);
  }
}

async function goThrough() {
  timer = null;
  const parts = waiting;
  waiting = new Set();
  const chat = currentChat();
  if (!chat) return;
  const cwd = chat.workspace || '';
  const open = [];
  const names = new Set();
  const now = Date.now();
  for (const part of parts) {
    if (!part.isConnected) continue;
    for (const el of part.querySelectorAll(':not(pre) > code, .maybe-file')) {
      if (settled.get(el) === el.textContent || el.closest('a, pre')) continue;
      const name = mayBeFile(el.textContent);
      if (!name) {
        mark(el, '', null);
        continue;
      }
      const had = answers.get(`${cwd} ${name}`);
      if (had && (had.file || now - had.at < AGAIN)) mark(el, name, had.file);
      else {
        open.push([el, name]);
        names.add(name);
      }
    }
  }
  if (!names.size) return;
  const res = await window.meccha.filesFind({ cwd, names: [...names], known: madeIn(chat).files.map((f) => f.path) }).catch(() => null);
  if (!res || !res.ok) return;
  if (answers.size > 5000) answers.clear();
  for (const name of names) answers.set(`${cwd} ${name}`, { at: now, file: res.found[name] || null });
  for (const [el, name] of open) if (mayBeFile(el.textContent) === name) mark(el, name, res.found[name]);
}

function seek(part) {
  waiting.add(part);
  if (!timer) timer = setTimeout(goThrough, WAIT);
}

async function open(el) {
  const res = await window.meccha.filesFind({ cwd: '', names: [el.dataset.path] }).catch(() => null);
  const file = res && res.ok && res.found[el.dataset.path];
  if (!file) toast('This file is no longer there. It may have been moved, renamed or deleted.', { tone: 'error' });
  else if (file.kind === 'folder') openOutside(file.path);
  else showFile(file.path);
}

/** In the program the person uses for it; a folder in the window of the system. */
export async function openOutside(path) {
  const res = await window.meccha.openFile({ path }).catch((err) => ({ ok: false, error: String(err.message || err) }));
  if (!res || res.ok === false) toast((res && res.error) || 'The file could not be opened.', { tone: 'error' });
}

export function copyPath(path) {
  window.meccha.clipboardWrite(path).catch(() => {});
  toast('Path copied');
}

export const fileMenu = (path, { folder = false, preview = true } = {}) => [
  ...(folder || !preview ? [] : [{ label: 'Preview', icon: 'eye', run: () => showFile(path) }]),
  { label: folder ? 'Open folder' : 'Open', icon: folder ? 'folder-open' : 'external-link', run: () => openOutside(path) },
  { label: 'Show in folder', icon: 'folder-open', run: () => window.meccha.showItem(path) },
  { separator: true },
  { label: 'Copy path', icon: 'copy', run: () => copyPath(path) },
];

/** Names of files below `root` lead somewhere from now on, also in what comes later. */
export function installFileNames(root) {
  const see = new MutationObserver((changes) => {
    for (const { target, addedNodes } of changes) {
      const at = target.nodeType === 1 ? target : target.parentElement;
      const md = at && at.closest('.md');
      if (md) seek(md);
      else for (const node of addedNodes) if (node.nodeType === 1 && (node.matches('.md') || node.querySelector('.md'))) seek(node);
    }
  });
  see.observe(root, { childList: true, characterData: true, subtree: true });
  const ref = (ev) => (ev.target instanceof Element ? ev.target.closest('.file-ref') : null);
  root.addEventListener('click', (ev) => {
    const el = ref(ev);
    if (!el || !getSelection().isCollapsed) return; // marking a path to copy it is no click
    ev.preventDefault();
    open(el);
  });
  root.addEventListener('keydown', (ev) => {
    const el = ev.key === 'Enter' && ref(ev);
    if (!el) return;
    ev.preventDefault();
    open(el);
  });
  root.addEventListener('contextmenu', (ev) => {
    const el = ref(ev);
    if (!el) return;
    ev.preventDefault();
    ev.stopPropagation();
    showMenu({ x: ev.clientX, y: ev.clientY }, fileMenu(el.dataset.path, { folder: el.dataset.kind === 'folder' }));
  });
  // What a reply made while it spoke of it is there when it ends.
  on('made', () => {
    for (const [key, { file }] of answers) if (!file) answers.delete(key);
    for (const el of root.querySelectorAll('.md :not(pre) > code:not(.file-ref), .md .maybe-file:not(.file-ref)')) {
      if (!mayBeFile(el.textContent)) continue;
      settled.delete(el);
      seek(el.closest('.md'));
    }
  });
}
