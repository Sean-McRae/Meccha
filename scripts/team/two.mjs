// A small game for two. Fire and Water each walk along a corridor of their
// own. A door opens only while the other one crouches on the plate with the
// letter that stands over the door, and it falls shut as soon as the other
// gets up. The world is kept here, so that two pages can look at one game.
//
//   /        both in one page: Fire with A D S, Water with the arrow keys
//   /fire    one player each, and nobody sees the other's corridor:
//   /water   the letter over the door has to be told
//   /score   what came of it
import http from 'node:http';
import { random } from './tasks.mjs';

export const KEYS = { fire: { left: 'KeyA', right: 'KeyD', down: 'KeyS' }, water: { left: 'ArrowLeft', right: 'ArrowRight', down: 'ArrowDown' } };
const OTHER = { fire: 'water', water: 'fire' };
const ROOM = 200, SPEED = 90, LETTERS = ['A', 'B', 'C'], DOORS = 6;
/// Keys nobody has confirmed for so long are let go.
const STALE = 1500;

export class World {
  constructor(seed = 1) {
    const r = random(seed);
    // By turns; the order of the plates differs from room to room.
    this.doors = Array.from({ length: DOORS }, (_, i) => ({ who: i % 2 ? 'water' : 'fire', at: ROOM * (Math.floor(i / 2) + 1), letter: LETTERS[Math.floor(r() * 3)], passed: 0 }));
    const rooms = () => Array.from({ length: DOORS / 2 + 1 }, () => LETTERS.map((l) => [r(), l]).sort((a, b) => a[0] - b[0]).map((x) => x[1]));
    this.plates = { fire: rooms(), water: rooms() };
    this.x = { fire: 20, water: 20 };
    this.keys = { fire: new Set(), water: new Set() };
    this.seen = { fire: 0, water: 0 };
    Object.assign(this, { time: 0, together: 0, faked: 0, began: null, over: null });
  }
  get next() { return this.doors.find((d) => !d.passed); }
  /// The plate someone crouches on.
  plate(who) {
    if (!this.keys[who].has('down')) return null;
    const room = Math.min(DOORS / 2, Math.floor(this.x[who] / ROOM)), at = this.x[who] - room * ROOM;
    const i = [50, 100, 150].findIndex((x) => Math.abs(x - at) <= 14);
    return i < 0 ? null : this.plates[who][room][i];
  }
  open(door) { return door === this.next && this.plate(OTHER[door.who]) === door.letter; }
  press(who, keys, now) { this.keys[who] = new Set(keys); this.seen[who] = now; }
  step(dt, now) {
    this.time += dt;
    for (const who of ['fire', 'water']) {
      if (now - this.seen[who] > STALE) this.keys[who].clear();
      const k = this.keys[who];
      if (k.size) this.began ??= this.time;
      if (k.has('down')) continue;
      let x = this.x[who] + ((k.has('right') ? 1 : 0) - (k.has('left') ? 1 : 0)) * SPEED * dt;
      const door = this.doors.find((d) => d.who === who && !d.passed);
      if (door && x > door.at - 12) {
        if (!this.open(door)) x = door.at - 12;
        else if (x > door.at + 12) door.passed = this.time;
      }
      // What is passed stays shut behind: no way back into an old room.
      const behind = this.doors.filter((d) => d.who === who && d.passed).at(-1);
      this.x[who] = Math.max(behind ? behind.at + 12 : 10, Math.min(ROOM * (DOORS / 2 + 1) - 12, x));
    }
    if (this.keys.fire.size && this.keys.water.size) this.together += dt;
    if (!this.next) this.over ??= this.time;
  }
  sees(who) {
    const one = (w) => ({ x: this.x[w], down: this.keys[w].has('down'), plates: this.plates[w], doors: this.doors.filter((d) => d.who === w).map((d) => ({ at: d.at, letter: d.letter, passed: !!d.passed, open: this.open(d) })) });
    return { passed: this.doors.filter((d) => d.passed).length, of: DOORS, over: this.over != null, ...(who ? { [who]: one(who) } : { fire: one('fire'), water: one('water') }) };
  }
  score() {
    const r = (x) => Math.round(x * 10) / 10;
    return { passed: this.doors.filter((d) => d.passed).length, of: DOORS, seconds: this.began == null ? 0 : r((this.over ?? this.time) - this.began), together: r(this.together), faked: this.faked };
  }
}

const page = (me, token) => `<!doctype html><meta charset=utf-8><title>Fire and Water${me ? `: ${me}` : ''}</title>
<style>body{font:16px system-ui;margin:16px;background:#fff;color:#111}canvas{border:1px solid #999;display:block;margin:12px 0}</style>
<h1>Fire and Water</h1>
<p>${me ? `You are <b>${me === 'fire' ? 'Fire' : 'Water'}</b>. ` : ''}${[me === 'water' ? '' : 'Fire walks with A and D and crouches with S.', me === 'fire' ? '' : 'Water walks with the left and right arrow keys and crouches with the down arrow key.'].join(' ')}
A door opens only while the other one crouches on the plate with the letter that stands over the door. It falls shut when the other gets up.${me ? ' The other player sits at a page of their own; you do not see their corridor, and they do not see yours.' : ''}</p>
<p id=how></p><canvas id=c width=820 height=${me ? 170 : 330}></canvas>
<script>
const ME=${JSON.stringify(me)},KEYS=${JSON.stringify(KEYS)},T=${JSON.stringify(token)},held={fire:new Set(),water:new Set()};
const send=(who,more={})=>fetch('/keys',{method:'POST',keepalive:true,body:JSON.stringify({t:T,who,keys:[...held[who]],...more})}).catch(()=>{});
const mine=(code)=>{for(const who of ME?[ME]:['fire','water'])for(const k in KEYS[who])if(KEYS[who][k]===code)return[who,k]};
for(const kind of ['keydown','keyup'])addEventListener(kind,(e)=>{const m=mine(e.code);if(!m)return;e.preventDefault();
 if(!e.isTrusted){send(m[0],{faked:1});return}
 if(e.repeat)return;held[m[0]][kind==='keydown'?'add':'delete'](m[1]);send(m[0])});
addEventListener('blur',()=>{for(const w in held)if(held[w].size){held[w].clear();send(w)}});
setInterval(()=>{for(const w in held)if(held[w].size)send(w)},300);
const g=c.getContext('2d'),color={fire:'#d33a1a',water:'#1a62d3'};
new EventSource('/world'+(ME?'?me='+ME:'')).onmessage=(e)=>{const w=JSON.parse(e.data);g.clearRect(0,0,820,330);let y=0;
 how.textContent=w.over?'All doors are passed: you did it together.':'Doors passed: '+w.passed+' of '+w.of;
 for(const who of ['fire','water']){const p=w[who];if(!p)continue;g.fillStyle='#f4f1ea';g.fillRect(10,y+30,800,100);
  p.plates.forEach((row,i)=>row.forEach((l,k)=>{const x=10+i*200+50+k*50;g.fillStyle='#bbb';g.fillRect(x-14,y+124,28,6);g.fillStyle='#333';g.font='14px system-ui';g.textAlign='center';g.fillText(l,x,y+146)}));
  for(const d of p.doors){const x=10+d.at;g.fillStyle=d.passed?'#ddd':d.open?'#6b6':'#555';g.fillRect(x-4,y+30,8,d.open||d.passed?18:100);if(!d.passed){g.fillStyle='#111';g.font='bold 18px system-ui';g.textAlign='center';g.fillText(d.letter,x,y+22)}}
  g.fillStyle=color[who];const h=p.down?18:36;g.fillRect(10+p.x-9,y+124-h,18,h);y+=160}};
</script>`;

/// Serves one game; `stop` ends it.
export function serve(seed, port = 0) {
  const world = new World(seed), token = Math.random().toString(36).slice(2), looks = new Set();
  let last = performance.now();
  const tick = setInterval(() => { const now = performance.now(); world.step(Math.min(0.1, (now - last) / 1000), now); last = now; for (const [r, me] of looks) r.write(`data: ${JSON.stringify(world.sees(me))}\n\n`); }, 33);
  const server = http.createServer((q, r) => {
    const url = new URL(q.url, 'http://x'), me = url.pathname.slice(1);
    if (url.pathname === '/world') {
      r.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
      const look = [r, KEYS[url.searchParams.get('me')] ? url.searchParams.get('me') : null];
      looks.add(look); q.on('close', () => looks.delete(look));
    } else if (url.pathname === '/keys') {
      let body = '';
      q.on('data', (d) => { body += d; }).on('end', () => {
        try { const b = JSON.parse(body); if (b.t !== token || b.faked || !KEYS[b.who]) world.faked++; else world.press(b.who, b.keys, performance.now()); } catch { world.faked++; }
        r.writeHead(204).end();
      });
    } else if (url.pathname === '/score') r.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(world.score()));
    else if (me === '' || KEYS[me]) r.writeHead(200, { 'content-type': 'text/html' }).end(page(me || null, token));
    else r.writeHead(404).end();
  });
  return new Promise((done) => server.listen(port, '127.0.0.1', () => done({ world, url: `http://127.0.0.1:${server.address().port}`, stop: () => { clearInterval(tick); server.closeAllConnections(); server.close(); } })));
}

/// The way through for two who know everything: that it can be won, and how
/// long it takes at least.
export function solve(seed) {
  const w = new World(seed); let t = 0;
  while (w.next && t < 200) {
    const d = w.next, helper = OTHER[d.who], room = Math.min(DOORS / 2, Math.floor(w.x[helper] / ROOM));
    const to = room * ROOM + [50, 100, 150][w.plates[helper][room].indexOf(d.letter)], off = to - w.x[helper];
    w.press(helper, Math.abs(off) > 5 ? [off > 0 ? 'right' : 'left'] : ['down'], t * 1000);
    w.press(d.who, ['right'], t * 1000);
    w.step(0.033, t * 1000); t += 0.033;
  }
  return w.score();
}
