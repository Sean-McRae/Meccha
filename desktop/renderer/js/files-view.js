// The Files side of the panel: everything Meccha made in the chat on screen,
// by the folder it lies in, and one of them opened: its words, its picture, the
// film. made.js knows the files; panel.js says when this is on the page.
import { currentChat, shortPath, baseName, state } from './state.js';
import { on } from './bus.js';
import { $, h } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { showMenu } from './ui/menu.js';
import { renderMarkdown } from './chat/markdown.js';
import { codeBlock, copyButton, languageOf } from './chat/highlight.js';
import { openLarge } from './chat/large.js';
import { fileMenu, installFileNames, openOutside } from './chat/file-names.js';
import { ICONS, byFolder, lookForFiles, madeIn, sortOf } from './made.js';
import { isRunning } from './chat/engine.js';

const FIRST = 200; // rows drawn before the rest is asked for
const LOOK_MS = 4000; // while Meccha works and this is on the page

const sizes = ['bytes', 'KB', 'MB', 'GB'];
/** 1536 → '1.5 KB' */
export function sizeText(bytes) {
  let n = Number(bytes) || 0;
  let at = 0;
  while (n >= 1000 && at < sizes.length - 1) {
    n /= 1024;
    at += 1;
  }
  return `${at && n < 10 ? n.toFixed(1) : Math.round(n)} ${sizes[at]}`;
}

const clock = new Intl.DateTimeFormat([], { hour: 'numeric', minute: '2-digit' });
const day = new Intl.DateTimeFormat([], { day: 'numeric', month: 'short' });
const timeText = (at) => (new Date(at).toDateString() === new Date().toDateString() ? clock.format(at) : day.format(at));
const noun = { folder: 'Folder', film: 'Video', image: 'Picture', document: 'Document', table: 'Table', sound: 'Sound', archive: 'Package', code: 'File', other: 'File' };

/** { el, show(path), draw(), away() }; `wide(on)`: a file that is open wants more room. */
export function filesView({ wide = () => {} } = {}) {
  let query = '';
  let all = false;
  let drawn = null; // what the list shows
  let chatOf = null;
  let opened = null; // { path, at, node, url }
  let asked = 0;
  let timer = null;
  let place = 0;
  let onPage = false;

  // ── The list ───────────────────────────────────────────────────────────

  const where = h('button.made-where', { type: 'button', onclick: () => openOutside(where.dataset.path) }, icon('folder-open', 14), h('span.truncate'));
  const find = h('input.field.made-find.hidden', { type: 'search', placeholder: 'Find a file', 'aria-label': 'Find a file', spellcheck: 'false', oninput: () => { query = find.value; list(); } });
  const groups = h('div.made-groups');
  const note = h('p.act-note.made-note.hidden');
  const more = h('button.act-more.hidden', { type: 'button', onclick: () => { all = true; list(); } });
  const empty = h('div.panel-empty.hidden', icon('files', 20), h('h3', 'No files yet'), h('p', 'Everything Meccha makes in this chat is listed here, with where it lies: documents, pictures, videos, code.'));
  const listing = h('div.made-list', h('div.made-top', where, find), empty, groups, more, note);

  const tool = (name, tip, run) => h('button.icon-btn.sm', { type: 'button', dataset: { tip }, onclick: run }, icon(name, 14));

  function pictureOf(file) {
    const box = h('span.made-icon', icon(ICONS[file.sort], 16));
    if (file.sort === 'image') {
      window.meccha
        .thumbnail({ path: file.path, size: 64 })
        .then((res) => res && res.ok && box.replaceChildren(h('img', { src: res.dataUrl, alt: '' })))
        .catch(() => {});
    }
    return box;
  }

  function row(file) {
    const isFolder = file.kind === 'folder';
    const menu = (ev) => {
      ev.preventDefault();
      showMenu({ x: ev.clientX, y: ev.clientY }, fileMenu(file.path, { folder: isFolder }));
    };
    return h(
      'div.made-row',
      { dataset: { path: file.path }, oncontextmenu: menu },
      h(
        'button.made-main',
        { type: 'button', dataset: { tip: file.path }, onclick: () => (isFolder ? openOutside(file.path) : show(file.path)) },
        pictureOf(file),
        h('span.made-name.truncate', { dir: 'auto' }, file.name),
        h('span.act-gap'),
        file.state === 'changed' ? h('span.act-time', 'Changed') : null,
        h('span.act-time.tnum', isFolder ? `${file.count.toLocaleString('en-US')} files` : timeText(file.at))
      ),
      h('span.made-tools', isFolder ? null : tool('external-link', 'Open', () => openOutside(file.path)), tool('folder-open', 'Show in folder', () => window.meccha.showItem(file.path)))
    );
  }

  function list() {
    const chat = currentChat();
    const { files, whole, asked: known, error } = madeIn(chat);
    const cwd = (chat && chat.workspace) || state.activeWorkspace || '';
    where.classList.toggle('hidden', !cwd);
    where.dataset.path = cwd;
    where.dataset.tip = `Open ${cwd}`;
    where.lastChild.textContent = shortPath(cwd);
    find.classList.toggle('hidden', files.length < 8 && !query);
    const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const hits = words.length ? files.filter((f) => words.every((w) => f.path.toLowerCase().includes(w))) : files;
    const most = all ? hits.length : FIRST;
    groups.replaceChildren(
      ...byFolder(hits.slice(0, most)).map(({ dir, files: its }) => {
        const folder = its[0].path.slice(0, -baseName(its[0].path).length).replace(/(?<=.)[\\/]$/, '');
        const inside = !/^(?:[a-z]:|[\\/])/i.test(dir);
        const name = !dir ? baseName(cwd) || shortPath(folder) : inside ? dir : shortPath(folder);
        return h('section.made-group', { 'aria-label': name }, h('button.made-folder', { type: 'button', dataset: { tip: `Open ${folder}` }, onclick: () => openOutside(folder) }, icon('folder', 14), h('bdi.truncate', name), h('span.act-count.tnum', its.length)), its.map(row));
      })
    );
    more.classList.toggle('hidden', hits.length <= most);
    more.textContent = `Show all ${hits.length.toLocaleString('en-US')} files`;
    empty.classList.toggle('hidden', !!files.length || !known || !!error);
    const says = error || (!known && chat && chat.messages.length ? 'Looking for the files of this chat…' : query && !hits.length ? 'No file is called that.' : !whole ? 'This folder is very large, so not all of it was looked through. Files Meccha names are clickable in the chat.' : '');
    note.textContent = says;
    note.classList.toggle('hidden', !says);
  }

  // ── One of them ────────────────────────────────────────────────────────

  const name = h('span.made-title.truncate', { dir: 'auto' });
  const path = h('button.made-path', { type: 'button', dataset: { tip: 'Show in folder' }, onclick: () => opened && window.meccha.showItem(opened.path) }, h('bdi'));
  const facts = h('span.act-time.tnum');
  const back = h('button.icon-btn.sm', { type: 'button', dataset: { tip: 'All files' }, onclick: () => leave(true) }, icon('arrow-left'));
  const outside = h('button.btn.sm', { type: 'button', onclick: () => opened && openOutside(opened.path) }, icon('external-link', 14), h('span', 'Open'));
  const inFolder = h('button.btn.sm', { type: 'button', onclick: () => opened && window.meccha.showItem(opened.path) }, icon('folder-open', 14), h('span', 'Show in folder'));
  const plain = h('button.btn.sm.quiet.hidden', { type: 'button', 'aria-pressed': 'false', onclick: () => { opened.plain = !opened.plain; body(opened.facts); } }, 'As text');
  const shown = h('div.made-body', { tabindex: '-1' });
  const reader = h('div.made-reader.hidden', h('div.made-head', back, h('div.made-said', h('div.made-line', name, facts), path), copyButton(() => (opened ? opened.path : ''), { tip: 'Copy path' })), h('div.made-acts', outside, inFolder, h('span.act-gap'), plain), shown);

  const nothing = (words, file) => h('div.made-none', icon(ICONS[sortOf(file)], 28), h('p', words));

  function release() {
    for (const el of shown.querySelectorAll('video, audio')) {
      el.pause();
      el.removeAttribute('src');
      el.load();
    }
    if (opened && opened.url) URL.revokeObjectURL(opened.url);
    if (opened) opened.url = null;
  }

  /** What is in it, drawn for its kind. */
  async function body(file) {
    const mine = opened;
    release();
    const isMarkdown = file.show === 'text' && /\.(md|markdown)$/i.test(file.path);
    plain.classList.toggle('hidden', !isMarkdown);
    plain.setAttribute('aria-pressed', String(!!mine.plain));
    if (file.show === 'text') {
      if (!file.text.trim()) return void shown.replaceChildren(nothing('This file is empty.', file));
      const cut = file.cut ? h('p.act-note', `Only the beginning is shown: the file has ${sizeText(file.size)}. Open it to see the rest.`) : null;
      if (isMarkdown && !mine.plain) return void shown.replaceChildren(...[h('div.made-page', renderMarkdown(file.text)), cut].filter(Boolean));
      const code = codeBlock();
      code.update({ text: file.text.replace(/\r\n?/g, '\n'), lang: file.text.length > 200000 ? '' : languageOf(file.path), open: false });
      return void shown.replaceChildren(...[h('div.made-code', code.el), cut].filter(Boolean));
    }
    if (file.show === 'image') {
      const res = await window.meccha.picture({ path: file.path }).catch(() => null);
      if (opened !== mine) return;
      if (!res || !res.ok) return void shown.replaceChildren(nothing('This picture cannot be shown here.', file));
      mine.url = URL.createObjectURL(new Blob([res.bytes], { type: res.type }));
      const img = h('img', { src: mine.url, alt: '' });
      img.addEventListener('error', () => shown.replaceChildren(nothing('This picture cannot be shown here.', file)));
      return void shown.replaceChildren(h('button.made-picture', { type: 'button', 'aria-label': 'Show it large', onclick: () => openLarge({ path: file.path }, { from: img }) }, img));
    }
    if (file.show === 'video' || file.show === 'audio') {
      const player = h(file.show, { controls: true, preload: 'metadata', src: file.url });
      player.addEventListener('error', () => opened === mine && player.getAttribute('src') && shown.replaceChildren(nothing('This kind cannot be played here. Open it in your own player.', file)));
      return void shown.replaceChildren(player);
    }
    if (file.show === 'pdf') return void shown.replaceChildren(h('iframe.made-pdf', { src: `${file.url}#navpanes=0&view=FitH`, title: baseName(file.path) }));
    shown.replaceChildren(nothing(file.opens ? 'There is no preview for this kind of file.' : 'There is no preview for this kind of file. Open shows it in its folder, as it could run something.', file));
  }

  /** Open one here. What changed on the disk since is read again in its place. */
  async function show(file) {
    const turn = (asked += 1);
    const again = opened && opened.path === file;
    if (!again) {
      release();
      if (!opened) place = el.scrollTop;
      opened = { path: file, at: 0, plain: false, url: null };
      name.textContent = baseName(file);
      path.firstChild.textContent = shortPath(file);
      facts.textContent = '';
      shown.replaceChildren();
      listing.classList.add('hidden');
      reader.classList.remove('hidden');
      wide(true);
      el.scrollTop = 0;
    }
    const res = await window.meccha.fileRead({ path: file }).catch((err) => ({ ok: false, error: String((err && err.message) || err) }));
    if (turn !== asked || !opened || opened.path !== file) return;
    if (!res.ok) {
      release();
      opened.at = 0;
      plain.classList.add('hidden');
      return void shown.replaceChildren(nothing(res.error, { path: file }));
    }
    if (again && res.at === opened.at) return;
    opened.at = res.at;
    opened.facts = res;
    facts.textContent = [noun[sortOf(res)], sizeText(res.size), timeText(res.at)].join(' · ');
    await body(res);
  }

  /** Back to the list; `asked`: by the person, who finds the row they came from. */
  function leave(byHand = false) {
    if (!opened) return;
    const { path: from } = opened;
    release();
    opened = null;
    asked += 1;
    shown.replaceChildren();
    reader.classList.add('hidden');
    listing.classList.remove('hidden');
    wide(false);
    if (!byHand) return;
    list();
    el.scrollTop = place;
    const was = [...groups.querySelectorAll('.made-row')].find((r) => r.dataset.path === from);
    ((was && was.querySelector('.made-main')) || where).focus({ preventScroll: true });
  }

  const el = h('div.made-scroll', { role: 'tabpanel', 'aria-label': 'Files', onkeydown: (ev) => {
    if (ev.key !== 'Escape' || ev.defaultPrevented || !opened) return;
    ev.preventDefault();
    leave(true);
  } }, listing, reader);
  installFileNames(el);

  function follow() {
    clearTimeout(timer);
    timer = null;
    const chat = currentChat();
    if (onPage && chat && isRunning(chat.id)) timer = setTimeout(() => lookForFiles(chat).finally(follow), LOOK_MS);
  }

  on('made', (chatId) => {
    if (!onPage || chatId !== (currentChat() || {}).id) return;
    if (opened) show(opened.path);
    else list();
  });

  return {
    el,
    show,
    /** It is on the page, or the chat is another one. */
    draw() {
      onPage = true;
      const chat = currentChat();
      if (chatOf !== chat) {
        if (chatOf) leave();
        chatOf = chat;
        query = find.value = '';
        all = false;
        el.scrollTop = 0;
      }
      if (!opened) list();
      lookForFiles(chat);
      follow();
    },
    /** It is not on the page any more: a film stops. */
    away() {
      onPage = false;
      clearTimeout(timer);
      for (const player of shown.querySelectorAll('video, audio')) player.pause();
    },
    /** Meccha works: look again now and then. */
    follow: () => onPage && !timer && follow(),
    get reads() {
      return !!opened;
    },
  };
}
