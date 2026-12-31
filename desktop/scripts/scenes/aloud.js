'use strict';

// Reading aloud, with voices that make no sound. Names start with "aloud-".

const { user, reply, text, sessions, withChat } = require('./fixtures.js');

const answer = `The import works again. I changed \`src/dates.ts\` so that plain dates stay local.

1. **Read** the file row by row.
2. **Check** every cell.

| Stage | Time |
| :--- | ---: |
| Read | 2 s |
| Check | 5 s |

Shall I write the test as well?`;

/** The voices of a computer, silent: a sentence lasts until \`next()\`. */
const silent = `(() => {
  const all = [{ voiceURI: 'a', name: 'Aria', lang: 'en-US', localService: true }, { voiceURI: 'g', name: 'Guy', lang: 'en-GB', localService: true }, { voiceURI: 'k', name: 'Katja', lang: 'de-DE', localService: true }, { voiceURI: 'o', name: 'Online', lang: 'en-US', localService: false }];
  let line = [];
  const begin = () => line[0] && !line[0].on && ((line[0].on = true), window.said.push(line[0].text), setTimeout(() => line[0]?.onstart?.(), 20));
  window.said = [];
  window.next = () => { const one = line.shift(); one?.onend?.(); begin(); };
  window.SpeechSynthesisUtterance = class { constructor(text) { this.text = text; } };
  const synth = { getVoices: () => all, speak(one) { line.push(one); begin(); }, cancel() { line = []; }, pause() {}, resume() {}, addEventListener() {} };
  Object.defineProperty(window, 'speechSynthesis', { value: synth });
})()`;

const scene = (name, run) => ({ name: `aloud-${name}`, state: withChat([user('Why are the dates one day off?'), reply([text(answer)])]), sessions, run });
const long = Array.from({ length: 60 }, (_, i) => [user(`And what about harbor ${i}?`), reply([text(`${answer}\n\n${`Harbor ${i} is open. `.repeat(60)}`)])]).flat();
const reads = `CSS.highlights.get('aloud') && [...CSS.highlights.get('aloud')][0].toString()`;

module.exports = [
  scene('reply', async ({ js, shot, click, key, wait, waitFor }) => {
    await js(silent);
    await click('.aloud-btn');
    await waitFor(`(${reads}) === 'The import works again. I changed src/dates.ts so that plain dates stay local.' || /import/.test(${reads})`);
    await shot('1');
    await js('next()');
    await wait(150);
    await shot('2');
    await click('.aloud-bar .btn');
    await shot('3-speed');
    await key('Escape');
    await waitFor(`!document.querySelector('.menu')`);
    if (!(await js(`!document.querySelector('.aloud-bar').hidden`))) await js(`console.error('Esc in the menu stopped the reading')`);
    await key('Escape');
    await waitFor(`document.querySelector('.aloud-bar').hidden && !CSS.highlights.get('aloud')`);
    console.log(`  said: ${JSON.stringify(await js('said'))}`);
  }),
  // Far from the screen a reply is taken down, and built anew when the person comes back to it.
  {
    ...scene('away', async ({ js, wait, waitFor }) => {
      const first = `document.querySelector('.transcript-column .msg.reply')`;
      const to = (y) => js(`document.querySelector('.transcript-scroll').scrollTop = ${y}; 1`);
      const wrong = (what) => js(`console.error(${JSON.stringify(what)})`);
      await js(silent);
      await to(0);
      await waitFor(`!!${first}.querySelector('.aloud-btn')`);
      await js(`window.was = ${first}; was.querySelector('.aloud-btn').click()`);
      await waitFor(`/import/.test(${reads})`);
      await to(1e6);
      await waitFor(`!was.isConnected`);
      await js('next()');
      await wait(150);
      if (await js(`document.querySelector('.aloud-bar').hidden || said.length < 2`)) await wrong('The reading ended with the reply off the screen');
      if (await js(`!!(${reads})`)) await wrong('Something is marked that is not on the screen');
      await to(0);
      await waitFor(`!!${first}.querySelector('.aloud-btn')`);
      await js('next()');
      await waitFor(`!!(${reads})`);
      if (await js(`${first} === was || !${first}.contains([...CSS.highlights.get('aloud')][0].startContainer)`)) await wrong('The mark is not in the reply built anew');
    }),
    state: withChat(long),
  },
  scene('marked', async ({ js, shot, click, waitFor }) => {
    await js(silent);
    await js(`(() => { const at = document.querySelector('.md li').childNodes[1]; getSelection().setBaseAndExtent(at, 5, document.querySelectorAll('.md li')[1].childNodes[1], 6); })()`);
    await waitFor(`!document.querySelector('.aloud-marked').hidden`);
    await shot('1');
    await click('.aloud-marked');
    await waitFor(`!!(${reads})`);
    await shot('2');
  }),
  scene('settings', async ({ js, shot, wait, waitFor }) => {
    await js(silent);
    await js(`import('./js/settings.js').then((m) => m.openSettings('voice'))`);
    await waitFor(`!!document.querySelector('[data-setting="aloud"]')`);
    await js(`document.querySelector('[data-setting="aloud"]').scrollIntoView({ block: 'center' })`);
    await wait(300);
    await shot();
  }),
];
