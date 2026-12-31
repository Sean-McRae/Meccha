// Every relative link in the documents leads somewhere, anchors included:
//   node scripts/check-links.mjs
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

const root = path.join(import.meta.dirname, '..');
const files = execFileSync('git', ['ls-files', '-co', '--exclude-standard', '*.md', '.github/*.yml'], { cwd: root, encoding: 'utf8' })
  .split('\n').filter((f) => f && existsSync(path.join(root, f)) && !/^(plugins|src|crates)\//.test(f));
const read = (file) => readFileSync(path.join(root, file), 'utf8');
const withoutCode = (text) => text.replace(/^( *)(`{3,}|~{3,})[^\n]*\n[\s\S]*?^ *\2 *$/gm, '');

// GitHub's names for headings: lower case, no punctuation, spaces to hyphens,
// and -1, -2 … for one that comes again.
const known = new Map();
function anchors(file) {
  if (known.has(file)) return known.get(file);
  const seen = new Map();
  const names = new Set();
  const text = withoutCode(read(file));
  for (const [, title] of text.matchAll(/^#{1,6} +(.+?)(?: +#+)?$/gm)) {
    const plain = title.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/<[^>]+>/g, '');
    const name = plain.toLowerCase().replace(/[^\p{L}\p{N}\p{M}\p{Pc} -]/gu, '').replace(/ /g, '-');
    const again = seen.get(name) ?? 0;
    seen.set(name, again + 1);
    names.add(again ? `${name}-${again}` : name);
  }
  for (const [, id] of text.matchAll(/\b(?:id|name)="([^"]+)"/g)) names.add(id);
  known.set(file, names);
  return names;
}

const own = /^https:\/\/github\.com\/Sean-McRae\/Meccha\/(?:blob|tree)\/main\//;
const wrong = [];
let count = 0;
for (const file of files) {
  const text = withoutCode(read(file)).replace(/(`+)(?!`)[\s\S]*?[^`]\1(?!`)/g, (code) => (code.includes('](') ? '' : code));
  const links = [...text.matchAll(/\]\(<?([^)\s>]+)>?(?: "[^"]*")?\)/g), ...text.matchAll(/\b(?:href|src|srcset)="([^"\s]+)/g), ...text.matchAll(/^\[[^\]]+\]: +(\S+)/gm)];
  for (const [, link] of links) {
    if (/^[a-z][a-z+.-]*:/i.test(link) && !own.test(link)) continue;
    count += 1;
    const [to, anchor] = link.replace(own, '/').split('#');
    const target = !to ? file : path.posix.normalize(to.startsWith('/') ? to.slice(1) : path.posix.join(path.posix.dirname(file), decodeURI(to)));
    if (!existsSync(path.join(root, target))) wrong.push(`${file}: ${link} (no such file)`);
    else if (anchor && (statSync(path.join(root, target)).isDirectory() || !anchors(target).has(decodeURIComponent(anchor)))) wrong.push(`${file}: ${link} (no such heading)`);
  }
}
for (const line of wrong) console.error(line);
console.log(`${count} links in ${files.length} files, ${wrong.length} broken`);
process.exitCode = wrong.length ? 1 : 0;
