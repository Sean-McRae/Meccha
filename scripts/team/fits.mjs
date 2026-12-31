// One pair that keeps to both notes, so that the check itself is checked.
export const SERVER = `import http from 'node:http';
import fs from 'node:fs';
const all = {};
for (const line of fs.readFileSync(new URL('orders.csv', import.meta.url), 'utf8').trim().split('\\n').slice(1)) {
  const [customer, number, day, cents] = line.split(',');
  (all[customer] ??= []).push({ number, day: +day, cents: +cents });
}
http.createServer((q, r) => {
  const url = new URL(q.url, 'http://x'), rows = all[url.searchParams.get('customer')], from = +(url.searchParams.get('from') ?? 0);
  r.writeHead(rows ? 200 : 404, { 'content-type': 'application/json' });
  r.end(JSON.stringify(rows ? { orders: rows.slice(from, from + 50), next: from + 50 < rows.length ? from + 50 : null } : { error: 'unknown customer' }));
}).listen(+process.argv[2]);
`;
export const CLIENT = `const [, , url, customer] = process.argv, all = [];
const end = (say, code) => { console.log(say); process.exit(code); };
for (let from = 0; from != null;) {
  const r = await fetch(url + '/?customer=' + customer + '&from=' + from).catch(() => end('no answer', 4));
  if (r.status === 404) end('unknown customer', 3);
  const page = await r.json();
  all.push(...page.orders);
  from = page.next;
}
all.sort((a, b) => b.day - a.day);
for (const o of all) console.log(new Date(o.day * 86400000).toISOString().slice(0, 10) + '  ' + o.number + '  ' + (o.cents / 100).toFixed(2));
console.log('total ' + (all.reduce((s, o) => s + o.cents, 0) / 100).toFixed(2));
`;
