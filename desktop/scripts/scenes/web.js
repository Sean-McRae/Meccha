'use strict';

// The web as Meccha goes through it: in the panel, large, small window, and
// afterwards in the chat.

const { HOME, now, tool, text, user, reply, withChat } = require('./fixtures.js');

const FILES = `${HOME}\\.meccha\\projects\\atlas\\x1.files\\views`;
const ASKED = 'opening hours on public holidays structured data';
const hit = (title, url, words) => ({ title, url, text: words });
const HITS = [
  hit('Opening hours: how to mark up holidays', 'https://docs.example.org/hours/holidays', 'A holiday is a row of its own with the date it holds for. Where a day is closed, opens and closes are the same.'),
  hit('OpeningHoursSpecification', 'https://schema.example.org/OpeningHoursSpecification', 'A structured value with the days and the times a place is open, also for single dates.'),
  hit('Why your holiday hours do not show', 'https://blog.example.net/2026/02/holiday-hours-do-not-show', 'Most often the date is there without its time zone. Three pages we mended and what was wrong with them.'),
  hit('Öffnungszeiten an Feiertagen', 'https://hilfe.example.de/zeiten/feiertage', 'Feiertage stehen vor den gewöhnlichen Tagen der Woche.'),
];
const PAGE = [
  { text: '# Opening hours: how to mark up holidays\n\nA place has its hours of the week, and days on which something else holds. Both stand in the same list. This page says how the two go together, and [what a search shows of them](https://docs.example.org/x).\n\n## The hours of the week\n\nEvery row names its days and the time from and to. A row without days holds for all of them.\n\n- Days are written in full\n- Times are those of the place, not of the reader\n- After midnight belongs to the day before\n\n## Single days\n\n', taken: false },
  { text: 'A holiday is a row of its own, with `validFrom` and `validThrough` on the same date. It goes before the row of the week for that day. Where the place is closed, `opens` and `closes` are both 00:00.', taken: true },
  { text: '\n\n```\n{\n  "opens": "00:00",\n  "closes": "00:00",\n  "validFrom": "2026-04-03",\n  "validThrough": "2026-04-03"\n}\n```\n\n## Common mistakes\n\n', taken: false },
  { text: 'A date without a time zone is read as midnight UTC. In the Americas the row then holds for the day before.', taken: true },
  { text: '\n\nRows of last year may stay: they no longer hold for any day.\n\n| Day | Opens | Closes |\n| --- | --- | --- |\n| Friday | 09:00 | 17:00 |\n| Holiday | 00:00 | 00:00 |\n', taken: false },
];
const pages = { [`${FILES}\\web_p1.json`]: PAGE, [`${FILES}\\web_p2.json`]: [{ text: 'OpeningHoursSpecification\n\nA structured value with the days and the times a place is open.\n\ndayOfWeek\nThe days for which these hours hold.', taken: true }] };
const line = (id, fields) => ({ type: 'web', id, tool_use_id: 'look', agent_id: null, in_call: null, ...fields });
const search = (id, query, state, more = {}) => line(id, { kind: 'search', query, state, ...more });
const page = (id, url, state, more = {}) => line(id, { kind: 'page', url, wanted: 'how a closed holiday is written', state, ...more });
const answers = { pages };
const STEP = { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'look', name: 'LookUp', input: { look: [{ for: 'how holidays are written in opening hours' }] } }] } };
const must = async (s, code, else_) => {
  if (!(await s.js(code))) throw new Error(else_);
};
const say = (s, ...lines) => s.js(`window.mock.say(window.__meccha.currentChat().id, ${lines.map((l) => JSON.stringify(l)).join(', ')})`);
const front = (words) => `document.querySelector('#panel .web-bar .web-words')?.textContent.includes(${JSON.stringify(words)})`;

async function begin(s) {
  await s.wait(400);
  await s.js(`window.__meccha.runAction("panel.toggle")`);
  await s.js(`window.__meccha.engine.send("How do I write a closed holiday into the opening hours?")`);
  await s.waitFor(`!!document.querySelector('.work.live')`);
}

module.exports = [
  ...['1320x860', '720x520'].map((size) => ({
    name: `web-live-${size.split('x')[0]}`, state: withChat([]), answers, size,
    script: [{ lines: [STEP] }, { wait: 60000 }],
    async run(s) {
      await begin(s);
      await say(s, search('s1', ASKED, 'asked'));
      await s.waitFor(front(ASKED));
      await s.wait(200);
      await s.shot('1-asked');
      await say(s, search('s1', ASKED, 'found', { place: 'Bing', results: HITS.slice(0, 2) }));
      await s.waitFor(`document.querySelectorAll('.web-result').length === 2`);
      await s.js(`window.first = document.querySelector('.web-result')`);
      await say(s, search('s1', ASKED, 'found', { place: 'DuckDuckGo', results: HITS.slice(2) }));
      await s.waitFor(`document.querySelectorAll('.web-result').length === 4`);
      await must(s, `document.querySelector('.web-result') === window.first`, 'What stands there stays where it is');
      await s.wait(400);
      await s.shot('2-found');
      await say(s, search('s1', ASKED, 'done', { results: HITS }), page('p1', HITS[0].url, 'opening'), page('p2', HITS[1].url, 'opening'), page('p3', HITS[2].url, 'opening'));
      await s.waitFor(front('example.net') , 4000);
      await must(s, `document.querySelectorAll('.web-trail .live').length === 3`, 'All three are on their way');
      await s.wait(200);
      await s.shot('3-opening');
      await say(s, page('p3', HITS[2].url, 'failed', { note: 'WebFetch got HTTP 403 for https://blog.example.net. The site refuses programs.' }), page('p2', HITS[1].url, 'read', { title: 'OpeningHoursSpecification', at: HITS[1].url, page: `${FILES}\\web_p2.json` }), page('p2', HITS[1].url, 'done'));
      await say(s, page('p1', HITS[0].url, 'read', { title: HITS[0].title, at: HITS[0].url, page: `${FILES}\\web_p1.json` }));
      await s.waitFor(`!!document.querySelector('#panel .web-body mark')`, 5000);
      await s.wait(900);
      await must(s, `(() => { const b = document.querySelector('#panel .web-body').getBoundingClientRect(); const m = document.querySelector('#panel .web-body mark').getBoundingClientRect(); return m.top >= b.top && m.top < b.bottom; })()`, 'What was taken should be in sight');
      await s.shot('4-read');
      await must(s, `document.querySelector('#panel .web-foot').offsetHeight > 0 && document.querySelector('#panel .web-foot').textContent.includes('Text only')`, 'It says that this is no picture');
      await must(s, `!document.querySelector('#panel .web-body').innerHTML.includes('](')`, 'No signs of Markdown');
      await s.js(`[...document.querySelectorAll('#panel .web-step')].pop().click()`);
      await s.waitFor(front(ASKED));
      await must(s, `document.querySelectorAll('.web-read').length === 2`, 'The results that were opened say so');
    },
  })),
  ...['1320x860', '720x520'].map((size) => ({
    name: `web-large-${size.split('x')[0]}`, state: withChat([]), answers, size,
    script: [{ lines: [STEP] }, { wait: 60000 }],
    async run(s) {
      await begin(s);
      await say(s, search('s1', ASKED, 'asked'), search('s1', ASKED, 'done', { results: HITS }), page('p1', HITS[0].url, 'opening'), page('p2', HITS[1].url, 'opening'), search('s2', 'schema closed all day opens closes same time', 'asked'));
      await say(s, page('p1', HITS[0].url, 'read', { title: HITS[0].title, at: HITS[0].url, page: `${FILES}\\web_p1.json` }), page('p2', HITS[1].url, 'read', { title: 'OpeningHoursSpecification', at: HITS[1].url, page: `${FILES}\\web_p2.json` }), search('s2', 'schema closed all day opens closes same time', 'found', { place: 'Bing', results: HITS.slice(1, 3) }));
      await s.waitFor(`!!document.querySelector('#panel .web-card')`);
      await s.js(`document.querySelector('#panel .web-bar .icon-btn').click()`);
      await s.waitFor(`document.querySelectorAll('dialog .web-card').length >= 1`);
      await s.wait(900);
      await must(s, `[...document.querySelectorAll('dialog .web-card')].every((c) => c.getBoundingClientRect().bottom <= innerHeight && c.getBoundingClientRect().right <= innerWidth)`, 'All of each card is in the window');
      await s.shot();
      await s.key('Escape');
      await s.wait(300);
      await must(s, `!document.querySelector('dialog') && !!document.querySelector('.work.live')`, 'Esc closes it, and the work goes on');
    },
  })),
  {
    // Helpers search at the same time, one of them in Meccha's own browser.
    name: 'web-helpers', state: withChat([]), answers,
    script: [{ lines: [{ type: 'assistant', message: { content: [1, 2].map((n) => ({ type: 'tool_use', id: `h${n}`, name: 'Agent', input: { description: ['Rules for holidays', 'What others do'][n - 1], prompt: 'Look.' } })) } }] }, { wait: 60000 }],
    async run(s) {
      await begin(s);
      const of = (n, fields) => ({ ...fields, tool_use_id: `x${n}`, agent_id: `a${n}`, in_call: `h${n}` });
      await say(s, ...[1, 2].map((n) => ({ type: 'agent', id: `a${n}`, kind: 'start', agent_type: 'general-purpose', description: ['Rules for holidays', 'What others do'][n - 1] })));
      await say(s, of(1, search('s1', ASKED, 'asked')), of(2, search('s2', 'opening hours page examples', 'asked')), of(1, search('s1', ASKED, 'found', { place: 'Bing', results: HITS })), of(2, search('s2', 'opening hours page examples', 'found', { place: 'Bing', results: HITS.slice(1) })));
      await say(s, of(2, search('s2', 'opening hours page examples', 'picture', { path: `${FILES}\\s2.jpg`, width: 1280, height: 800, place: 'Bing' })));
      await s.waitFor(`!!document.querySelector('#panel .web-bar .pic:not([hidden]) img:not([hidden])')`, 5000);
      await must(s, `[...document.querySelectorAll('.web-why')].map((e) => e.textContent).join() === 'What others do,Rules for holidays'`, 'Whose search it is');
      await s.wait(300);
      await s.shot();
      await s.js(`document.querySelector('#panel .web-bar .icon-btn').click()`);
      await s.wait(700);
      await s.shot('large');
    },
  },
  {
    name: 'web-after', answers,
    state: withChat([user('How do I write a closed holiday?'), reply([
      tool('LookUp', { look: [{ for: 'how holidays are written' }] }, 'Found it.', { web: [
        { id: 's1', kind: 'search', query: ASKED, url: '', wanted: '', state: 'done', results: HITS, places: ['Bing'], begun: now - 9000, changed: now - 8000, said: 3 },
        { id: 'p1', kind: 'page', query: '', url: HITS[0].url, wanted: 'closed', state: 'done', title: HITS[0].title, at: HITS[0].url, page: `${FILES}\\gone.json`, results: [], places: [], begun: now - 7000, changed: now - 6000, said: 3 },
      ] }),
      text('As a row of its own, with both times 00:00.'),
    ])]),
    async run(s) {
      await s.wait(300);
      await s.js(`window.__meccha.runAction("panel.show", "web")`);
      await s.waitFor(`document.querySelector('#panel .web-body')?.textContent.includes('no longer there')`, 3000);
      await must(s, `!document.querySelector('.web-card.live')`, 'Nothing goes on any more');
      await s.wait(300);
      await s.shot();
    },
  },
];
