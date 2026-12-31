// The web as Meccha goes through it: the search as it is asked, its results as
// they come in, the page it reads with what it takes from it, and the way so
// far. All of it is the web's own words, and shown only as text.
//
//   webView({ onlarge }) → { el, update(web) } for the panel
//   openWeb(get, { front }) → the same over the whole window, several at once
import { h } from '../ui/dom.js';
import { icon } from '../ui/icon.js';
import { openDialog } from '../ui/dialog.js';
import { toast } from '../ui/toast.js';
import { on } from '../bus.js';
import { thumb } from './pictures.js';
import { address, foundAs, inFront, openedOnes, pageBlocks, pageTitle, wasOpened, webPicture, webSignature, wentOn, whyFailed } from './web.js';

const calm = () => document.documentElement.dataset.motion === 'reduced';
const frame = () => new Promise((go) => { setTimeout(go, 60); requestAnimationFrame(go); });
const count = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

async function openPage(url) {
  const res = await window.meccha.openExternal(url).catch(() => null);
  if (!res || res.ok === false) toast((res && res.error) || 'The page could not be opened.', { tone: 'error' });
}

/** The first letter of a site: its own icon would have to be fetched from it. */
const letter = (host) => h('span.web-letter', { 'aria-hidden': 'true' }, (/[\p{L}\p{N}]/u.exec(host) || ['?'])[0].toUpperCase());

const sites = (n) => count(n, 'place');
/** How it stands, in a word or two. */
function stateOf(it) {
  if (it.state === 'failed') return whyFailed(it).word;
  if (it.live) return it.kind === 'search' ? 'Searching' : it.page ? 'Reading' : 'Opening';
  if (it.kind === 'search') return it.state === 'done' || it.results.length ? (it.results.length ? count(it.results.length, 'result') : 'Nothing found') : 'Stopped';
  return it.page || it.state === 'done' ? '' : 'Stopped';
}

/** After a failure: what came instead. */
function insteadOf(it, items) {
  const next = it.state === 'failed' && wentOn(it, items);
  if (!next) return '';
  return next.kind === 'page' ? `went on with ${address(next.url).host}` : 'went on with another search';
}

// ── The text of a page ───────────────────────────────────────────────────

const kept = new Map(); // path → blocks, the last few
async function textOf(path) {
  if (kept.has(path)) return kept.get(path);
  const res = await window.meccha.webPage({ path }).catch(() => null);
  if (!res || !res.ok) return null;
  const parts = res.page.parts;
  const page = { blocks: pageBlocks(parts), whole: parts.length > 0 && parts.every((p) => p.taken), some: parts.some((p) => p.taken) };
  kept.set(path, page);
  if (kept.size > 8) kept.delete(kept.keys().next().value);
  return page;
}

const TAGS = { p: 'p', li: 'p.web-point', pre: 'pre' };
function blockEl(block, marks) {
  const words = block.spans.map((s) => (marks && s.taken ? h('mark', s.text) : s.text));
  if (block.kind === 'h') return h(`h${Math.min(6, block.level + 2)}.web-h`, { class: block.level < 3 ? 'big' : '', dir: 'auto' }, words);
  return h(TAGS[block.kind], { dir: 'auto' }, block.kind === 'li' ? h('span.web-mark', block.mark) : null, words);
}

// ── One of them ──────────────────────────────────────────────────────────

function card({ onlarge }) {
  const words = h('span.web-words', { dir: 'auto' });
  const state = h('span.web-state');
  const small = thumb();
  const large = onlarge ? h('button.icon-btn.sm', { type: 'button', 'aria-label': 'Show it large', dataset: { tip: 'Show it large' }, onclick: () => onlarge(item.id) }, icon('zoom-in', 14)) : null;
  const sign = h('span.web-sign');
  const bar = h('div.web-bar', sign, words, state, small.el, large);
  const body = h('div.web-body.selectable', { tabindex: '0', role: 'region' });
  const foot = h('div.web-foot');
  const el = h('section.web-card', bar, h('div.web-line', { 'aria-hidden': 'true' }), body, foot);
  let item = null;
  let drawn = 0; // what is on its way for an item that is gone is dropped
  let list = null;
  let shownPage = '';

  // A click anywhere on it, as on a picture, but not where one marks words or opens a page.
  if (onlarge) body.addEventListener('click', (ev) => !ev.target.closest('button, a') && String(getSelection()) === '' && onlarge(item.id));

  const failed = (items) => {
    const instead = insteadOf(item, items);
    return `${whyFailed(item).sentence}${instead ? ` Meccha ${instead}.` : ''}`;
  };
  /** The line below: first whose it is, where that is a helper's. */
  const below = (first, last = null) => {
    foot.replaceChildren(h('span', { dir: 'auto' }, [item.helper, first].filter(Boolean).join(' · ')), ...(last ? [h('span.web-gap'), last] : []));
    foot.hidden = !foot.textContent;
  };

  function drawResults(items) {
    const opened = openedOnes(items);
    const rows = item.results.map((r) => {
      const { host, path } = address(r.url);
      const row = list.rows.get(r.url) || h('li.web-result',
        letter(host),
        h('div',
          h('button.web-title', { type: 'button', dir: 'auto', dataset: { tip: r.url }, onclick: () => openPage(r.url) }, r.title || host),
          h('span.web-at', h('bdi', host), h('bdi.web-path', path)),
          r.text ? h('p', { dir: 'auto' }, r.text) : null));
      const read = wasOpened(opened, r.url);
      if (read !== row.classList.contains('read')) {
        row.classList.toggle('read', read);
        if (read) row.lastChild.children[1].append(h('span.web-read', icon('check', 12), 'Opened'));
        else row.querySelector('.web-read').remove();
      }
      list.rows.set(r.url, row);
      return row;
    });
    // Only what changed is moved: those that stand there stay where they are.
    rows.forEach((row, i) => { if (list.el.children[i] !== row) list.el.insertBefore(row, list.el.children[i] || null); });
    while (list.el.children.length > rows.length) list.el.lastChild.remove();
    const waits = !rows.length && (item.live ? 'Waiting for the first results' : item.state === 'failed' ? failed(items) : item.state === 'done' ? 'Nothing was found.' : 'It was stopped before anything came in.');
    list.none.textContent = waits || '';
  }

  async function drawPage(items) {
    const mine = drawn;
    const title = pageTitle(item, items);
    if (!item.page) {
      const found = foundAs(item, items);
      const note = item.state === 'failed' ? failed(items) : item.live ? 'Opening the page' : item.state === 'done' ? 'Its text was not kept.' : 'It was stopped before the page was there.';
      body.replaceChildren(h('article', title ? h('h3.web-h.big', { dir: 'auto' }, title) : null, found && item.live && found.text ? h('p', { dir: 'auto' }, found.text) : null, h('p.web-note', { dir: 'auto' }, note)));
      return;
    }
    if (shownPage === item.page) return;
    shownPage = item.page;
    const page = await textOf(item.page);
    if (mine !== drawn) return;
    if (!page) {
      body.replaceChildren(h('article', title ? h('h3.web-h.big', { dir: 'auto' }, title) : null, h('p.web-note', 'The text of this page is no longer there.')));
      return;
    }
    const marks = page.some && !page.whole;
    below('Text only', page.whole ? h('span', 'Read in full') : marks ? h('span.web-legend', h('mark', 'Marked'), ' is what Meccha took from it') : null);
    const same = page.blocks[0] && page.blocks[0].spans.map((s) => s.text).join('').trim() === title.trim();
    const article = h('article', title && !same ? h('h3.web-h.big', { dir: 'auto' }, title) : null);
    body.replaceChildren(article);
    body.scrollTop = 0;
    let went = !marks;
    // A long page comes in pieces, so that the window never waits for it.
    for (let i = 0; i < page.blocks.length; i += 150) {
      article.append(...page.blocks.slice(i, i + 150).map((b) => blockEl(b, marks)));
      const first = !went && article.querySelector('mark');
      if (first) {
        went = true;
        await frame();
        if (mine !== drawn) return;
        const top = first.getBoundingClientRect().top - body.getBoundingClientRect().top + body.scrollTop;
        if (top > body.clientHeight * 0.6) {
          // Only the last bit is seen moving: a long way would take a second or two.
          body.scrollTop = Math.max(body.scrollTop, top - 44 - body.clientHeight / 2);
          body.scrollTo({ top: top - 44, behavior: calm() ? 'auto' : 'smooth' });
        }
      }
      await frame();
      if (mine !== drawn) return;
    }
  }

  return {
    el,
    update(next, items) {
      const other = !item || item.id !== next.id;
      const at = `${next.said}${next.live}${items.length}`;
      if (!other && at === el.dataset.at) return;
      el.dataset.at = at;
      item = next;
      if (other) {
        drawn += 1;
        shownPage = '';
        el.classList.toggle('page', item.kind === 'page');
        const { host, path } = address(item.url);
        sign.replaceChildren(item.kind === 'page' ? letter(host) : icon('search', 14));
        words.replaceChildren(...(item.kind === 'page' ? [h('button.web-open', { type: 'button', dataset: { tip: 'Open in your browser' }, 'aria-label': `Open ${host}${path} in your browser`, onclick: () => openPage(item.at || item.url) }, h('bdi', host), h('bdi.web-path', path))] : [item.query]));
        list = item.kind === 'search' ? { rows: new Map(), el: h('ol.web-results'), none: h('p.web-note', { dir: 'auto' }) } : null;
        body.replaceChildren(...(list ? [list.el, list.none] : []));
        body.scrollTop = 0;
        body.setAttribute('aria-label', item.kind === 'page' ? `Text of ${host}` : `Results for ${item.query}`);
      }
      el.classList.toggle('live', item.live);
      state.textContent = stateOf(item);
      small.update(item.picture ? [webPicture(item)] : []);
      if (list) {
        drawResults(items);
        below(item.places.length ? `From ${item.places.length < 4 ? item.places.join(', ') : sites(item.places.length)}` : '');
      } else {
        if (!item.page) below(item.wanted ? `Looking for: ${item.wanted}` : '');
        drawPage(items);
      }
    },
  };
}

// ── The way so far ───────────────────────────────────────────────────────

const FEW = 6;
function trail({ choose, all: every = false }) {
  const rows = new Map();
  const list = h('ol.web-trail', { 'aria-label': 'Searches and pages, the newest first' });
  let all = every;
  const more = h('button.act-more', { type: 'button', hidden: true, onclick: () => { all = !all; again(); } });
  let again = () => {};
  return {
    el: h('div', list, more),
    update(items, front) {
      again = () => this.update(items, front);
      const shown = [...items].reverse().slice(0, all ? Infinity : FEW);
      const els = shown.map((it) => {
        let row = rows.get(it.id);
        if (!row) {
          row = h('button.web-step', { type: 'button', onclick: () => choose(it.id) });
          rows.set(it.id, row);
        }
        const title = it.kind === 'page' ? pageTitle(it, items) : it.query;
        const { host, path } = address(it.url);
        const instead = insteadOf(it, items);
        // Whose it is, and why it failed and what came instead.
        const under = [it.helper, it.state === 'failed' ? [whyFailed(it).word, instead].filter(Boolean).join(', ') : ''].filter(Boolean).join(' · ');
        const look = [it.said, it.live, title, instead].join();
        if (row.dataset.look !== look) {
          row.dataset.look = look;
          row.classList.toggle('live', it.live);
          if (it.kind === 'page') row.dataset.tip = `${host}${path}`;
          row.replaceChildren(
            h('span.web-sign', it.kind === 'page' ? letter(host) : icon('search', 13)),
            h('span.web-words', { dir: 'auto' }, title || `${host}${path}`, under ? h('span.web-why', under) : null),
            h('span.act-gap'),
            it.state === 'failed' ? '' : h('span.web-state', stateOf(it)));
        }
        if (front.includes(it.id)) row.setAttribute('aria-current', 'true');
        else row.removeAttribute('aria-current');
        return row;
      });
      els.forEach((row, i) => { if (!list.children[i] || list.children[i].firstChild !== row) list.insertBefore(row.parentNode || h('li', row), list.children[i] || null); });
      while (list.children.length > els.length) list.lastChild.remove();
      more.hidden = every || items.length <= FEW;
      more.textContent = all ? 'Show fewer' : `Show all ${items.length}`;
    },
  };
}

// ── In the panel, and large ──────────────────────────────────────────────

/** Which are in front, held long enough to be read. `draw(ids)` shows them. */
function front(draw, many) {
  const shown = new Map();
  let chosen = '';
  let web = null;
  let timer = 0;
  const go = () => {
    clearTimeout(timer);
    if (!web || !web.items.length) return;
    const now = Date.now();
    // What somebody chose stays, until something new begins.
    const { ids, again } = chosen && web.items.some((it) => it.id === chosen) ? { ids: [chosen], again: 0 } : inFront(web.items, shown, now, many());
    for (const id of [...shown.keys()]) if (!ids.includes(id)) shown.delete(id);
    for (const id of ids) if (!shown.has(id)) shown.set(id, now);
    draw(web, ids);
    // Alone, the last one comes to the front also when all is over by then.
    if (again && (web.live || many() === 1)) timer = setTimeout(go, again);
  };
  return {
    choose(id) { chosen = id; go(); },
    update(next) {
      if (web && next.items.length > web.items.length) chosen = '';
      web = next;
      go();
    },
    again: go,
    end: () => clearTimeout(timer),
  };
}

export function webView({ onlarge }) {
  const one = card({ onlarge });
  const way = trail({ choose: (id) => held.choose(id) });
  const el = h('div.web', one.el, way.el);
  const held = front((web, [id]) => {
    one.update(web.items.find((it) => it.id === id), web.items);
    way.update(web.items, [id]);
    way.el.hidden = web.items.length < 2;
  }, () => 1);
  return { el, update: held.update, end: held.end };
}

/** `get()` gives what `webOf` does, again each time something is said. */
export function openWeb(get, { front: first = '' } = {}) {
  const cards = new Map();
  const table = h('div.web-cards');
  const way = trail({ choose: (id) => held.choose(id), all: true });
  const columns = () => Math.max(1, Math.floor(table.clientWidth / 320));
  const shut = h('button.icon-btn', { type: 'button', 'aria-label': 'Close', dataset: { tip: 'Close', tipSide: 'top' }, autofocus: true, onclick: () => dialog.closeWith() }, icon('x'));
  const held = front((web, ids) => {
    for (const [id, one] of cards) if (!ids.includes(id)) { one.el.remove(); cards.delete(id); }
    ids.forEach((id, i) => {
      if (!cards.has(id)) cards.set(id, card({}));
      const one = cards.get(id);
      one.update(web.items.find((it) => it.id === id), web.items);
      if (table.children[i] !== one.el) table.insertBefore(one.el, table.children[i] || null);
    });
    // Rows are full: the last one takes what is left of its row.
    const across = Math.min(ids.length, columns());
    table.style.setProperty('--across', across);
    ids.forEach((id, i) => { cards.get(id).el.style.gridColumnEnd = `span ${i === ids.length - 1 ? across - (i % across) : 1}`; });
    way.update(web.items, ids);
  }, () => columns() * Math.max(1, Math.floor(table.clientHeight / 280)));
  let last = '';
  const draw = () => {
    const web = get();
    if (!web || webSignature(web) === last) return;
    last = webSignature(web);
    held.update(web);
  };
  const off = [on('web', draw), on('message', draw), on('finished', draw)];
  const dialog = openDialog({
    label: 'On the web',
    className: 'large web-large',
    body: [h('aside.web-side', h('div.web-side-head', h('h2', 'On the web'), shut), way.el), table],
    onClose: () => { held.end(); off.forEach((end) => end()); room.disconnect(); },
  });
  const room = new ResizeObserver(() => held.again());
  room.observe(table);
  draw();
  if (first) held.choose(first);
  return dialog;
}
