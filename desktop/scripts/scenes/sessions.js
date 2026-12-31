'use strict';

// Chats the program saved: of every folder, long ones, unfinished ones, and
// when they cannot be read.

const { ATLAS, base, sessions, now, hour, day } = require('./fixtures.js');

const iso = (at) => new Date(at).toISOString();
const said = (text, at) => ({ role: 'user', content: [{ type: 'text', text }], said: text, at: iso(at) });
const answer = (text, at) => ({ role: 'assistant', content: [{ type: 'text', text }], at: iso(at) });
const run = (id, command, result, at) => [
  { role: 'assistant', content: [{ type: 'tool_use', id, name: 'Bash', input: { command } }], at: iso(at) },
  { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: result, is_error: false }], at: iso(at) },
];
const meta = { id: 'cli-1', model: 'sonata-large', created_at: iso(now - 5 * hour), updated_at: iso(now - 4 * hour) };

const everywhere = {
  [ATLAS]: [{ ...sessions[ATLAS][0], unfinished: true, updated_at: iso(now - 60e3) }, sessions[ATLAS][1]],
  'C:\\code\\tide-tables': [{ id: 'o-1', title: 'Read the tide tables from the harbor office', updated_at: iso(now - 2 * hour) }, { id: 'o-2', title: 'Plot a month of tides', updated_at: iso(now - 3 * day) }],
  'C:\\Users\\Robin\\Documents\\garden-plan': [{ id: 'o-3', title: 'Beds for the north side', updated_at: iso(now - 5 * day) }],
};

const whole = {
  ok: true,
  whole: true,
  session: {
    meta,
    messages: [
      said('Bench the old and the new parser on the files of last month.', now - 5 * hour),
      ...run('b1', 'node bench/old.js', 'old: 41.2 s', now - 5 * hour),
      ...run('b2', 'node bench/new.js', 'new: 13.4 s', now - 4.9 * hour),
      answer('The new parser takes 13.4 seconds where the old one takes 41.2.', now - 4.9 * hour),
      { type: 'summary', text: 'The person wants both parsers compared on last month’s files.\n\n- old: 41.2 s\n- new: 13.4 s', at: iso(now - 4.5 * hour) },
      said('And with the files of the whole year?', now - 4.2 * hour),
      ...run('b3', 'node bench/new.js --year', 'new: 160 s', now - 4.1 * hour),
      answer('For the whole year the new parser needs 160 seconds. The old one is still\n\n[The reply stops here: the session ended while it was being written.]', now - 4 * hour),
    ],
  },
};

/** A session of days: `count` messages, summed up now and then. Made in the page: a scene travels on a command line. */
const days = `(count) => {
  const iso = (i) => new Date(Date.now() - 5 * 3600e3 + i * 1000).toISOString();
  const said = ${said}, answer = ${answer}, run = ${run};
  return { meta: { model: 'sonata-large' }, messages: Array.from({ length: count }, (_, i) => {
    if (i % 400 === 399) return { type: 'summary', text: 'Up to step ' + i, at: iso(i) };
    if (i % 20 === 0) return said('Step ' + i + ': go on with the next file', i);
    if (i % 20 === 19) return answer('Step ' + i + ' is done. The file has a header, ' + i + ' rows and a sum at its end.', i);
    return i % 2 ? run('t' + i, 'node check.js ' + i, '', i)[0] : run('t' + (i - 1), '', ('row ' + i + ': fine\\n').repeat(40), i)[1];
  }) };
}`;

const press = (js, text, of = '.side-row') => js(`(() => { const el = [...document.querySelectorAll(${JSON.stringify(of)})].find((e) => e.textContent.includes(${JSON.stringify(text)})); if (!el) throw new Error('not there: ' + ${JSON.stringify(text)}); el.click(); })()`);

module.exports = [
  // A terminal works on one: said on the home screen and over the message box.
  { name: 'sess-elsewhere', state: base(), sessions: { ...everywhere, [ATLAS]: [{ ...everywhere[ATLAS][0], working: true }, sessions[ATLAS][1]] }, answers: { sessionsShow: whole }, async run({ js, shot, wait }) {
    await wait(900);
    await shot('1-home');
    await js(`window.__meccha.sessions.openSession('cli-1', ${JSON.stringify(ATLAS)})`);
    await wait(500);
    await shot('2-chat');
  } },
  { name: 'sess-list', state: base(), sessions: everywhere, answers: { sessionsShow: whole }, async run({ js, shot, wait }) {
    await wait(900);
    await shot('1-home');
    await press(js, 'tide-tables');
    await wait(300);
    await shot('2-other');
    await press(js, 'bench the parser');
    await wait(700);
    await shot('3-end');
    await js(`document.querySelector('.transcript-scroll').scrollTop = 0`);
    await press(js, 'summed up', '.summed-up button');
    await wait(400);
    await shot('4-summary');
  } },
  { name: 'sess-narrow', size: '720x520', state: base(), sessions: everywhere, answers: { sessionsShow: whole }, async run({ shot, wait }) { await wait(900); await shot(); } },
  { name: 'sess-fail', state: { ...base(), chats: {} }, answers: { sessionsList: { ok: false, sessions: [], error: 'Meccha took too long to answer.' } }, async run({ js, shot, wait }) {
    await wait(900);
    await shot();
    if (/No chats yet/.test(await js(`document.querySelector('.side-list').textContent`))) throw new Error('says that there are none');
  } },
  { name: 'sess-days', state: base(), sessions: everywhere, async run({ js, shot, wait }) {
    await wait(900);
    const took = await js(`(async () => {
      const m = window.__meccha;
      const { messagesFromCli } = await import('./js/chat/saved.js');
      const session = (${days})(6000);
      const start = performance.now();
      m.createChat({ title: 'Days', sessionId: 'cli-1', fromCli: true, whole: true, messages: messagesFromCli(session) });
      const shown = performance.now();
      const save = m.changes();
      const saved = performance.now();
      const el = document.querySelector('.transcript-scroll');
      const from = performance.now();
      let worst = 0;
      for (let i = 0; i < 60; i += 1) { const a = performance.now(); el.scrollTop = el.scrollHeight * (1 - i / 60); await new Promise(requestAnimationFrame); worst = Math.max(worst, performance.now() - a); }
      return { open: Math.round(shown - start), save: Math.round(saved - shown), bytes: Object.values(save.chats).reduce((n, c) => n + c.length, 0), worst: Math.round(worst), messages: m.currentChat().messages.length };
    })()`);
    console.log(`  sess-days: ${JSON.stringify(took)}`);
    await wait(500);
    await js(`document.querySelector('.transcript-scroll').scrollTop = 0`);
    await wait(500);
    await shot();
  } },
];
