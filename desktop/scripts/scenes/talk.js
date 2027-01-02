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
      await talk(js, { type: 'deaf', why: 'speaks', message: 'I can\'t tell our voices apart here. Click or press Esc to interrupt.' });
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
    // The large view is gone with the click, whatever is going on and whether the session answers or not.
    name: 'talk-ends', state: base(), sessions, size: small,
    async run({ js, wait, waitFor, shot }) {
      const gone = `document.getElementById('talk').classList.contains('hidden') && document.querySelector('.talk-sign').classList.contains('hidden') && !document.querySelector('.fox-talks')`;
      const begin = async () => {
        await js(`window.__meccha.runAction('talk.start'); 1`);
        await waitFor(`${text('.talk-state')} === 'Listening'`);
      };
      const end = () => js(`[...document.querySelectorAll('.talk-bar button')].find((b) => b.textContent === 'End').click(); 1`);
      await begin();
      await end();
      await js(must('it is gone at once', gone));
      await begin();
      await talk(js, { type: 'said', message: 'said-1', text: QUESTION });
      await line(js, { type: 'turn', id: 'said-1' });
      await talk(js, { type: 'state', state: 'thinking' });
      await js(`window.mock.talkHangs(true); 1`);
      await end();
      await js(must('also while it works and says nothing', gone));
      await js(must('and the chat can be used', `!document.getElementById('chat-view').classList.contains('talks')`));
      await wait(200);
      await shot('1-over');
      await js(`window.mock.talkHangs(false); 1`);
      await begin();
      await talk(js, { type: 'ended' });
      await js(must('the end of the session ends it too', gone));
    },
  },
  {
    name: 'talk-camera', state: base(), sessions, size: small,
    async run({ js, wait, waitFor, shot }) {
      const button = `document.querySelector('#talk .camera-btn')`;
      await js(`window.__meccha.runAction('talk.start'); 1`);
      await waitFor(`${text('.talk-state')} === 'Listening'`);
      await js(must('a program without a camera has no button', `${button}.classList.contains('hidden')`));
      await line(js, { type: 'state', camera: { on: false, allowed: false, asked: true } });
      await talk(js, { type: 'speaks', n: 1, text: 'Click the camera, then I see you.' });
      await waitFor(`${button}.classList.contains('primary')`);
      await wait(300);
      await shot('1-asked');
      await js(`${button}.click(); 1`);
      await js(must('what they were asked for is done', `${text('.talk-own')} === ''`));
      await waitFor(`${button}.getAttribute('aria-pressed') === 'true'`);
      await wait(200);
      await shot('2-open');
      await js(`window.__meccha.runAction('talk.start'); 1`);
      await waitFor(`${text('.camera-line strong')} === 'Your camera is open'`);
      await js(must('nothing asks for the click any more', `!document.body.innerText.includes('Click the camera')`));
      await js(must('it says where pictures go', `${text('.camera-line')}.includes('api.example.com')`));
      await wait(300);
      await shot('3-in-the-chat');
      await js(`document.querySelector('.camera-line button').click(); 1`);
      await waitFor(`document.querySelector('.camera-line').classList.contains('hidden')`);
    },
  },
  {
    name: 'watching', state: base(), sessions, size: small,
    async run({ js, wait, waitFor, shot, key, type }) {
      const film = () => line(js, { type: 'state', watching: [{ name: 'the film in Firefox', camera: false, unseen: null, to: 'api.example.com', tokens_a_minute: 12000 }] });
      await js(`window.__meccha.runAction('talk.start'); 1`);
      await waitFor(`${text('.talk-state')} === 'Listening'`);
      // No reply runs: the large view names what is watched, with a Stop.
      await film();
      await waitFor(`${text('.talk-stage')}.includes('Watching the film in Firefox')`);
      await wait(300);
      await shot('0-large');
      await js(`[...document.querySelectorAll('.talk-stage .control-line:not(.hidden) button')].find((b) => b.textContent === 'Stop').click(); 1`);
      await waitFor(`document.querySelector('.talk-stage [aria-label="What Meccha watches"]').classList.contains('hidden')`);
      // Esc shows the chat, and the next one ends the watching; the draft stays.
      await film();
      await key('Escape');
      await waitFor(`document.getElementById('talk').classList.contains('hidden')`);
      const gone = `document.querySelector('.composer-above [aria-label="What Meccha watches"]').classList.contains('hidden')`;
      await js(must('it is still watched', `!${gone}`));
      await type('A draft');
      await key('Escape');
      await waitFor(gone);
      await js(must('the draft stays', `document.getElementById('input').value === 'A draft'`));
      // The same where the keyboard is in no box.
      await film();
      await waitFor(`!${gone}`);
      await js(`document.activeElement.blur(); 1`);
      await key('Escape');
      await waitFor(gone);
      await js(`window.__meccha.runAction('talk.end'); 1`);
      await line(js, { type: 'state', camera: { on: true, allowed: true, asked: false }, watching: [{ name: 'the camera', camera: true, to: 'api.example.com', tokens_a_minute: 9000 }, { name: 'the film in Firefox', camera: false, unseen: 'its window is minimized', to: 'api.example.com', tokens_a_minute: 12000 }] });
      await waitFor(`${text('.composer-above')}.includes('Watching the film in Firefox')`);
      await wait(300);
      await shot('1-both');
      await js(`window.__meccha.runAction('settings.open', 'work', 'camera'); 1`);
      await waitFor(`document.body.innerText.includes('Small pictures go to your model\\'s server')`);
      await wait(600);
      await shot('2-switch');
    },
  },
  ...['1320x860', '720x520'].map((at) => ({
    // Two things at once: each ends alone, by the mouse and the keyboard, and Stop ends all.
    name: `watching-two-${at.split('x')[0]}`, state: base(), sessions, size: at,
    async run({ js, wait, waitFor, shot }) {
      const row = '.composer-above [aria-label="What Meccha watches"]';
      const names = `[...document.querySelectorAll('${row} .control-one')].map((b) => b.textContent).join('|')`;
      const all = [{ id: 3, name: 'the film in Firefox', camera: false, to: 'api.example.com', tokens_a_minute: 12000 }, { id: 4, name: 'the log of the nightly import', camera: false, to: 'api.example.com', tokens_a_minute: 3000 }, { id: 5, name: 'Harbor bookings', camera: false, unseen: 'its window is minimized', to: null, tokens_a_minute: 0 }];
      await js(`window.__meccha.engine.send('Watch these for me'); 1`);
      await waitFor('window.__meccha.idle() && window.__meccha.currentChat().messages.length > 0', 20000);
      await js(`window.mock.keep(window.__meccha.currentChat().id, ${JSON.stringify({ watching: all })}); 1`);
      await waitFor(`${names} === 'the film in Firefox|the log of the nightly import|Harbor bookings'`);
      await js(must('Stop says that it ends all', `[...document.querySelectorAll('${row} button')].at(-1).textContent === 'Stop all'`));
      await wait(400);
      await shot('0-three');
      await js(`document.querySelector('${row} .control-one').focus(); document.activeElement.click(); 1`);
      await waitFor(`${names} === 'the log of the nightly import|Harbor bookings'`);
      await js(must('the keyboard stays at the next one', `document.activeElement.textContent === 'the log of the nightly import'`));
      await js(`document.activeElement.click(); 1`);
      await waitFor(`${names} === ''`);
      await js(must('one alone stands as it always did', `document.querySelector('${row} strong').textContent === 'Watching Harbor bookings' && !document.querySelector('${row} strong').classList.contains('sr-only')`));
      await js(must('and the keyboard is at its Stop', `document.activeElement.textContent === 'Stop'`));
      await shot('1-one');
    },
  })),
  {
    // Only a film goes on: no reply, nothing heard or watched.
    name: 'recording', state: base(), sessions, size: small,
    async run({ js, wait, waitFor, shot, key }) {
      const film = () => js(`window.mock.line(${JSON.stringify({ type: 'state', recording: [{ name: 'Harbor bookings', to: 'C:\\Films\\booking-guide.mp4', goes_on: true }] })}, window.filmed); 1`);
      const sign = `document.querySelector('.composer-above [aria-label="What Meccha records"]')`;
      await js(`window.__meccha.engine.send('Film how I book'); 1`);
      await waitFor('window.__meccha.idle()');
      await js(`window.filmed = window.__meccha.currentChat().id; 1`);
      await film();
      await waitFor(`!${sign}.classList.contains('hidden')`);
      await js(must('it names window and file', `${sign}.textContent.includes('Recording Harbor bookings') && ${sign}.textContent.includes('booking-guide.mp4')`));
      await wait(300);
      await shot('0-alone');
      // In another chat it is there too, and Esc there is not meant for it.
      await js(`window.__meccha.createChat({ title: 'Another' }); 1`);
      await js(`document.activeElement.blur(); 1`);
      await key('Escape');
      await wait(200);
      await js(must('it goes on and says where', `!${sign}.classList.contains('hidden') && ${sign}.textContent.includes(' · ')`));
      await shot('1-in-another-chat');
      await js(`${sign}.querySelector('button').click(); 1`);
      await waitFor(`${sign}.classList.contains('hidden')`);
      // In its own chat Esc ends it.
      await js(`window.__meccha.openChat(window.filmed); 1`);
      await film();
      await waitFor(`!${sign}.classList.contains('hidden')`);
      await key('Escape');
      await waitFor(`${sign}.classList.contains('hidden')`);
      // The large view of voice mode shows it as well.
      await js(`window.__meccha.runAction('talk.start'); 1`);
      await waitFor(`${text('.talk-state')} === 'Listening'`);
      await film();
      await waitFor(`${text('.talk-stage')}.includes('Recording Harbor bookings')`);
      await wait(300);
      await shot('2-voice');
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
