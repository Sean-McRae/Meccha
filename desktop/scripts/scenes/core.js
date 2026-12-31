'use strict';

// The pictures that show the whole window. Each part has its own file beside
// this one for its details.

const { base, sessions, withChat, fixedDates } = require('./fixtures.js');

module.exports = [
  { name: 'home', state: base(), sessions },
  { name: 'chat', state: withChat(fixedDates), sessions },
  {
    name: 'stream',
    state: base(),
    sessions,
    speed: 4,
    async run({ js, wait, waitFor, shot }) {
      js(`window.__meccha.engine.send('Bookings land on the wrong day in the US. Find out why and fix it.')`);
      await wait(700);
      await shot('1-early');
      await wait(900);
      await shot('2-working');
      await waitFor('window.__meccha.idle()');
      await shot('3-done');
    },
  },
  { name: 'terminal', state: base({ view: 'terminal' }), sessions, async run({ wait, shot }) { await wait(500); await shot(); } },
];
