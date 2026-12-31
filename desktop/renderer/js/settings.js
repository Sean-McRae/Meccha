// Settings: a list of pages on the left, one readable column on the right.
// Changes apply at once; only the connection to a model is saved and tested.
import { on } from './bus.js';
import { appInfo } from './state.js';
import { action } from './actions.js';
import { update, advanceUpdate } from './updates.js';
import { h, clear } from './ui/dom.js';
import { icon } from './ui/icon.js';
import { openDialog } from './ui/dialog.js';
import { toast, installToasts } from './ui/toast.js';
import { findSettings } from './settings/find.js';
import { endSession } from './settings/session.js';
import general from './settings/general.js';
import appearance from './settings/appearance.js';
import model from './settings/model.js';
import permissions from './settings/permissions.js';
import work from './settings/work.js';
import computer from './settings/computer.js';
import memory from './settings/memory.js';
import security from './settings/security.js';
import checkup from './settings/checkup.js';
import voice from './settings/voice.js';
import capabilities from './settings/capabilities.js';
import keyboard from './settings/keyboard.js';
import about from './settings/about.js';

const GROUPS = [
  ['Meccha', [model, work, memory, capabilities]],
  ['What it may do', [permissions, computer, security]],
  ['This app', [general, appearance, voice, keyboard]],
  ['Help', [checkup, about]],
];
const PAGES = GROUPS.flatMap(([, pages]) => pages);
const pageOf = (id) => PAGES.find((p) => p.id === id);

// One column, as in settings.css: then the list of pages is a page of its own.
const oneColumn = matchMedia('(max-width: 640px)');

let opened = null; // { go } while the dialog is open
let lastPage = 'general';

/** `setting`: what on the page is shown, and its folded part opened. */
export function openSettings(pageId, setting = '') {
  const wanted = pageOf(pageId) ? pageId : null;
  if (opened) {
    if (wanted) opened.go(wanted, setting);
    return;
  }
  let page = null; // the page on screen, with what ends when it is left

  const search = h('input.field', { type: 'search', placeholder: 'Search settings', 'aria-label': 'Search settings', spellcheck: 'false' });
  const nav = h('nav.settings-nav', { 'aria-label': 'Settings pages' });
  const title = h('h2', { tabindex: '-1' });
  const column = h('div.settings-column');
  const scroller = h('div.settings-scroll', column);
  scroller.addEventListener('scroll', () => scroller.parentElement.classList.toggle('scrolled', scroller.scrollTop > 0), { passive: true });
  const listButton = h('button.icon-btn.settings-list', { type: 'button', 'data-tip': 'All settings', onclick: () => list(true) }, icon('arrow-left'));
  const closeButton = h('button.icon-btn.settings-close', { type: 'button', 'data-tip': 'Close', onclick: () => dialog.close() }, icon('x'));

  /** Only seen with one column: the list of pages in the place of the page. */
  function list(on) {
    frame.classList.toggle('listing', on);
    if (oneColumn.matches) (on ? current() : title).focus();
  }

  function leave() {
    if (!page) return;
    page.gone = true;
    for (const fn of page.ends) fn();
    page = null;
  }

  function go(id, setting = '') {
    leave();
    const spec = pageOf(id);
    lastPage = id;
    const mine = { id, gone: false, ends: [] };
    page = mine;
    const reveal = () => {
      const el = setting && [...column.querySelectorAll('[data-setting]')].find((e) => e.dataset.setting === setting);
      if (!el) return;
      if (el.tagName === 'DETAILS') el.open = true;
      el.scrollIntoView({ block: el.offsetHeight > scroller.clientHeight ? 'start' : 'center' });
      el.classList.remove('found');
      void el.offsetWidth; // start the highlight again
      el.classList.add('found');
      const control = el.querySelector('input:checked, [aria-checked="true"]') || el.querySelector('input:not(:disabled), button:not(:disabled)');
      if (control) control.focus({ preventScroll: true });
    };
    const ctx = {
      setting,
      alive: () => !mine.gone,
      on: (name, fn) => {
        const off = on(name, fn);
        mine.ends.push(off);
        return off;
      },
      leave: (fn) => mine.ends.push(fn),
      ready: () => !mine.gone && reveal(), // for parts that arrive later
      close: () => dialog.close(),
    };
    title.textContent = spec.title;
    clear(column).append(h('div.settings-page', { dataset: { page: id } }, spec.build(ctx)));
    scroller.scrollTop = 0;
    drawNav();
    reveal();
  }

  function drawNav() {
    const hits = findSettings(search.value, PAGES);
    clear(nav);
    // One stop for Tab; the arrow keys move inside.
    if (search.value.trim()) {
      if (!hits.length) nav.append(h('div.empty-note', 'No setting matches'));
      for (const hit of hits) {
        nav.append(h('button.nav-item.hit', { type: 'button', tabindex: hit === hits[0] ? '0' : '-1', onclick: () => { list(false); go(hit.page, hit.id); } }, icon(pageOf(hit.page).icon), h('span.nav-words', h('span.truncate', hit.label), hit.id ? h('span.nav-page.truncate', hit.pageTitle) : null)));
      }
      return;
    }
    const entry = (p) => {
      const here = !!page && p.id === page.id;
      const news = p.id === 'about' && ['available', 'ready'].includes(update.status);
      return h('button.nav-item', { type: 'button', 'aria-current': here ? 'page' : null, tabindex: here ? '0' : '-1', dataset: { page: p.id }, onclick: () => { go(p.id); current().focus(); list(false); } }, icon(p.icon), h('span.truncate', p.title), news ? h('span.nav-dot', { 'aria-label': 'An update is waiting' }) : null);
    };
    nav.append(...GROUPS.map(([name, pages], i) => h('div.nav-group', { role: 'group', 'aria-labelledby': `nav-group-${i}` }, h('h3', { id: `nav-group-${i}` }, name), pages.map(entry))));
  }
  const current = () => nav.querySelector('[aria-current]') || search;

  search.addEventListener('input', drawNav);
  search.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape' && search.value) {
      ev.preventDefault();
      search.value = '';
      drawNav();
    } else if (ev.key === 'Enter' || ev.key === 'ArrowDown') {
      ev.preventDefault();
      const first = nav.querySelector('[aria-current]') || nav.querySelector('button');
      if (first && ev.key === 'Enter' && search.value.trim()) first.click();
      else if (first) first.focus();
    }
  });
  nav.addEventListener('keydown', (ev) => {
    const items = [...nav.querySelectorAll('button')];
    const at = items.indexOf(document.activeElement);
    const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[ev.key];
    if (next == null || at < 0) return;
    ev.preventDefault();
    if (next < 0) search.focus();
    else if (items[next]) {
      items[next].focus();
      // As in a list of tabs, the page follows the arrow keys.
      if (!search.value.trim() && !oneColumn.matches) go(items[next].dataset.page), current().focus();
    }
  });

  const offUpdate = on('update', () => !search.value.trim() && !nav.contains(document.activeElement) && drawNav());
  const side = h('div.settings-side', h('div.settings-side-head', h('h2', 'Settings'), h('button.icon-btn', { type: 'button', 'data-tip': 'Close', onclick: () => dialog.close() }, icon('x'))), h('div.search-box', icon('search', 14), search), nav);
  const frame = h('div.settings-frame', side, h('div.settings-main', h('header.settings-head', listButton, title, closeButton), scroller));
  const dialog = openDialog({
    label: 'Settings',
    className: 'settings',
    body: frame,
    onClose: () => {
      leave();
      offUpdate();
      endSession();
      opened = null;
    },
  });
  opened = { go };
  go(wanted || lastPage, wanted ? setting : '');
  if (!setting) (oneColumn.matches ? title : current()).focus();
}

const STEPS = { available: () => `Download version ${update.latest}`, ready: () => 'Restart to update' };

async function nextUpdateStep() {
  const before = update.status;
  await advanceUpdate();
  if (opened || ['available', 'ready'].includes(before)) return;
  if (update.status === 'current') toast(`You have the latest version, ${appInfo.appVersion}`, { tone: 'ok' });
  else if (update.status === 'available') toast(`Version ${update.latest} is out`, { action: { label: 'Download', run: () => advanceUpdate() } });
  else if (update.status === 'error') toast('Looking for a new version did not work', { tone: 'error', action: { label: 'Show', run: () => openSettings('about') } });
}

export function installSettings() {
  installToasts();
  action({ id: 'settings.open', title: 'Settings', group: 'App', icon: 'settings', keys: 'mod+comma', run: (page, setting) => openSettings(page, setting) });
  action({
    id: 'update.next',
    get title() {
      return STEPS[update.status] ? STEPS[update.status]() : 'Check for updates';
    },
    group: 'App',
    icon: 'download',
    when: () => !['checking', 'downloading', 'installing'].includes(update.status),
    run: nextUpdateStep,
  });
}
