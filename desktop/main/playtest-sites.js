'use strict';

// The web of the playtest, all of it on this computer: a search, pages to
// read, and the search page that Meccha opens in its own browser. That one has
// a fixed address, so everything secure goes through a small proxy here: it
// leads that address to the page below and turns away every other, and nothing
// of the run ever reaches the real web.

const http = require('node:http');
const https = require('node:https');
const net = require('node:net');
const crypto = require('node:crypto');

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const TAKEN = 'The harbor opens at nine on public holidays and the gate stays closed until then.';
// Too long to be read whole, so that Meccha takes parts of it.
const PAGE = Array.from({ length: 260 }, (_, i) => `<h2>Pier ${i + 1}</h2><p>${i === 180 ? TAKEN : `Boats of pier ${i + 1} are painted in spring. `.repeat(6)}</p>`).join('');
const RESULTS = [['Harbor hours on public holidays', 'hours'], ['The gate of the harbor', 'gate'], ['Holiday timetable of the ferries', 'ferries']];

// ── A certificate, made anew for each run ────────────────────────────────────

const der = (tag, ...parts) => {
  const body = Buffer.concat(parts);
  const size = body.length < 128 ? [body.length] : body.length < 256 ? [0x81, body.length] : [0x82, body.length >> 8, body.length & 255];
  return Buffer.concat([Buffer.from([tag, ...size]), body]);
};
const hex = (text) => Buffer.from(text, 'hex');

function certificate(name) {
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const signed = der(0x30, der(0x06, hex('2a8648ce3d040302'))); // ECDSA with SHA-256
  const who = der(0x30, der(0x31, der(0x30, der(0x06, hex('550403')), der(0x0c, Buffer.from(name)))));
  const day = (days) => der(0x17, Buffer.from(`${new Date(Date.now() + days * 86400e3).toISOString().replace(/\.\d+|[-:T]/g, '').slice(2)}`));
  const spki = publicKey.export({ type: 'spki', format: 'der' });
  const facts = der(0x30, der(0x02, Buffer.from([1])), signed, who, der(0x30, day(-1), day(7)), who, spki);
  const whole = der(0x30, facts, signed, der(0x03, Buffer.from([0]), crypto.sign('sha256', facts, privateKey)));
  return { mark: crypto.createHash('sha256').update(spki).digest('base64'), key: privateKey.export({ type: 'pkcs8', format: 'pem' }), cert: `-----BEGIN CERTIFICATE-----\n${whole.toString('base64').match(/.{1,64}/g).join('\n')}\n-----END CERTIFICATE-----\n` };
}

// ── The sites ────────────────────────────────────────────────────────────────

/** `slow`: ms before anything is answered, so that one can see it being waited for. */
async function startSites({ slow = 900 } = {}) {
  const sent = {}; // path → when its answer went out
  const turnedAway = []; // what was asked of the real web
  let base = '';
  const listen = (server) => new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));
  const plain = http.createServer(async (req, res) => {
    const { pathname } = new URL(req.url, 'http://localhost');
    // The page takes longest: longer than what came before it stays in front.
    await wait(pathname === '/hours' ? slow * 3 : slow);
    sent[pathname] = Date.now();
    if (pathname === '/search') {
      res.setHeader('Content-Type', 'application/json');
      return res.end(JSON.stringify({ results: RESULTS.map(([title, page]) => ({ title, url: `${base}/${page}`, content: `${title}: what is open, and when.` })) }));
    }
    if (pathname === '/closed') {
      res.statusCode = 403;
      return res.end('no');
    }
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    return res.end(`<!doctype html><html><head><title>Harbor hours on public holidays</title></head><body><h1>Harbor hours on public holidays</h1>${PAGE}</body></html>`);
  });
  base = `http://127.0.0.1:${await listen(plain)}`;

  const looks = 'body{font:16px/1.5 system-ui,sans-serif;margin:40px 60px;color:#1c2430}h1{font-size:26px}h2{font-size:19px;margin:26px 0 4px}a{color:#1a56b0}p{margin:0;max-width:60ch}';
  const own = certificate('www.bing.com');
  const secure = https.createServer(own, (req, res) => {
    const words = new URL(req.url, 'https://localhost').searchParams.get('q') || '';
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(`<!doctype html><html><head><title>Playtest search</title><style>${looks}</style></head><body><h1>Playtest search</h1>${RESULTS.map(([title, page]) => `<div><h2><a href="https://harbor.example/${page}">${title}</a></h2><p>${words.replace(/[<&]/g, '')}: what is open on public holidays, and when the gate is.</p></div>`).join('')}</body></html>`);
  });
  const secureAt = await listen(secure);
  const proxy = http.createServer((req, res) => {
    turnedAway.push(req.url);
    res.statusCode = 403;
    res.end();
  });
  const lines = new Set();
  proxy.on('connect', (req, socket) => {
    lines.add(socket);
    socket.on('close', () => lines.delete(socket)).on('error', () => {});
    if (!/^(www\.)?bing\.com:443$/.test(req.url)) {
      turnedAway.push(req.url);
      return socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
    }
    const on = net.connect(secureAt, '127.0.0.1', () => {
      socket.write('HTTP/1.1 200 OK\r\n\r\n');
      on.pipe(socket).pipe(on);
    });
    return on.on('error', () => socket.destroy());
  });
  const proxyUrl = `http://127.0.0.1:${await listen(proxy)}`;
  return {
    base,
    sent,
    turnedAway,
    taken: TAKEN,
    /** For the program: only this proxy leads out, and its browser takes this one certificate. */
    env: { HTTPS_PROXY: proxyUrl, https_proxy: proxyUrl, MECCHA_BROWSER_PROXY: proxyUrl, MECCHA_BROWSER_EXTRA_CHROME_ARGS: `--ignore-certificate-errors-spki-list=${own.mark}` },
    close() {
      for (const server of [plain, secure, proxy]) {
        server.closeAllConnections();
        server.close();
      }
      for (const socket of lines) socket.destroy();
    },
  };
}

module.exports = { startSites };
