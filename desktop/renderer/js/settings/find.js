/** The settings that match every word of `query`, best first. */
export function findSettings(query, pages) {
  const words = String(query || '').toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const hits = [];
  for (const page of pages) {
    for (const entry of [{ id: '', label: page.title, words: '' }, ...page.entries]) {
      const label = entry.label.toLowerCase();
      const all = `${label} ${entry.words || ''} ${page.title}`.toLowerCase();
      if (!words.every((w) => all.includes(w))) continue;
      const rank = label.startsWith(words[0]) ? 0 : words.every((w) => label.includes(w)) ? 1 : 2;
      hits.push({ page: page.id, pageTitle: page.title, id: entry.id, label: entry.label, rank });
    }
  }
  // "Model" the page and "Model" the setting would read as the same line twice.
  const seen = new Set();
  return hits
    .sort((a, b) => a.rank - b.rank)
    .filter((hit) => !seen.has(`${hit.page} ${hit.label}`) && seen.add(`${hit.page} ${hit.label}`))
    .slice(0, 12);
}
