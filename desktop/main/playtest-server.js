'use strict';

// A model server for the playtest: speaks both streaming protocols on
// 127.0.0.1 and answers from a script, so the real CLI runs from end to end
// without a model. The shape follows src/mock_server.rs.

const http = require('node:http');

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** What is said aloud in the voice part: without a first word of its own (playtest-voice.js). */
const SPOKEN = /^\s*(what time is it|which files did you change|how long will the tests take)/i;

/** What the person asked last, and what the tools answered since. */
function readRequest(body) {
  const messages = Array.isArray(body.messages) ? body.messages : [];
  let ask = '';
  let results = [];
  for (const m of messages) {
    const parts = Array.isArray(m.content) ? m.content : [{ type: 'text', text: String(m.content || '') }];
    if (m.role === 'tool') results.push(parts.map((p) => p.text || '').join('\n'));
    if (m.role !== 'user') continue;
    for (const part of parts) {
      if (part.type === 'tool_result') {
        results.push(typeof part.content === 'string' ? part.content : (part.content || []).map((p) => p.text || '').join('\n'));
      } else if (part.type === 'text' && (SPOKEN.test(part.text || '') || /^\s*(-+\s*|<steer>\s*)?PLAY:|^\s*I allow th(is|ese):|^\s*Read the file word\.txt|^Call the ping tool|^You are an independent auditor/.test(part.text || ''))) {
        // At the start only: the CLI quotes earlier messages in its context.
        ask = part.text;
        results = [];
      }
    }
  }
  return { ask, results, model: body.model, system: [body.system].flat().map((s) => (s && s.text) || s || '').join(' ').slice(0, 90), tools: (body.tools || []).length, all: JSON.stringify(messages), whole: JSON.stringify(body) };
}

// Stands where the message will while the person types: the CLI has their own
// server read the start of the next request ahead (src/agent/warming.rs).
const READ_AHEAD = '(The person is still typing.)';

// What the CLI asks a model on the side before a reply, without tools
// (src/scope.rs and the look-up decision): answered so that nothing follows.
function sideAnswer({ whole }) {
  if (whole.includes('You only sort it')) return '{"tries":false,"targets":[],"whose":"unsaid","words":""}';
  if (whole.includes('looked up on the web')) return '{"personal":false,"own":[],"hard":false,"look":[],"made":"","time":{"said":"","minutes":0}}';
  // Polish: this wording is clear already.
  if (whole.includes('You translate a message into a clear')) return /<message>\\nPLAY: polish this/.test(whole) ? 'PLAY: polished words' : 'unchanged';
  return '{"ready":[],"supplies":[],"methods":[]}';
}

/** `answer(request)` gives steps: { text }, { think }, { tool, input }, { wait }, { status, body } or { hang }. */
async function startModelServer(answer) {
  const requests = [];
  const readAhead = []; // what is read while the person still types
  const keys = []; // what each call signed in with, '' for nothing
  let calls = 0;
  const server = http.createServer(async (req, res) => {
    keys.push(req.headers['x-api-key'] || req.headers.authorization || '');
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const url = new URL(req.url, 'http://localhost');
    // Under /plain it has no list of models, under /broken it answers nothing at all.
    const bare = /^\/(plain|broken)\//.exec(url.pathname);
    if (!bare && req.method === 'GET' && url.pathname.endsWith('/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ data: [{ id: 'play-large', type: 'model' }, { id: 'play-small', type: 'model' }] }));
      return;
    }
    if (req.method === 'POST' && url.pathname === '/play') {
      // scripts/fake-live.js: the steps themselves, no protocol.
      const whole = Buffer.concat(chunks).toString('utf8');
      const now = Date.now();
      const request = { whole, tools: 1, at: now, wrote: now, ...JSON.parse(whole) };
      requests.push(request);
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(answer(request) || [{ text: 'Nothing is written for this.' }]));
      return;
    }
    const openai = url.pathname.endsWith('/chat/completions');
    if ((bare && bare[1] === 'broken') || req.method !== 'POST' || !(openai || url.pathname.endsWith('/messages'))) {
      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end('{"error":{"message":"not found"}}');
      return;
    }
    let body = {};
    try {
      body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    } catch {}
    const request = readRequest(body);
    request.at = Date.now();
    const ahead = request.whole.includes(READ_AHEAD);
    if (ahead) readAhead.push(request);
    else requests.push(request);
    const steps = ahead ? [{ text: '.', pace: 0 }] : request.tools ? answer(request) || [{ text: 'Nothing is written for this.' }] : [{ text: sideAnswer(request), pace: 0 }];
    const refusal = steps.find((s) => s.status);
    if (refusal) {
      res.writeHead(refusal.status, { 'Content-Type': 'application/json' });
      res.end(refusal.body || '{}');
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
    let gone = false;
    res.on('close', () => { gone = true; });
    const send = (event) => {
      if (!gone) res.write(openai ? `data: ${JSON.stringify(event)}\n\n` : `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    };
    const chunk = (delta, finish = null) => send({ id: 'play', object: 'chat.completion.chunk', model: body.model, choices: [{ index: 0, delta, finish_reason: finish }] });
    if (openai) chunk({ role: 'assistant', content: '' });
    else send({ type: 'message_start', message: { id: `msg_${requests.length}`, role: 'assistant', model: body.model, content: [], usage: { input_tokens: 1200, output_tokens: 1 } } });
    let index = 0;
    let tools = 0;
    for (const step of steps) {
      if (gone) return;
      if (step.wait) await wait(step.wait);
      if (step.text || step.think) {
        const kind = step.think ? 'thinking' : 'text';
        if (!openai) send({ type: 'content_block_start', index, content_block: { type: kind, [kind]: '' } });
        for (const piece of (step.text || step.think).match(/[\s\S]{1,12}/g)) {
          if (gone) return;
          if (step.text && !request.wrote) request.wrote = Date.now();
          if (openai) chunk({ [step.think ? 'reasoning_content' : 'content']: piece });
          else send({ type: 'content_block_delta', index, delta: { type: `${kind}_delta`, [kind]: piece } });
          if (step.pace !== 0) await wait(step.pace || 8);
        }
        if (!openai) send({ type: 'content_block_stop', index });
        index += 1;
      }
      if (step.tool) {
        calls += 1;
        const input = JSON.stringify(step.input || {});
        if (openai) chunk({ tool_calls: [{ index: tools, id: `call_${calls}`, type: 'function', function: { name: step.tool, arguments: input } }] });
        else {
          send({ type: 'content_block_start', index, content_block: { type: 'tool_use', id: `toolu_play_${calls}`, name: step.tool, input: {} } });
          send({ type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json: input } });
          send({ type: 'content_block_stop', index });
        }
        index += 1;
        tools += 1;
      }
    }
    if (openai) {
      chunk({}, tools ? 'tool_calls' : 'stop');
      if (!gone) res.write('data: [DONE]\n\n');
    } else {
      send({ type: 'message_delta', delta: { stop_reason: tools ? 'tool_use' : 'end_turn' }, usage: { output_tokens: 40 } });
      send({ type: 'message_stop' });
    }
    request.ended = Date.now();
    res.end();
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    requests,
    readAhead,
    keys,
    close: () => {
      server.closeAllConnections();
      server.close();
    },
  };
}

module.exports = { startModelServer, readRequest };
