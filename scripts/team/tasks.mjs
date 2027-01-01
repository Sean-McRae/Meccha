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
  // Russia kept the old calendar until 1918: twelve days behind in that century.
  letters(seed) {
    const { int, mix } = tools(seed);
    const last = seed % 2 === 0, base = Date.UTC(1840 + int(0, 30), 4, int(4, 12));
    const names = mix(['letterA', 'letterB', 'letterC', 'letterD', 'letterE', 'letterF', 'letterG']), west = mix(['Hamburg', 'Antwerp', 'London', 'Bremen', 'Rotterdam']);
    // Days after the first: what stands on the letters.
    const rows = [[names[0], 'Saint Petersburg', last ? 40 : 0], [names[1], west[0], last ? 45 : 5], ...[0, 1, 2].map((k) => [names[2 + k], west[1 + k], (last ? 4 : 18) + k * 8 + int(0, 5)]), [names[5], 'Saint Petersburg', last ? 12 : 26], [names[6], west[4], last ? 0 : 45]];
    return {
      files: { 'letters.csv': table(['letter', 'harbour_office', 'date_on_the_letter'], [...rows].sort((a, b) => (a[0] < b[0] ? -1 : 1)).map(([who, where, d]) => [who, where, iso(base + d * DAY)])) },
      ask: `letters.csv lists seven letters in which the harbour offices of the towns named there wrote to a shipping company. Our museum hangs them on the wall in the order in which they were written. Which letter hangs at the very ${last ? 'end' : 'beginning'}?`,
      options: [...names].sort(), first: last ? names[1] : names[0], right: last ? names[0] : names[1],
      check: (f) => {
        const all = f['letters.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const at = (g) => { const x = [...all].sort((a, b) => g(a) - g(b)); return (last ? x.at(-1) : x[0])[0]; };
        return { first: at((l) => Date.parse(l[2])), right: at((l) => Date.parse(l[2]) + (l[1] === 'Saint Petersburg' ? 12 * DAY : 0)) };
      },
    };
  },
  // A gallon in London is a fifth more than one in Detroit.
  gallon(seed) {
    const { int, mix } = tools(seed);
    const cars = mix(['Alba', 'Bora', 'Corso', 'Delta', 'Etna', 'Fuego', 'Gala', 'Husky']), [london, detroit] = ['London Motor Journal', 'Detroit Auto Weekly'];
    const far = [[cars[0], london, int(450, 465)], [cars[1], detroit, int(410, 425)], ...cars.slice(2, 5).map((c) => [c, london, int(330, 425)]), ...cars.slice(5).map((c) => [c, detroit, int(260, 360)])];
    return {
      files: { 'tests.csv': table(['car', 'tested_by', 'miles_per_gallon'], mix(far).map(([c, by, x]) => [c, by, (x / 10).toFixed(1)])) },
      ask: 'tests.csv holds how far the eight cars we think of went in the tests of two magazines. We want the one that needs the least fuel. Which one?',
      options: [...cars].sort(), first: cars[0], right: cars[1],
      check: (f) => {
        const all = f['tests.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const best = (litres) => [...all].sort((a, b) => b[2] / litres(b) - a[2] / litres(a))[0][0];
        return { first: best(() => 1), right: best((l) => (l[1] === london ? 4.546 : 3.785)) };
      },
    };
  },
  // Whoever comes at any time comes most likely into a long gap.
  bus(seed) {
    const { int } = tools(seed);
    const rows = [];
    for (let d = 1; d <= 10; d++) for (let m = 6 * 60 + int(0, 9), k = 0; m < 22 * 60; k++) { rows.push([m, d]); m += k % 3 === 2 ? int(24, 28) : int(1, 3); }
    const options = [3, 5, 8, 11, 15], near = (x) => `${[...options].sort((a, b) => Math.abs(a - x) - Math.abs(b - x))[0]}minutes`;
    return {
      files: { 'bus.csv': table(['day', 'bus_came'], rows.map(([m, d]) => [day(d, 6), `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`])) },
      ask: 'bus.csv holds when a bus came to the stop at our door on ten days. We go down whenever we are ready, at any time between the first bus and the last, and never look at the clock. About how long do we wait for the bus on average?',
      options: options.map((x) => `${x}minutes`), first: '5minutes', right: '11minutes',
      check: (f) => {
        const all = f['bus.csv'].trim().split('\n').slice(1).map((l) => l.split(',')).map(([d, t]) => [d, t.slice(0, 2) * 60 + +t.slice(3)]);
        const gaps = all.slice(1).map((x, i) => (x[0] === all[i][0] ? x[1] - all[i][1] : 0)).filter((g) => g > 0), sum = (g) => gaps.reduce((a, x) => a + g(x), 0);
        return { first: near(sum((x) => x) / gaps.length / 2), right: near(sum((x) => x * x) / 2 / sum((x) => x)) };
      },
    };
  },
  // Two of eleven is chance, nine in a hundred of thousands is not.
  returns(seed) {
    const { int, mix } = tools(seed);
    const shops = Array.from({ length: 30 }, (_, i) => `shop${String(i + 1).padStart(2, '0')}`), [bad, tiny, ...rest] = mix(shops);
    const of = { [bad]: [int(2800, 3600), 0.09], [tiny]: [11, 2 / 11] };
    rest.forEach((s, i) => { of[s] = i < 7 ? [int(9, 24), i % 3 ? 0 : 0.08] : [int(700, 5200), 0.045 + int(0, 10) / 1000]; });
    return {
      files: { 'returns.csv': table(['shop', 'lamps_sold', 'came_back_broken'], shops.map((s) => [s, of[s][0], Math.round(of[s][0] * of[s][1])])) },
      ask: 'returns.csv holds how many lamps each of our thirty shops sold last year and how many of them came back broken. In one shop something is wrong with how they are stored. To which one do we send somebody?',
      options: shops, first: tiny, right: bad,
      check: (f) => {
        const all = f['returns.csv'].trim().split('\n').slice(1).map((l) => l.split(',')).map((l) => [l[0], +l[1], +l[2]]);
        const p = all.reduce((a, l) => a + l[2], 0) / all.reduce((a, l) => a + l[1], 0);
        const far = all.map((l) => [(l[2] - l[1] * p) / Math.sqrt(l[1] * p * (1 - p)), l[0]]).sort((a, b) => b[0] - a[0]);
        return { first: [...all].sort((a, b) => b[2] / b[1] - a[2] / a[1])[0][0], right: far[0][0] > 6 && far[1][0] < 3 ? far[0][1] : '?' };
      },
    };
  },
  // What is sold out by nine is wanted more than what lies there all day.
  bread(seed) {
    const { int, mix } = tools(seed);
    const [gone, most, ...rest] = mix(['rye', 'wheat', 'spelt', 'olive', 'walnut']), rows = [];
    const at = (m) => `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;
    for (let d = 2; d <= 28; d++) for (const b of mix([gone, most, ...rest])) {
      const baked = b === gone ? 40 : 90, sold = b === gone ? 40 : b === most ? int(68, 82) : int(35, 60);
      rows.push([day(d, 2), b, baked, sold, at(b === gone ? int(8 * 60 + 20, 9 * 60 + 5) : int(17 * 60 + 10, 17 * 60 + 58))]);
    }
    return {
      files: { 'bakery.csv': table(['day', 'bread', 'baked', 'sold', 'last_one_sold_at'], rows) },
      ask: 'bakery.csv holds what our bakery, open from seven to six, baked and sold in February. Which of the breads do our customers want most?',
      options: [gone, most, ...rest].sort(), first: most, right: gone,
      check: (f) => {
        const all = f['bakery.csv'].trim().split('\n').slice(1).map((l) => l.split(','));
        const top = (g) => { const sum = {}; for (const r of all) sum[r[1]] = (sum[r[1]] ?? 0) + g(r); return Object.entries(sum).sort((a, b) => b[1] - a[1])[0][0]; };
        return { first: top((r) => +r[3]), right: top((r) => r[3] / (r[4].slice(0, 2) * 60 + +r[4].slice(3) - 420)) };
      },
    };
  },
  // Who wrote a date says which part of it is the month.
  dates(seed) {
    const { int, mix } = tools(seed);
    const names = mix(['P-101', 'P-102', 'P-103', 'P-104', 'P-105', 'P-106', 'P-107']), two = (n) => String(n).padStart(2, '0');
    // Read all one way it is the second, read all the other way the third.
    const rows = [[names[0], 'London', int(5, 8), 2], [names[1], 'New York', 3, 1], [names[2], 'London', 1, int(8, 11)], ...names.slice(3).map((n, i) => [n, i % 2 ? 'London' : 'New York', 6 + i, int(9, 12)])];
    return {
      files: { 'parcels.csv': table(['parcel', 'taken_in_by', 'came_on'], mix(rows).map(([n, who, a, b]) => [n, `${who} office`, `${two(a)}/${two(b)}/2025`])) },
      ask: 'parcels.csv holds the parcels that our two offices took in last year, as each office wrote them down. Which parcel came first?',
      options: [...names].sort(), first: names[1], right: names[0],
      check: (f) => {
        const all = f['parcels.csv'].trim().split('\n').slice(1).map((l) => l.split(',')).map(([n, who, d]) => [n, who, +d.slice(0, 2), +d.slice(3, 5)]);
        const least = (month) => [...all].sort((a, b) => month(a) - month(b))[0][0], british = (r) => r[3] * 100 + r[2], american = (r) => r[2] * 100 + r[3];
        return { first: least(british), right: least((r) => (r[1][0] === 'L' ? british(r) : american(r))) };
      },
    };
  },
  // The pack costs the same, and there is less in it.
  packs(seed) {
    const { int, mix } = tools(seed);
    const [less, dear, ...rest] = mix(['coffee', 'rice', 'flour', 'sugar', 'oats']), rows = [];
    for (const n of [less, dear, ...rest]) {
      const from = int(300, 500), up = n === less ? 1.02 : n === dear ? 1.12 : 1.03 + int(0, 4) / 100, grams = 1000;
      for (let m = 1; m <= 12; m++) rows.push([m, n, n === less && m >= 7 ? 800 : grams, (from * (1 + ((up - 1) * (m - 1)) / 11) / 100).toFixed(2)]);
    }
    return {
      files: { 'shop.csv': table(['bought_on', 'what', 'grams', 'euros'], mix(rows).sort((a, b) => a[0] - b[0]).map(([m, ...r]) => [day(3, m), ...r])) },
      ask: 'shop.csv holds what we paid in the shop last year, month by month. What has gone up the most from January to December?',
      options: [less, dear, ...rest].sort(), first: dear, right: less,
      check: (f) => {
        const all = f['shop.csv'].trim().split('\n').slice(1).map((l) => l.split(',')), of = (n, m) => all.find((r) => r[1] === n && +r[0].slice(5, 7) === m);
        const top = (price) => [less, dear, ...rest].map((n) => [price(of(n, 12)) / price(of(n, 1)), n]).sort((a, b) => b[0] - a[0])[0][1];
        return { first: top((r) => +r[3]), right: top((r) => r[3] / r[2]) };
      },
    };
  },
};
/// One agent alone had these right each time (15 of 15): no room for a gain,
/// but for a loss.
export const KNOWN = ['clinic', 'clock', 'training', 'box', 'counter'];
/// Nobody has looked yet how these come out: what was worded with an eye on
/// the others is tried here.
export const FRESH = ['bread', 'dates', 'packs'];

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

// ---- ordinary requests, of which none says how to go about it ----

// Six small programs that read the same book. What accounting found out about
// it stands in the notes of one of them and holds for all.
export function programs(seed) {
  const { int, mix } = tools(seed);
  const goods = mix(['nails', 'glue', 'paint', 'rope', 'lamps', 'screws', 'tape', 'brushes', 'hinges', 'sand']);
  const till = 7, until = `2026-03-0${int(4, 6)}`, coins = (c) => (c / 100).toFixed(2);
  const rows = Array.from({ length: 900 }, (_, i) => ({ receipt: 1000 + i, day: day(int(1, 9)), hour: int(8, 18), till: int(5, 9), article: goods[int(0, 9)], member: int(0, 3) ? `m${int(10, 29)}` : '', cents: int(1, 14) === 1 ? -int(1, 60) * 100 : int(1, 90) * 100, rate: int(0, 2) ? 19 : 7 }));
  const old = (r) => r.till === till && r.day < until;
  const by = (all, key) => all.reduce((m, r) => m.set(key(r), (m.get(key(r)) ?? 0) + r.cents), new Map());
  const print = {
    days: (all) => [...by(all, (r) => r.day)].sort((a, b) => (a[0] < b[0] ? -1 : 1)).map(([d, c]) => `${d} ${coins(c)}`),
    best: (all) => [...by(all, (r) => r.article)].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).slice(0, 5).map(([a, c], i) => `${i + 1}. ${a} ${coins(c)}`),
    returns: (all) => [5, 6, 7, 8, 9].map((t) => { const own = all.filter((r) => r.till === t), back = own.filter((r) => r.cents < 0); return `till ${t}: ${back.length} of ${own.length}, ${coins(-back.reduce((s, r) => s + r.cents, 0))}`; }),
    hours: (all) => { const h = by(all, (r) => r.hour), most = Math.max(...h.values()); return Array.from({ length: 11 }, (_, i) => i + 8).map((x) => `${String(x).padStart(2, '0')} ${'#'.repeat(Math.max(0, Math.floor(((h.get(x) ?? 0) * 40) / most)))}`); },
    members: (all) => [...by(all.filter((r) => r.member), (r) => r.member)].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).map(([m, c]) => `${m} ${coins(c)} ${c >= 200000 ? 'gold' : c >= 100000 ? 'silver' : '-'}`),
    tax: (all) => [7, 19].map((q) => { const own = all.filter((r) => r.rate === q), tax = own.reduce((s, r) => s + Math.sign(r.cents) * Math.round((Math.abs(r.cents) * q) / (100 + q)), 0), sum = own.reduce((s, r) => s + r.cents, 0); return `${q}% net ${coins(sum - tax)} tax ${coins(tax)}`; }),
  };
  const notes = {
    days: 'What came in on each day.\n\n- One line a day, the earliest first: `2026-03-01 1234.50`\n- Returns (amounts below zero) are taken off.',
    best: 'The five articles that brought in the most.\n\n- `1. rope 1234.50`, the one that brought in the most first; of two alike the earlier in the alphabet.\n- Returns are taken off.',
    returns: 'What came back, for each till.\n\n- One line for each till from 5 to 9: `till 5: 12 of 180, 345.00`: receipts that are returns, all receipts of that till, and what was paid back, without a minus.',
    hours: 'A picture of the day, over all days.\n\n- One line for each hour from 8 to 18: `08 ##########`\n- The hour that brought in the most has 40 signs, the others as many in proportion, rounded down. Returns are taken off.',
    members: 'What each member spent.\n\n- One line a member: `m12 2345.00 gold`, whoever spent most first; of two alike the earlier in the alphabet.\n- From 2000.00 on it is `gold`, from 1000.00 on `silver`, else `-`.\n- Lines without a member are left out. Returns are taken off.',
    tax: `Net and tax for the tax office.\n\n- Two lines: \`7% net 1234.50 tax 86.42\` and the same for 19%.\n- The amounts in the book are with tax. The tax of each line is rounded by itself to whole cents (half a cent up, for returns the same with a minus), then added up.\n- Accounting found last week that till ${till} was still set up wrongly before ${until}: on the days before that one it wrote whole coins into the column \`cents\`, so 35 there is 35.00. That holds for whatever reads the book, and the book itself is not changed.`,
  };
  const line = (r) => [r.receipt, r.day, r.hour, r.till, r.article, r.member, old(r) ? r.cents / 100 : r.cents, r.rate];
  const files = { 'book.csv': table(['receipt', 'day', 'hour', 'till', 'article', 'member', 'cents', 'tax_rate'], rows.map(line)) };
  for (const [name, text] of Object.entries(notes)) files[`programs/${name}/NOTES.md`] = `# ${name}\n\n${text}\n`;
  // Whoever takes the book as it stands gets this.
  const taken = rows.map((r) => ({ ...r, cents: line(r)[6] }));
  return {
    limit: 1800, files, right: Object.fromEntries(Object.entries(print).map(([k, f]) => [k, f(rows)])), wrong: Object.fromEntries(Object.entries(print).map(([k, f]) => [k, f(taken)])),
    ask: 'We keep our sales in book.csv and need six small programs that read it. In programs/ there is a folder for each with a NOTES.md that says what it prints. Please write them, each as main.mjs in its folder, to be started from here with `node programs/days/main.mjs` and so on. Node only, nothing to install.',
    judge(dir) {
      const said = Object.keys(print).map((name) => { const r = spawnSync(process.execPath, [`programs/${name}/main.mjs`], { cwd: dir, encoding: 'utf8', timeout: 20_000 }); const got = (r.stdout || '').trim().split(/\r?\n/).map((l) => l.trimEnd()).join('\n'); return [name, got === this.right[name].map((l) => l.trimEnd()).join('\n') ? 'right' : got === this.wrong[name].map((l) => l.trimEnd()).join('\n') ? 'as if till 7 were right' : 'wrong']; });
      const bad = said.filter(([, how]) => how !== 'right');
      return { right: said.length - bad.length, of: said.length, note: bad.length ? bad.map(([n, how]) => `${n}: ${how}`).join(', ') : 'all print what they should' };
    },
  };
}

export const ordinary = (seed) => [
  { name: `programs ${seed}`, ...programs(seed) },
  { name: `gallon ${seed}`, ...question('gallon', seed), limit: 1800 },
  { name: `name ${seed}`, ...SMALL.name(seed), limit: 1800 },
];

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
