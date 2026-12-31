'use strict';

// Voice mode, led by the scene: no microphone and no sound.

const { base, sessions } = require('./fixtures.js');

const small = '900x640';

const must = (what, js) => `(() => { if (!(${js})) throw new Error('not so: ' + ${JSON.stringify(what)}); return 1; })()`;
const talk = (js, event) => js(`window.mock.talk(${JSON.stringify(event)}); 1`);
const line = (js, event) => js(`window.mock.line(${JSON.stringify(event)}); 1`);
const text = (sel) => `(document.querySelector('${sel}') || { textContent: '' }).textContent`;
const QUESTION = 'Why do bookings land on the wrong day?';

module.exports = [
  {
    name: 'talk', state: base(), sessions,
    async run({ js, wait, waitFor, shot, key, type }) {
      await js(`document.getElementById('talk-start').click(); 1`);
      await waitFor(`${text('.talk-state')} === 'Listening'`);
      await wait(500);
      await js(must('the fox listens', `document.querySelector('#talk .fox-talks').dataset.does === 'listen'`));
      await shot('1-listens');
      await talk(js, { type: 'state', state: 'hearing' });
      await talk(js, { type: 'text', text: 'Why do bookings land' });
      await talk(js, { type: 'levels', levels: [0.7], voice: 0 });
      await wait(400);
      await shot('2-hears');
      await talk(js, { type: 'said', message: 'said-1', text: QUESTION });
      await line(js, { type: 'turn', id: 'said-1' });
      await talk(js, { type: 'state', state: 'thinking' });
      await line(js, { type: 'assistant', message: { content: [{ type: 'tool_use', id: 't1', name: 'Read', input: { file_path: 'src/dates.ts' } }] } });
      await waitFor(`${text('.talk-doing')}.includes('dates.ts')`);
      await wait(400);
      await shot('3-works');
      await talk(js, { type: 'state', state: 'speaking' });
      const answer = { type: 'speaks', n: 1, text: 'The dates are read as times in London, so an evening booking moves to the next day.' };
      await talk(js, answer);
      await talk(js, { type: 'levels', levels: [0], voice: 0.6 });
      await wait(400);
      await js(must('one can speak over it', `${text('.talk-notice')} === 'Just speak to interrupt'`));
      await js(must('it can be told to be quiet', `!document.querySelector('.talk-fox').disabled`));
      await shot('4-speaks');
      // Somebody spoke, or so it seemed: silent in the middle of the sentence.
      await talk(js, { type: 'spoken', n: 1, heard: 0.45 });
      await talk(js, { type: 'state', state: 'hearing' });
      await talk(js, { type: 'levels', levels: [0.5], voice: 0 });
      await wait(400);
      await js(must('the rest is still to be said', `${text('.talk-unsaid')}.includes('next day')`));
      await shot('4c-held');
      await talk(js, { type: 'state', state: 'speaking' });
      await talk(js, answer);
      await wait(200);
      await js(must('it goes on', `!${text('.talk-unsaid')}`));
      await talk(js, { type: 'deaf', why: 'speaks', message: 'I cannot tell your voice from mine here, so I listen again when I have finished. Click or press Esc to interrupt.' });
      await wait(200);
      await js(must('it says that it does not listen', `${text('.talk-notice')}.includes('Esc to interrupt')`));
      await shot('4d-cannot-tell');
      // What was said is in the chat as if it had been written.
      await talk(js, { type: 'spoken', n: 1, heard: 1 });
      await talk(js, { type: 'deaf', why: 'plays', message: 'This computer is playing something. I listen again when it is silent.' });
      await talk(js, { type: 'state', state: 'listening' });
      await wait(200);
      await js(must('it says why it does not listen', `${text('.talk-state')} === 'Not listening'`));
      await shot('4b-a-film');
      await key('Escape');
      await waitFor(`document.getElementById('talk').classList.contains('hidden')`);
      await js(must('the message is there', `${text('.transcript-column')}.includes(${JSON.stringify(QUESTION)})`));
      await js(must('the talk goes on', `!document.querySelector('.talk-sign').classList.contains('hidden')`));
      await type('And in writing');
      await wait(300);
      await shot('5-in-the-chat');
      await js(`[...document.querySelectorAll('.talk-sign button')].find((b) => b.textContent === 'End').click(); 1`);
      await waitFor(`document.querySelector('.talk-sign').classList.contains('hidden')`);
    },
  },
  {
    name: 'talk-asks', state: base(), sessions, size: small,
    async run({ js, wait, waitFor, shot }) {
      await js(`window.__meccha.runAction('talk.start'); 1`);
      await waitFor(`${text('.talk-state')} === 'Listening'`);
      await talk(js, { type: 'question', ask: 'a1', say: 'Which colour? Blue, or dark green?', aloud: true });
      await wait(300);
      await js(must('it is answered by speaking', `${text('.talk-ask')}.includes('Say your answer')`));
      await shot('1-aloud');
      await talk(js, { type: 'question', ask: 'a2', say: 'Delete 14 files. It is on the screen, please answer there.', aloud: false });
      await wait(200);
      await js(must('what allows something is answered in the chat', `${text('.talk-ask button')} === 'Answer in the chat'`));
      await js(`document.querySelector('.talk-mute').click(); 1`);
      await waitFor(`${text('.talk-state')} === 'Your microphone is off'`);
      await wait(400);
      await shot('2-muted');
      await talk(js, { type: 'error', kind: 'microphone_gone', message: 'The microphone was unplugged', fix: 'Plug it in and start again', text: 'and also the' });
      await waitFor(`document.getElementById('talk').classList.contains('hidden')`);
      await js(must('nothing that was heard is lost', `document.getElementById('input').value === 'and also the'`));
    },
  },
];
