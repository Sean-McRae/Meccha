'use strict';

// Which files fit what was typed after @. Every character has to occur in
// order; the name counts more than the folders, a run of characters and the
// start of a word more than scattered ones.

/** What was typed, as it is looked for: once for all files. */
const wanted = (query) => query.toLowerCase().replace(/\\/g, '/').replace(/\s+/g, '');

/** Not a letter a to z or a digit: what comes after it starts a word. */
const divides = (code) => !((code >= 97 && code <= 122) || (code >= 48 && code <= 57));

/** Higher is better, -1 does not match. `rel` uses forward slashes. */
const score = (rel, query) => rate(rel, wanted(query));

function rate(rel, want) {
  if (!want) return 0;
  const text = rel.toLowerCase();
  const nameAt = text.lastIndexOf('/', text.length - 2) + 1;
  const name = text.slice(nameAt);
  if (name === want) return 1000 - rel.length / 100;
  if (name.startsWith(want)) return 800 - name.length - nameAt / 100;
  const inName = name.indexOf(want);
  if (inName > 0) return (divides(name.charCodeAt(inName - 1)) ? 650 : 550) - name.length - nameAt / 100;
  const inPath = text.indexOf(want);
  if (inPath >= 0) return 400 - text.length / 10;
  let at = -1;
  let runs = 0;
  let starts = 0;
  for (const c of want) {
    const next = text.indexOf(c, at + 1);
    if (next < 0) return -1;
    if (next !== at + 1 || at < 0) runs += 1;
    if (next === 0 || divides(text.charCodeAt(next - 1)) || (rel[next] !== text[next] && rel[next - 1] === text[next - 1])) starts += 1;
    at = next;
  }
  return Math.max(1, 200 - runs * 12 + starts * 10 - text.length / 10);
}

/** The best `limit` of `files` ([{ rel, kind }]). Nothing typed: what lies nearest to the top. */
function best(files, query, limit) {
  const want = wanted(query);
  const hits = [];
  for (const file of files) {
    const s = query ? rate(file.rel, want) : 100 - file.rel.split('/').length * 10 - file.rel.length / 100 - (/^\./.test(file.rel) ? 20 : 0);
    if (s < 0) continue;
    hits.push([s, file]);
  }
  return hits.sort((a, b) => b[0] - a[0] || (a[1].rel < b[1].rel ? -1 : 1)).slice(0, limit).map(([, file]) => file);
}

module.exports = { score, best };
