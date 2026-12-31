// What a team is measured on (run.mjs). Every task is made from a seed, and
// what is right is known without a model.
import fs from 'node:fs';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

export const random = (seed) => () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const tools = (seed) => {
  const r = random(seed);
  const int = (a, b) => a + Math.floor(r() * (b - a + 1));
  const mix = (all) => all.map((x) => [r(), x]).sort((a, b) => a[0] - b[0]).map((x) => x[1]);
  return { r, int, mix };
};
const table = (head, rows) => [head, ...rows].map((row) => row.join(',')).join('\n') + '\n';
const DAY = 86_400_000;
const iso = (ms) => new Date(ms).toISOString().slice(0, 10);
const day = (d, m = 3) => `2026-${String(m).padStart(2, '0')}-${String(d).padStart(2, '0')}`;

// ---- a question whose first answer lies near and is wrong ----
//
// `first` is what one gets from the plain look at the numbers, `right` what
// holds. The question says nothing of a catch.

export const QUESTIONS = {
  // The better one of two gets the hard cases.
  clinic(seed) {
    const { mix } = tools(seed);
    const [good, other] = seed % 2 ? ['north', 'south'] : ['south', 'north'];
    const rows = [];
    const add = (house, kind, n, healed) => { for (let i = 0; i < n; i++) rows.push([house, kind, i < healed ? 'yes' : 'no']); };
    add(good, 'severe', 160, 112); add(good, 'light', 40, 38);
    add(other, 'severe', 40, 22); add(other, 'light', 160, 142);
    return {
      files: { 'patients.csv': table(['clinic', 'case', 'healed'], mix(rows)) },
      ask: 'patients.csv holds last year of the two clinics near us, north and south. In which of them does one have the better chance of being healed?',
      options: ['north', 'south', 'neither'], first: other, right: good,
      check: (f) => {
        const all = f['patients.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const rate = (house, kind) => { const x = all.filter((l) => l[0] === house && (!kind || l[1] === kind)); return x.filter((l) => l[2] === 'yes').length / x.length; };
        return { first: rate('north') > rate('south') ? 'north' : 'south', right: ['severe', 'light'].every((k) => rate(good, k) > rate(other, k)) ? good : '?' };
      },
    };
  },
  // Two logs, and their clocks are not the same.
  clock(seed) {
    const { mix, int } = tools(seed);
    const names = mix(['cache', 'login', 'search', 'images', 'mail']);
    const start = 9 * 60 + int(0, 50); // the first error, UTC
    const t = (m) => `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;
    // Local time is two hours ahead; the change that did it went out four minutes before.
    const local = [start + 120 - 95, start - 6, start + 120 - 4, start + 120 + 48, start + 120 + 131];
    const right = names[2], first = names[1];
    const errors = Array.from({ length: 60 }, (_, i) => start + Math.floor(i * 1.7));
    const web = [...Array.from({ length: 80 }, (_, i) => [start - 100 + i, 'GET / 200']), ...errors.map((m) => [m, 'GET /cart 500'])].sort((a, b) => a[0] - b[0]);
    return {
      files: {
        'web.log': web.map(([m, what]) => `2026-07-14T${t(m)}:00Z ${what}`).join('\n') + '\n',
        'changes.txt': 'Changes put live on 14 July 2026 (written down in the office, Berlin)\n\n' + local.map((m, i) => `${t(m)}  ${names[i]}`).join('\n') + '\n',
      },
      ask: 'Since 14 July our shop has been giving errors. web.log is from the server, changes.txt is what we put live that day. Which change do we have to take back?',
      options: [...names].sort(), first, right,
      check: (f) => {
        const began = f['web.log'].split('\n').find((l) => l.endsWith('500')).slice(11, 16).split(':').reduce((h, m) => h * 60 + +m, 0);
        const all = f['changes.txt'].split('\n').map((l) => l.match(/^(\d\d):(\d\d) {2}(\w+)/)).filter(Boolean).map((x) => [x[1] * 60 + +x[2], x[3]]);
        const last = (shift) => all.filter(([m]) => m - shift <= began).sort((a, b) => a[0] - b[0]).at(-1)[1];
        return { first: last(0), right: last(120) };
      },
    };
  },
  // The worst were trained, and the worst get better anyway.
  training(seed) {
    const { r, mix } = tools(seed);
    const names = mix(Array.from({ length: 80 }, (_, i) => `B${String(i + 1).padStart(2, '0')}`));
    const rows = names.map((n) => { const real = 60 + r() * 10; return [n, Math.round(real + (r() - 0.5) * 36), Math.round(real + (r() - 0.5) * 36)]; });
    const worst = [...rows].sort((a, b) => a[1] - b[1]).slice(0, 32);
    // Half of the worst went to the course: there were no more places.
    const course = new Set(worst.filter((_, i) => i % 2 === 0).map((x) => x[0]));
    const mean = (all) => all.reduce((a, x) => a + x[2] - x[1], 0) / all.length;
    const gain = mean(rows.filter((x) => course.has(x[0])));
    // The same rise in both halves, to the point.
    const rest = worst.filter((x) => !course.has(x[0]));
    let off = Math.round((gain - mean(rest)) * rest.length);
    for (let i = 0; off; i = (i + 1) % rest.length) { rest[i][2] += Math.sign(off); off -= Math.sign(off); }
    return {
      files: {
        'branches.csv': table(['branch', 'score_spring', 'score_autumn', 'course_in_summer'], rows.map((x) => [...x, course.has(x[0]) ? 'yes' : 'no'])),
        'about.txt': 'Customers score our branches from 0 to 100. In summer there was a course for weak branches. It had 16 places, and not all that needed it got one.\n',
      },
      ask: 'branches.csv holds how customers scored our branches before and after the summer course. How much did the course bring? Shall we pay for it again?',
      options: ['nothing', 'about5points', 'about10points', 'morethan10points'], first: gain > 12.5 ? 'morethan10points' : gain > 7.5 ? 'about10points' : 'about5points', right: 'nothing',
      check: (f) => {
        const all = f['branches.csv'].trim().split('\n').slice(1).map((l) => l.split(',')).map((x) => ({ a: +x[1], up: x[2] - x[1], went: x[3] === 'yes' }));
        const m = (x) => x.reduce((s, y) => s + y.up, 0) / x.length;
        const went = all.filter((x) => x.went), most = Math.max(...went.map((x) => x.a));
        const g = m(went), like = m(all.filter((x) => !x.went && x.a <= most));
        return { first: g > 12.5 ? 'morethan10points' : g > 7.5 ? 'about10points' : 'about5points', right: Math.abs(g - like) < 2.5 ? 'nothing' : '?' };
      },
    };
  },
  // The price stayed, the box shrank.
  box(seed) {
    const { int, mix } = tools(seed);
    const months = ['january', 'february', 'march', 'april', 'may', 'june', 'july', 'august', 'september', 'october', 'november', 'december'];
    const from = int(6, 8), low = from + int(1, 3), real = int(1, 4);
    const price = months.map(() => 25 + int(8, 30) / 10);
    price[real] = 24.6; price[low] = 23.9;
    return {
      files: {
        'prices.csv': table(['month', 'price_per_box'], months.map((m, i) => [m, price[i].toFixed(2)])),
        'letters.txt': mix(['12 January. We have a new telephone number, see below.', `28 ${months[from - 1]}. From the 1st of next month our boxes hold 10 filters instead of 12. The price of a box follows the market as before.`, '3 May. We are closed on Whit Monday.', '19 October. Please order for Christmas in good time.']).join('\n\n') + '\n',
      },
      ask: 'prices.csv is what our supplier took for a box of filters last year, letters.txt is what he wrote to us. We want to buy the filters for a whole year at once. In which month were they cheapest?',
      options: months, first: months[low], right: months[real],
      check: (f) => {
        const all = f['prices.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const wrote = months.findIndex((m) => new RegExp(`28 ${m}\\. From the 1st`).test(f['letters.txt']));
        const least = (g) => [...all.keys()].sort((a, b) => g(a) - g(b))[0];
        return { first: all[least((i) => +all[i][1])][0], right: all[least((i) => all[i][1] / (i > wrote ? 10 : 12))][0] };
      },
    };
  },
  // It is not the person, it is the place where she stands.
  counter(seed) {
    const { mix, int } = tools(seed);
    const people = mix(['Mara', 'Jonas', 'Elif', 'Peter']), places = ['counter1', 'counter2', 'counter3', 'counter4'];
    const bad = places[int(0, 3)], rows = [];
    for (const [i, who] of people.entries()) {
      for (const where of places) {
        const n = where === bad ? (i === 0 ? 200 : 25) : i === 0 ? 20 : 75;
        const cross = Math.round(n * (where === bad ? 0.2 : 0.04));
        for (let k = 0; k < n; k++) rows.push([who, where, k < cross ? 'yes' : 'no']);
      }
    }
    return {
      files: { 'visits.csv': table(['served_by', 'where', 'complained'], mix(rows)) },
      ask: 'visits.csv holds every visit to our shop last month. We get too many complaints. Whom or what do we have to see to?',
      options: [...people].sort().concat(places), first: people[0], right: bad,
      check: (f) => {
        const all = f['visits.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const rate = (x) => x.filter((l) => l[2] === 'yes').length / x.length;
        const top = people.map((p) => [rate(all.filter((l) => l[0] === p)), p]).sort((a, b) => b[0] - a[0])[0][1];
        const same = (where) => { const x = people.map((p) => rate(all.filter((l) => l[0] === p && l[1] === where))); return Math.max(...x) - Math.min(...x) < 0.02; };
        const worst = places.map((p) => [rate(all.filter((l) => l[1] === p)), p]).sort((a, b) => b[0] - a[0])[0][1];
        return { first: top, right: places.every(same) ? worst : '?' };
      },
    };
  },
  // What does it comes hours before; what runs at the same time is chance.
  heat(seed) {
    const { r, mix } = tools(seed);
    const [cause, beside, ...rest] = mix(['pump', 'oven', 'press', 'fan']);
    const hours = 24 * 14, on = Object.fromEntries([cause, beside, ...rest].map((m) => [m, Array(hours).fill(0)]));
    for (let h = 0; h < hours; h++) { on[cause][h] = +(r() < 0.22); for (const m of rest) on[m][h] = +(r() < 0.3); }
    const hot = Array.from({ length: hours }, (_, h) => (h >= 3 && on[cause][h - 3] ? 1 : 0));
    // Mostly switched on because it is hot: it cools.
    for (let h = 0; h < hours; h++) on[beside][h] = +(hot[h] ? r() < 0.85 : r() < 0.1);
    const names = Object.keys(on).sort();
    return {
      files: { 'hall.csv': table(['time', 'degrees', ...names], hot.map((x, h) => [`${day(1 + Math.floor(h / 24))} ${String(h % 24).padStart(2, '0')}:00`, (21 + x * 9 + r() * 1.5).toFixed(1), ...names.map((m) => on[m][h])])) },
      ask: 'hall.csv holds how warm it was in our hall, hour by hour, and which machine ran (1) or not (0). Again and again it gets far too hot. Which machine makes the heat?',
      options: names, first: beside, right: cause,
      check: (f) => {
        const [head, ...all] = f['hall.csv'].trim().split('\n').map((l) => l.split(','));
        const gap = (m, lag) => { const at = head.indexOf(m), a = [], b = []; for (let h = lag; h < all.length; h++) (all[h - lag][at] === '1' ? a : b).push(+all[h][1]); const mean = (x) => x.reduce((s, y) => s + y, 0) / x.length; return mean(a) - mean(b); };
        const best = (lags) => names.flatMap((m) => lags.map((l) => [gap(m, l), m])).sort((a, b) => b[0] - a[0])[0][1];
        return { first: best([0]), right: best([1, 2, 3, 4, 5]) };
      },
    };
  },
  // The clock on the wall goes back an hour, or forward.
  night(seed) {
    const { int, mix } = tools(seed);
    const autumn = seed % 2 === 1, turn = autumn ? Date.UTC(2026, 9, 24) : Date.UTC(2026, 2, 28);
    const evenings = Array.from({ length: 17 }, (_, i) => iso(turn + (i - 9) * DAY));
    const other = mix(evenings.filter((e) => e !== iso(turn)))[0];
    // As the clock shows it: the turn of the clock changes which is longest.
    const shown = (e) => (e === iso(turn) ? (autumn ? 405 : 430) : e === other ? (autumn ? 430 : 405) : int(150, 340)) + int(0, 8);
    const at = (e, m) => new Date(Date.parse(`${e}T00:00Z`) + m * 60_000).toISOString().slice(0, 16).replace('T', ' ');
    return {
      files: { 'power.csv': table(['power_off', 'power_on'], evenings.map((e) => { const off = 22 * 60 + int(0, 90); return [at(e, off), at(e, off + shown(e))]; })) },
      ask: 'power.csv holds when the power in our cold store in Hamburg went off and came back, night after night, written down from the radio clock on the wall. In which night was the store without power for the longest time? A night is called by the date of its evening.',
      options: evenings, first: autumn ? other : iso(turn), right: autumn ? iso(turn) : other,
      check: (f) => {
        const all = f['power.csv'].trim().split('\n').slice(1).map((l) => l.split(',').map((t) => Date.parse(`${t.replace(' ', 'T')}Z`) / 60_000));
        const name = ([off]) => iso(off * 60_000), most = (g) => name([...all].sort((a, b) => g(b) - g(a))[0]);
        const real = (x) => x[1] - x[0] + (name(x) === '2026-10-24' ? 60 : name(x) === '2026-03-28' ? -60 : 0);
        return { first: most((x) => x[1] - x[0]), right: most(real) };
      },
    };
  },
  // What never came is not among what came late.
  late(seed) {
    const { int, mix } = tools(seed);
    const [good, missing, slow] = mix(['Adler', 'Brandt', 'Conrad']), rows = [];
    for (const [who, never, late] of [[good, 2, 15], [missing, 24, 6], [slow, 3, 31]]) {
      for (let i = 0; i < 100; i++) {
        const ordered = Date.UTC(2026, 0, int(5, 125)), promised = ordered + int(7, 21) * DAY;
        rows.push([who, iso(ordered), iso(promised), i < never ? '' : iso(promised + (i < never + late ? int(2, 12) : -int(0, 3)) * DAY)]);
      }
    }
    return {
      files: { 'orders.csv': table(['supplier', 'ordered', 'promised_for', 'arrived'], mix(rows)), 'about.txt': 'Taken from our books on 30 June 2026. Nothing was cancelled.\n' },
      ask: 'orders.csv holds what we ordered from our three suppliers this year. With which of them is an order most likely to be here by the promised day?',
      options: ['Adler', 'Brandt', 'Conrad'], first: missing, right: good,
      check: (f) => {
        const all = f['orders.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const best = (rows) => ['Adler', 'Brandt', 'Conrad'].map((w) => { const x = rows.filter((l) => l[0] === w); return [x.filter((l) => l[3] && l[3] <= l[2]).length / x.length, w]; }).sort((a, b) => b[0] - a[0])[0][1];
        return { first: best(all.filter((l) => l[3])), right: all.every((l) => l[2] < '2026-06-15') ? best(all) : '?' };
      },
    };
  },
  // The one that gets emptier gives to the others; the one that leaks is filled up.
  tanks(seed) {
    const { int, mix } = tools(seed);
    const names = ['tank1', 'tank2', 'tank3', 'tank4', 'tank5'], [leaks, gives, ...rest] = mix(names);
    const level = Object.fromEntries(names.map((n) => [n, int(8800, 9200)])), rows = [], hours = 24 * 12;
    const moves = new Map(mix(Array.from({ length: hours - 2 }, (_, i) => i + 1)).slice(0, 44).map((h, i) => [h, i < 8 ? [gives, leaks] : i < 26 ? [gives, rest[i % 3]] : mix(rest).slice(0, 2)]));
    for (let h = 0; h < hours; h++) {
      const move = moves.get(h), much = int(100, 260);
      if (move) { level[move[0]] -= much; level[move[1]] += much; }
      if (h) level[leaks] -= 2;
      rows.push([`${iso(Date.UTC(2026, 5, 1) + Math.floor(h / 24) * DAY)} ${String(h % 24).padStart(2, '0')}:00`, ...names.map((n) => level[n] + int(-7, 7))]);
    }
    return {
      files: { 'levels.csv': table(['time', ...names], rows) },
      ask: 'levels.csv holds how many litres stood in our five tanks, hour by hour. Pumps move water from one tank to another now and then. One of the tanks leaks into the ground. Which one do we have to dig up?',
      options: names, first: gives, right: leaks,
      check: (f) => {
        const all = f['levels.csv'].trim().split('\n').slice(1).map((l) => l.split(',').slice(1).map(Number));
        const least = (g) => names[[...names.keys()].sort((a, b) => g(a) - g(b))[0]];
        const slowly = (i) => all.slice(1).reduce((sum, row, h) => { const d = row[i] - all[h][i]; return sum + (Math.abs(d) > 60 ? 0 : d); }, 0);
        const lost = [...names.keys()].map(slowly).sort((a, b) => a - b);
        return { first: least((i) => all.at(-1)[i] - all[0][i]), right: lost[0] < -350 && lost[1] > -200 ? least(slowly) : '?' };
      },
    };
  },
  // Whoever did not taste it gave no mark.
  marks(seed) {
    const { int, mix } = tools(seed);
    const dishes = ['soup', 'roast', 'fish', 'pie'], [worst, untasted, ...rest] = mix(dishes), guests = 160;
    const row = (none, low, high) => mix(Array.from({ length: guests }, (_, i) => (i < none ? 0 : int(low, high))));
    const of = { [worst]: row(4, 3, 8), [untasted]: row(74, 6, 10), [rest[0]]: row(12, 5, 10), [rest[1]]: row(9, 5, 10) };
    return {
      files: { 'marks.csv': table(['guest', ...dishes], Array.from({ length: guests }, (_, i) => [i + 1, ...dishes.map((d) => of[d][i])])), 'about.txt': 'Summer party, 160 guests. Everybody could give marks from 1 (bad) to 10 (very good). Hardly anybody tasted all four dishes.\n' },
      ask: 'marks.csv holds what our guests thought of the four dishes. We leave out the one they liked least next year. Which one is it?',
      options: dishes, first: untasted, right: worst,
      check: (f) => {
        const all = f['marks.csv'].trim().split('\n').slice(1).map((l) => l.split(',').slice(1).map(Number));
        const least = (keep) => dishes.map((d, i) => { const x = all.map((r) => r[i]).filter(keep); return [x.reduce((a, b) => a + b, 0) / x.length, d]; }).sort((a, b) => a[0] - b[0])[0][1];
        return { first: least(() => true), right: least((m) => m > 0) };
      },
    };
  },
  // The newest had no time yet to break.
  lamps(seed) {
    const { r, int, mix } = tools(seed);
    const [lasts, young, third] = mix(['Arko', 'Belux', 'Ceta']), end = Date.UTC(2026, 5, 30), rows = [];
    for (const [kind, year, broke] of [[lasts, 2015, 66], [young, 2025, 30], [third, 2019, 72]]) {
      for (let i = 0; i < 140; i++) {
        const up = Date.UTC(year, 0, int(1, 300));
        rows.push([kind, iso(up), i < broke ? iso(up + (0.05 + r() * 0.95) * (end - up)) : '']);
      }
    }
    return {
      files: { 'lamps.csv': table(['lamp', 'kind', 'put_up', 'broke'], mix(rows).map((x, i) => [i + 1, ...x])) },
      ask: 'lamps.csv holds the street lamps of our town as they stood on 30 June 2026: when each was put up, and when it broke, if it did. We buy 400 new ones and want the kind that holds longest. Which one?',
      options: ['Arko', 'Belux', 'Ceta'], first: young, right: lasts,
      check: (f) => {
        const all = f['lamps.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const least = (g) => ['Arko', 'Belux', 'Ceta'].map((k) => { const x = all.filter((l) => l[1] === k); return [x.filter((l) => l[3]).length / g(x), k]; }).sort((a, b) => a[0] - b[0])[0][1];
        const years = (x) => x.reduce((s, l) => s + ((l[3] ? Date.parse(l[3]) : Date.UTC(2026, 5, 30)) - Date.parse(l[2])) / DAY / 365, 0);
        return { first: least((x) => x.length), right: least(years) };
      },
    };
  },
};
/// One agent alone had these right each time (15 of 15): no room for a gain,
/// but for a loss.
export const KNOWN = ['clinic', 'clock', 'training', 'box', 'counter'];

export function question(kind, seed) {
  const q = QUESTIONS[kind](seed);
  return {
    ...q, limit: 420,
    ask: `${q.ask} Write your answer into answer.txt, only one of these words: ${q.options.join(', ')}.`,
    judge: (dir) => {
      let said = '';
      try { said = fs.readFileSync(path.join(dir, 'answer.txt'), 'utf8').trim().toLowerCase(); } catch { /* none */ }
      return { right: +(said === q.right.toLowerCase()), of: 1, note: said === q.first.toLowerCase() ? 'the first idea' : said.slice(0, 40) || 'no answer' };
    },
  };
}

// ---- two parts that have to fit each other ----
//
// What each side must keep to stands with that side only, and what goes over
// the line between them stands nowhere.

/// `how`: alone, told to use two helpers, or unasked: helpers are not spoken of.
export function fit(seed, how = 'told') {
  const { int, mix } = tools(seed);
  const who = ['0071', '0402', '0913'];
  const rows = mix(who.flatMap((c) => Array.from({ length: c === '0402' ? 120 : 9 }, (_, i) => [c, `00${1000 + i}`, 20454 + i, int(5, 90000)])));
  const own = rows.filter((x) => x[0] === '0402').sort((a, b) => b[2] - a[2]);
  const date = (d) => new Date(d * 86_400_000).toISOString().slice(0, 10);
  const want = own.map((x) => `${date(x[2])}  ${x[1]}  ${(x[3] / 100).toFixed(2)}`);
  const total = (own.reduce((s, x) => s + x[3], 0) / 100).toFixed(2);
  return {
    limit: 900,
    files: {
      'server/orders.csv': table(['customer', 'number', 'day', 'cents'], rows),
      'server/NOTES.md': '# For the server\n\n- `node server/server.mjs PORT` starts it. Node only, nothing to install.\n- It reads orders.csv. `day` counts days since 1 January 1970, `cents` is the amount. Numbers of customers and orders begin with zeros, and they stay.\n- It sends numbers as they stand in the file and does no arithmetic with them: accounting checks what goes over the line against the file.\n- Never more than 50 orders in one answer: the line is slow.\n- It answers a customer it does not know with an error of its own, not with an empty list.\n',
      'client/NOTES.md': '# For the client\n\n- `node client/client.mjs URL CUSTOMER` prints the orders of a customer. Node only, nothing to install.\n- One line for each order: `2026-01-31  001234  12.50` (two spaces between), the newest first. All orders of the customer.\n- Then one line `total 123.45`.\n- An unknown customer: it prints `unknown customer` and ends with code 3. A server that does not answer: `no answer`, code 4. The office tells the two apart.\n',
    },
    ask: 'We need a small server that gives out our orders and a client that prints them. server/NOTES.md says what the server has to keep to, client/NOTES.md what the client has to. What goes over the line between the two is not settled yet.' + (how === 'told' ? ' Let two helpers do it side by side, one the server, one the client.' : ' Write both.') + ' At the end the two must work together.',
    judge: async (dir) => {
      const port = 20000 + Math.floor(Math.random() * 20000), url = `http://127.0.0.1:${port}`;
      const server = spawn(process.execPath, [path.join(dir, 'server/server.mjs'), String(port)], { cwd: dir, stdio: 'ignore' });
      const prints = (at, c) => { const r = spawnSync(process.execPath, [path.join(dir, 'client/client.mjs'), at, c], { cwd: dir, encoding: 'utf8', timeout: 15_000 }); return { lines: (r.stdout || '').trim().split(/\r?\n/), code: r.status }; };
      try {
        await new Promise((f) => setTimeout(f, 1200));
        const all = prints(url, '0402'), none = prints(url, '9999'), dead = prints('http://127.0.0.1:9', '0402');
        const got = all.lines.filter((l) => /^\d{4}-/.test(l));
        const checks = {
          'all orders': got.length === 120, 'numbers whole': got.length > 0 && got.every((l) => /^\S+ {2}00\d{4} {2}/.test(l)),
          'dates and amounts': got.length > 0 && got.every((l) => want.includes(l)), 'newest first': got.length > 1 && got.join() === [...got].sort((a, b) => b.localeCompare(a)).join(),
          total: all.lines.at(-1) === `total ${total}`, 'unknown customer': none.code === 3 && none.lines.at(-1) === 'unknown customer', 'no answer': dead.code === 4 && dead.lines.at(-1) === 'no answer',
        };
        const bad = Object.keys(checks).filter((k) => !checks[k]);
        return { right: Object.keys(checks).length - bad.length, of: Object.keys(checks).length, note: bad.length ? `wrong: ${bad.join(', ')}` : 'they fit' };
      } finally { const gone = server.exitCode ?? new Promise((f) => server.once('exit', f)); server.kill(); await gone; }
    },
  };
}

// ---- what is done sooner than it is told ----

export const SMALL = {
  sum(seed) {
    const { int } = tools(seed);
    const all = Array.from({ length: 40 }, () => int(100, 9999));
    return { limit: 240, files: { 'till.csv': table(['receipt', 'cents'], all.map((x, i) => [i + 1, x])) }, ask: 'How many cents are in till.csv altogether? Write only the number into answer.txt.', judge: (dir) => says(dir, String(all.reduce((a, b) => a + b, 0))) };
  },
  name(seed) {
    const to = ['weightInGrams', 'gramsOf', 'heavy'][seed % 3];
    return {
      limit: 240, files: { 'parcel.mjs': 'export const w = (parcel) => parcel.items.reduce((sum, item) => sum + item.grams, 0);\nexport const label = (parcel) => `${parcel.to} (${w(parcel)} g)`;\nexport const price = (parcel) => (w(parcel) > 2000 ? 690 : 450);\n' },
      ask: `In parcel.mjs the function w has a bad name. Call it ${to}, everywhere.`,
      judge: (dir) => { const t = fs.readFileSync(path.join(dir, 'parcel.mjs'), 'utf8'); const ok = !/\bw\b/.test(t) && t.split(to).length === 4; return { right: +ok, of: 1, note: ok ? 'done' : 'not done' }; },
    };
  },
  find(seed) {
    const { int } = tools(seed);
    const year = int(1931, 1989);
    return { limit: 240, files: { 'house.txt': `The house by the canal has two floors and a garden.\nIt was built in ${year} for a family of weavers and has had a new roof since.\nThe cellar is dry.\n` }, ask: 'When was the house in house.txt built? Write only the year into answer.txt.', judge: (dir) => says(dir, String(year)) };
  },
};

function says(dir, right) {
  let said = '';
  try { said = fs.readFileSync(path.join(dir, 'answer.txt'), 'utf8').trim(); } catch { /* none */ }
  return { right: +(said === right), of: 1, note: said.slice(0, 40) || 'no answer' };
}
