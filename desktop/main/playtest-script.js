'use strict';

// What the scripted model of the playtest says. The same words drive the real
// program, the stand-in (scripts/fake-live.js) and the recordings
// (scripts/record-live.js).

const path = require('node:path');

const BEAT = 'node beat.js';
const LONG = Array.from({ length: 400 }, (_, i) => `Line ${i + 1} of a long reply.`).join('\n');

/** What a long reply of a real model looks like: headings, lists, code, a table. */
const STREAM = Array.from({ length: 60 }, (_, i) => `## Part ${i + 1} of the harbor\n\nThe boats lie **two by two** along the pier, and \`tide.js\` says when the water turns; see [the plan](plan.md) for what comes after it.\n\n- one rope for each boat\n- a light at the end of the pier\n\n\`\`\`js\nfunction tide(hour) {\n  const turn = ${i} + hour * 6.2; // hours\n  return turn % 24 > 12 ? 'low' : 'high';\n}\n\`\`\`\n\n| boat | place | rope |\n| --- | --- | --- |\n| red | ${i} | long |\n| blue | ${i + 1} | short |\n`).join('\n');

/** A program that asks for a password, which it does not show, and for a name. */
const SIGN_IN = `const ask = (words, then) => { process.stdout.write(words); let got = ''; const take = (data) => { for (const c of String(data)) { if (c === '\\r' || c === '\\n') { process.stdin.off('data', take); process.stdout.write('\\n'); return then(got); } got += c; if (words !== 'Password: ') process.stdout.write(c); } }; process.stdin.on('data', take); };
process.stdin.setRawMode(true);
ask('Password: ', (word) => ask('Name: ', (name) => { console.log('for ' + name + ': ' + word.length + ' letters'); process.exit(0); }));
`;

/** What the model says to a message, for a session that works in `dir`. */
const scriptFor = (dir) => ({ ask, results, all = '' }) => {
  // The first one: what Meccha adds below may quote earlier messages.
  const said = (name) => ask.slice(ask.indexOf('PLAY: ')).startsWith(`PLAY: ${name}`);
  // `meccha doctor` tries whether the model uses tools at all.
  if (/^Call the ping tool/.test(ask)) return [{ tool: 'ping', input: { value: 7 } }];
  // Spoken words come without the first one (playtest-voice.js).
  if (/what time is it/i.test(ask)) return [{ text: 'It is four o\'clock in the afternoon.' }];
  if (/files did you change/i.test(ask)) return results.length ? [{ text: /harbor/.test(results[0]) ? 'The notes speak of a harbor. I changed nothing.' : 'The notes were not there.' }] : [{ text: 'I look into the notes.' }, { tool: 'Read', input: { file_path: path.join(dir, 'notes.txt') } }];
  if (/tests take/i.test(ask)) return [{ text: 'That depends on how many of them are run at the same time. '.repeat(8) }];
  if (/Read the file word\.txt/.test(ask)) return results.length ? [{ text: `It says ${/harbor-\w+/.exec(results[0])}.` }] : [{ tool: 'Read', input: { file_path: 'word.txt' } }];
  if (/^You are an independent auditor/.test(ask)) return [{ text: 'AUDIT: MET\nVerified: all' }];
  if (said('hello')) return [{ think: 'A greeting. Short is right.' }, { text: 'HELLO-OK. **Bold**, `code` and a list:\n\n- one\n- two' }];
  if (said('long prompt')) return [{ text: `LENGTH-${ask.length}-${ask.trimEnd().endsWith('END') ? 'WHOLE' : 'CUT'}` }];
  if (said('work')) {
    if (!results.length) return [{ text: 'I will read the notes first.' }, { tool: 'Read', input: { file_path: path.join(dir, 'notes.txt') } }];
    if (results.length === 1) return [{ tool: 'Write', input: { file_path: path.join(dir, 'answer.txt'), content: 'forty-two\n' } }];
    // Sent before the turn had begun, the next message is in the same prompt, and is answered with it.
    const too = ask.includes('PLAY: next one') ? ' NEXT-OK' : '';
    return [{ text: /harbor/.test(results[0]) ? `WORK-DONE: the notes speak of a harbor.${too}` : `The notes were not there: ${results[0]}` }];
  }
  if (said('needs a yes')) {
    if (!results.length) return [{ text: 'This needs a folder.' }, { tool: 'Bash', input: { command: 'node make.js made-by-playtest', description: 'Make a folder' } }];
    return [{ text: /said no|not allowed|denied/i.test(results[0]) ? 'WAS-REFUSED' : 'WAS-ALLOWED' }];
  }
  if (said('long and dangerous')) {
    // Answered no; there is no such remote in any case.
    const lines = (word) => Array.from({ length: 40 }, (_, i) => `echo ${word} ${i + 1}`).join('\n');
    if (!results.length) return [{ tool: 'Bash', input: { command: `${lines('before')}\ngit push --force nowhere main\n${lines('after')}`, description: 'Say a lot' } }];
    return [{ text: /said no|not allowed|denied/i.test(results[0]) ? 'WAS-REFUSED' : 'WAS-ALLOWED' }];
  }
  if (said('question')) {
    if (results.length) return [{ text: `CHOSEN: ${(/Red|Blue|The old one/.exec(results[0]) || ['nothing'])[0]}` }];
    return [{ tool: 'AskUserQuestion', input: { questions: [{ header: 'Boat', question: 'Which boat goes first?', multiSelect: false, options: [{ label: 'Red', description: 'The fast one' }, { label: 'Blue', description: 'The big one' }] }] } }];
  }
  if (said('plan')) return results.length ? [{ text: 'PLAN-GOES' }] : [{ tool: 'ExitPlanMode', input: { plan: '# Paint the boats\n\n1. Sand\n2. Paint' } }];
  if (said('steered')) return [{ text: 'STEERED-OK' }];
  if (said('next one')) return [{ text: 'NEXT-OK' }];
  // Three helpers, one with a helper of its own, and a command beside them.
  if (said('crew boats')) {
    const red = all.includes('Count the red ones too');
    if (results.length < 12 && !(red && results.length > 3)) return [{ think: 'Boats are counted from the pier, one after the other.' }, { tool: 'Bash', input: { command: 'node pause.js', description: `Count boat ${results.length + 1}` } }];
    return [{ text: `BOATS-3 ${red ? 'AND-RED' : 'NOBODY-SPOKE'}` }];
  }
  if (said('crew harbor')) return results.length ? [{ text: 'HARBOR-SEEN' }] : [{ tool: 'Agent', input: { description: 'Measure the pier', prompt: 'PLAY: crew pier', subagent_type: 'general-purpose' } }];
  if (said('crew pier')) return results.length < 8 ? [{ tool: 'Bash', input: { command: 'node pause.js', description: 'Lay the rule down' } }] : [{ text: 'PIER-MEASURED' }];
  if (said('crew tide')) return results.length ? [{ text: 'TIDE-OVER' }] : [{ tool: 'Bash', input: { command: BEAT, description: 'Watch the water' } }];
  if (said('crew')) {
    if (!results.length) return [{ tool: 'Bash', input: { command: 'node tide.js', description: 'Print the tide', run_in_background: true } }];
    if (results.length > 1) return [{ text: 'CREW-BACK' }];
    return [['Look at the harbor', 'harbor'], ['Count the boats', 'boats'], ['Watch the tide', 'tide']].map(([description, name]) => ({ tool: 'Agent', input: { description, prompt: `PLAY: crew ${name}`, subagent_type: 'general-purpose' } }));
  }
  if (said('helper')) {
    if (!results.length) return [{ tool: 'Agent', input: { description: 'Count the boats', prompt: 'PLAY: slow HELP', subagent_type: 'general-purpose' } }];
    return [{ text: `HELPER-BACK ${'and so on '.repeat(20)}`, pace: 60 }];
  }
  if (said('background')) return results.length ? [{ text: 'BACKGROUND-ON' }] : [{ tool: 'Bash', input: { command: BEAT, description: 'Beat on', run_in_background: true } }];
  if (said('todos')) return results.length ? [{ text: 'TODOS-OK' }] : [{ tool: 'TodoWrite', input: { todos: [{ content: 'Sand the boats', status: 'in_progress', activeForm: 'Sanding the boats' }, { content: 'Paint them', status: 'pending', activeForm: 'Painting them' }] } }];
  if (said('password')) {
    // A program that asks for a password and a name: the person types both.
    if (!results.length) return [{ tool: 'Terminal', input: { action: 'start', command: 'node sign-in.js', wait_for: 'Password', wait_seconds: 20 } }];
    if (results.length === 1) return [{ tool: 'Terminal', input: { action: 'handover', id: (/terminal session (\S+)/.exec(results[0]) || [])[1] } }];
    return [{ text: `SIGNED-IN: ${(/for (.*)/.exec(results[1]) || ['', 'nobody'])[1].trim()}` }];
  }
  if (said('polish')) return [{ text: `POLISH-OK: ${/PLAY: polish\w* \w+/.exec(ask)[0]}` }];
  if (said('two helpers')) {
    // Each asks on its own, at the same time.
    if (results.length) return [{ text: 'BOTH-BACK' }];
    return ['one', 'two'].map((name) => ({ tool: 'Agent', input: { description: `Helper ${name}`, prompt: `PLAY: folder ${name}`, subagent_type: 'general-purpose' } }));
  }
  if (said('folder')) {
    const [, name] = /PLAY: folder (\w+)/.exec(ask);
    return results.length ? [{ text: `FOLDER-${name}` }] : [{ tool: 'Bash', input: { command: `node make.js of-${name}`, description: `Make a folder for ${name}` } }];
  }
  // A program that is not there: nothing on this computer is heard.
  if (said('film')) return results.length ? [{ text: `FILM: ${results[0].slice(0, 300)}` }] : [{ tool: 'Record', input: { do: 'begin', of: 'Meccha', to: 'walk.mp4', goes_on: true } }];
  if (said('listen')) return results.length ? [{ text: `LISTEN-${/^(Error|User denied)/.test(results[0]) ? results[0] : 'ON'}` }] : [{ tool: 'Computer', input: { action: 'listen', program: 'Playtest Radio', on: true } }];
  if (said('sending')) {
    const sends = [{ place: 'Mail', recipient: 'Anna', what: 'the weekly report' }];
    if (!results.length) return [{ tool: 'GoalUpdate', input: { goal: 'Send the weekly report', criteria: [{ text: 'Anna has it', status: 'in_progress' }], next: ['Write it'], sends } }];
    return [{ text: `SENDING-START ${'and on it goes '.repeat(200)}`, pace: 40 }];
  }
  if (said('mission')) {
    const criteria = (status) => [{ text: 'answer.txt holds the answer', status, ...(status === 'done' ? { proof: [{ file: 'answer.txt', quote: 'forty-two' }] } : {}) }];
    if (!results.length) return [{ text: 'First what done means.' }, { tool: 'GoalUpdate', input: { goal: 'Write the answer down', criteria: criteria('in_progress'), next: ['Write answer.txt'] } }];
    if (results.length === 1) return [{ tool: 'Write', input: { file_path: path.join(dir, 'answer.txt'), content: 'forty-two\n' }, wait: 1500 }];
    if (results.length === 2) return [{ tool: 'GoalUpdate', input: { criteria: criteria('done'), status: 'done' }, wait: 1500 }];
    return [{ text: 'MISSION-DONE' }];
  }
  if (said('web')) {
    const [base] = /http:\/\/127\.0\.0\.1:\d+/.exec(ask);
    return [
      [{ tool: 'WebSearch', input: { query: 'harbor hours public holidays' } }],
      [{ tool: 'WebFetch', input: { url: `${base}/closed`, prompt: 'when the harbor opens' } }],
      [{ tool: 'WebFetch', input: { url: `${base}/hours`, prompt: 'when the harbor opens on public holidays' } }],
    ][results.length] || [{ text: `WEB-DONE: ${results.at(-1).includes('opens at nine') ? 'at nine' : results.at(-1).slice(0, 600)}` }];
  }
  if (said('look it up')) return results.length ? [{ text: `LOOKED-UP: ${(results[0].match(/harbor\.example/g) || []).length} places` }] : [{ tool: 'WebSearch', input: { query: 'gate of the harbor on public holidays' } }];
  if (said('files')) {
    if (!results.length) return [{ tool: 'Write', input: { file_path: 'docs/STATE.md', content: '# How it stands\n\nThe tide is *in*.\n' } }, { tool: 'Bash', input: { command: 'node film.js', description: 'Make the film' } }];
    return [{ text: 'FILES-MADE: all of it is in docs/STATE.md, the film is `out/clip.webm`, the rest lies in `out/`. There is no docs/NEVER.md.' }];
  }
  if (said('pictures')) return results.length < 2 ? [{ tool: 'Read', input: { file_path: path.join(dir, ['sea.png', 'shore.png'][results.length]) } }] : [{ text: 'PICTURES-SEEN' }];
  if (said('slow')) return [{ text: `${/slow (\w+)/.exec(ask)[1]}-START ${'and on it goes '.repeat(30)}${/slow (\w+)/.exec(ask)[1]}-END`, pace: 40 }];
  if (said('stream')) return [{ text: STREAM, pace: 12 }];
  if (said('endless')) return results.length ? [{ text: LONG, pace: 60 }] : [{ text: 'STOP-ME: starting a command that runs for a minute.' }, { tool: 'Bash', input: { command: BEAT } }];
  if (said('after the stop')) return [{ text: 'AFTER-STOP-OK' }];
  if (said('hangs')) return [{ text: 'HANGS-START' }, { wait: 9000 }, { text: 'HANGS-END' }];
  if (said('checked')) return [{ text: 'CHECKED-ANSWER: the page is ready.', check: 60000 }];
  if (said('no key')) return [{ status: 401, body: '{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}' }];
  return null;
};

module.exports = { scriptFor, SIGN_IN };
