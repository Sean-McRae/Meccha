// Files that go with a message: from the button, dropped, or pasted.
import { state, incognitoHere } from '../state.js';
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { MAX_FILES, kindOf, mergeFiles, nameOf } from './words.js';

const pictures = new Map(); // path -> data URL, for this session

const textFile = (text) => ({ path: '', name: `Pasted text, ${text.split('\n').length === 1 ? `${text.length.toLocaleString()} characters` : `${text.split('\n').length} lines`}`, kind: 'text', text });

async function picture(file, img) {
  if (file.preview) return void (img.src = file.preview);
  if (!pictures.has(file.path)) {
    try {
      const res = await window.meccha.thumbnail({ path: file.path, size: 128 });
      pictures.set(file.path, (res && res.ok && res.dataUrl) || '');
    } catch {
      pictures.set(file.path, '');
    }
  }
  const url = pictures.get(file.path);
  if (url) img.src = url;
  else img.replaceWith(icon('image', 20));
}

/**
 * createFiles({ changed(), say(text) }) → the row of attached files.
 * changed: the list is another one now. say: something did not work.
 */
export function createFiles({ changed, say, intoMessage }) {
  const el = h('div.composer-files.hidden', { role: 'list', 'aria-label': 'Attached files' });
  const saving = new Set();
  let files = [];

  const draw = () => {
    el.classList.toggle('hidden', !files.length);
    const known = new Map([...el.children].map((node) => [node.file, node]));
    el.replaceChildren(...files.map((file) => known.get(file) || tile(file)));
  };

  const tile = (file) => {
    const isPicture = file.kind === 'image';
    const img = isPicture ? h('img', { alt: '', draggable: 'false' }) : null;
    if (img) picture(file, img);
    const node = h(
      'div.file-tile',
      { role: 'listitem', class: `${isPicture ? 'picture' : ''} ${file.path || file.text ? '' : 'saving'}` },
      h(
        'button.file-open',
        { type: 'button', dataset: { tip: file.name, tipSide: 'top' }, 'aria-label': `Open ${file.name}`, onclick: () => open(file) },
        isPicture ? img : icon(file.kind === 'folder' ? 'folder' : file.text ? 'clipboard-paste' : 'file-text', 16),
        isPicture ? null : h('span.truncate', file.name)
      ),
      h('button.file-remove', { type: 'button', 'aria-label': `Remove ${file.name}`, onclick: () => remove(file) }, icon('x', 12, 2.25))
    );
    node.file = file;
    return node;
  };

  const open = async (file) => {
    if (file.text) return openText(file);
    if (!file.path) return;
    const res = await window.meccha.openFile({ path: file.path }).catch(() => null);
    if (res && res.ok === false) say(res.error || `${file.name} could not be opened.`);
  };

  /** A pasted text can be read and changed, or put where one writes. */
  const openText = (file) => {
    const area = h('textarea.field.paste-text', { 'aria-label': 'Pasted text', spellcheck: 'false', dir: 'auto', autofocus: true });
    area.value = file.text;
    openDialog({
      title: file.name,
      className: 'paste',
      body: area,
      actions: [
        { label: 'Put it in the message', run: () => { remove(file); intoMessage(area.value); } },
        { label: 'Done', kind: 'primary', run: () => {
          if (!area.value.trim()) return remove(file);
          files = files.map((f) => (f === file ? textFile(area.value) : f));
          draw();
          changed();
          return true;
        } },
      ],
    });
  };

  const remove = (file) => {
    const at = files.indexOf(file);
    files = files.filter((f) => f !== file);
    draw();
    changed();
    const next = el.querySelectorAll('.file-remove')[Math.min(at, files.length - 1)];
    if (next) next.focus();
    else document.getElementById('input').focus();
  };

  const add = (more) => {
    const merged = mergeFiles(files, more);
    files = merged.files;
    draw();
    if (merged.added.length) changed();
    if (merged.left) say(`A message takes up to ${MAX_FILES} files, so ${merged.left === 1 ? 'one was' : `${merged.left} were`} left out. For more, attach the folder.`);
    return merged.added;
  };

  /** A picture that is no file yet (pasted, or dragged out of a browser). */
  const addPicture = (blob) => {
    const file = { path: '', name: blob.name && blob.name !== 'image.png' ? blob.name : 'Pasted picture', kind: 'image', preview: URL.createObjectURL(blob) };
    if (!add([file]).length) return;
    const work = (async () => {
      let res;
      try {
        res = await window.meccha.saveImage({ bytes: new Uint8Array(await blob.arrayBuffer()), type: blob.type, incognito: incognitoHere() });
      } catch (err) {
        res = { ok: false, error: String((err && err.message) || err) };
      }
      if (res && res.ok) {
        file.path = res.path;
        const node = [...el.children].find((n) => n.file === file);
        if (node) node.classList.remove('saving');
      } else {
        files = files.filter((f) => f !== file);
        draw();
        say((res && res.error) || 'The picture could not be added.');
      }
      changed(file);
    })();
    saving.add(work);
    work.finally(() => saving.delete(work));
  };

  return {
    el,
    list: () => files,
    set(next) {
      files = next.map((f) => ({ ...f }));
      draw();
    },
    add,
    addText: (text) => add([textFile(text)]).length > 0,
    addPaths: (paths) => add((paths || []).map((path) => ({ path, name: nameOf(path), kind: kindOf(path) }))),
    /** From a drop or a paste. Returns whether there was anything to take. */
    addTransfer(data) {
      const items = [...(data.items || [])].filter((i) => i.kind === 'file');
      const all = items.length ? items.map((i) => ({ file: i.getAsFile(), entry: i.webkitGetAsEntry && i.webkitGetAsEntry() })) : [...(data.files || [])].map((file) => ({ file }));
      const found = [];
      let lost = 0;
      for (const { file, entry } of all) {
        if (!file) continue;
        let path = '';
        try {
          path = window.meccha.pathForFile(file) || '';
        } catch {}
        if (path) found.push({ path, name: nameOf(path), kind: entry && entry.isDirectory ? 'folder' : kindOf(path) });
        else if (/^image\//.test(file.type)) found.push(file);
        else lost += 1;
      }
      add(found.filter((f) => !(f instanceof Blob)));
      for (const f of found) if (f instanceof Blob) addPicture(f);
      if (lost) say('That is not a file on this computer yet. Save it first, then attach it.');
      return found.length + lost > 0;
    },
    saved: () => Promise.allSettled([...saving]),
  };
}

/** The whole chat area takes files; a quiet sheet says so while one is over it. */
export function installDrop(host, onDrop) {
  const sheet = h('div.drop-sheet', { 'aria-hidden': 'true' }, h('div.drop-note', icon('paperclip', 20), h('strong', 'Drop to add to your message'), h('span', 'Files, pictures or whole folders')));
  let shown = false;
  const show = (on) => {
    if (on === shown) return;
    shown = on;
    if (on) host.append(sheet);
    else sheet.remove();
  };
  const carriesFiles = (ev) => !!ev.dataTransfer && [...ev.dataTransfer.types].includes('Files');
  const here = () => !document.querySelector('dialog[open]');
  window.addEventListener('dragover', (ev) => {
    if (!carriesFiles(ev) || ev.defaultPrevented) return;
    // Never let the window open a dropped file as a page.
    ev.preventDefault();
    ev.dataTransfer.dropEffect = here() ? 'copy' : 'none';
    show(here());
  });
  window.addEventListener('dragleave', (ev) => {
    if (!ev.relatedTarget) show(false);
  });
  window.addEventListener('drop', (ev) => {
    show(false);
    if (!carriesFiles(ev) || ev.defaultPrevented) return;
    ev.preventDefault();
    if (here()) onDrop(ev.dataTransfer);
  });
  window.addEventListener('blur', () => show(false));
}
