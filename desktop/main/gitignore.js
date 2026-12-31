'use strict';

// What .gitignore files say, for folders where git itself is not started.
// The patterns come from strangers: they are matched step by step, never as
// regular expressions, which a crafted one could keep busy for minutes.

/** Does `list` match `pattern`, where some parts of the pattern stand for any number of items? */
function wild(pattern, list, isStar, same) {
  let p = 0;
  let i = 0;
  let star = -1;
  let from = 0;
  while (i < list.length) {
    if (p < pattern.length && isStar(pattern[p])) {
      star = p;
      p += 1;
      from = i;
    } else if (p < pattern.length && same(pattern[p], list[i])) {
      p += 1;
      i += 1;
    } else if (star >= 0) {
      p = star + 1;
      from += 1;
      i = from;
    } else return false;
  }
  while (p < pattern.length && isStar(pattern[p])) p += 1;
  return p === pattern.length;
}

/** One name of a pattern as a list of '*' and tests for a character. */
function parseName(text) {
  const out = [];
  const chars = [...text];
  for (let i = 0; i < chars.length; i += 1) {
    const c = chars[i];
    if (c === '*') {
      if (out[out.length - 1] !== '*') out.push('*');
    } else if (c === '?') out.push(() => true);
    else if (c === '[' && chars.indexOf(']', i + 2) > 0) {
      const end = chars.indexOf(']', i + 2);
      let inside = chars.slice(i + 1, end);
      const not = inside[0] === '!' || inside[0] === '^';
      if (not) inside = inside.slice(1);
      const ranges = [];
      for (let k = 0; k < inside.length; k += 1) {
        if (inside[k + 1] === '-' && k + 2 < inside.length) {
          ranges.push([inside[k], inside[k + 2]]);
          k += 2;
        } else ranges.push([inside[k], inside[k]]);
      }
      out.push((x) => ranges.some(([a, b]) => x >= a && x <= b) !== not);
      i = end;
    } else {
      const exact = c === '\\' && i + 1 < chars.length ? chars[(i += 1)] : c;
      out.push((x) => x === exact);
    }
  }
  return out;
}

const nameMatches = (parsed, name) => parsed === '**' || wild(parsed, name, (t) => t === '*', (t, c) => t(c));

/** The rules of one .gitignore file. */
function parseRules(text) {
  const rules = [];
  for (const raw of String(text).split(/\r?\n/).slice(0, 5000)) {
    let line = raw.replace(/(?<!\\)\s+$/, '');
    if (!line || line.startsWith('#') || line.length > 500) continue;
    const keep = line.startsWith('!');
    if (keep) line = line.slice(1);
    const folder = line.endsWith('/');
    if (folder) line = line.slice(0, -1);
    const anchored = line.includes('/');
    const parts = line.replace(/^\//, '').split('/').map((part) => (part === '**' ? '**' : parseName(part)));
    if (!line) continue;
    // `a/**` is what lies in a, not a itself.
    if (parts[parts.length - 1] === '**') parts.push(['*']);
    rules.push({ keep, folder, parts: anchored ? parts : ['**', ...parts] });
  }
  return rules;
}

/** files: [{ depth, rules }] from the outermost folder inwards; names: the path from there, one name each. */
function ignored(files, names, isFolder) {
  const chars = names.map((name) => [...name]);
  for (let f = files.length - 1; f >= 0; f -= 1) {
    const { depth, rules } = files[f];
    const at = chars.slice(depth);
    for (let r = rules.length - 1; r >= 0; r -= 1) {
      const rule = rules[r];
      if (rule.folder && !isFolder) continue;
      if (wild(rule.parts, at, (part) => part === '**', nameMatches)) return !rule.keep;
    }
  }
  return false;
}

module.exports = { parseRules, ignored };
