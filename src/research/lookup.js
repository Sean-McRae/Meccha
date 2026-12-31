(() => {
  const here = location.hostname.replace(/^(www|html|search|m)\./, '');
  const real = (a) => {
    try {
      const u = new URL(a.href);
      for (const k of ['uddg', 'q', 'url', 'u']) {
        let v = u.searchParams.get(k);
        if (v && /^a1/.test(v)) { try { v = atob(v.slice(2).replace(/-/g, '+').replace(/_/g, '/')); } catch (e) {} }
        if (v && /^https?:\/\//.test(v) && u.hostname.includes(here.split('.').slice(-2)[0])) return new URL(v);
      }
      return u;
    } catch (e) { return null; }
  };
  const line = (s) => (s || '').replace(/\s+/g, ' ').trim();
  const out = [], seen = new Set();
  // Most lists set the title of each result as a heading: then only those.
  const headed = [...document.querySelectorAll('a[href]')].filter((a) => a.closest('h1, h2, h3, h4') || a.querySelector('h1, h2, h3, h4, [role=heading]'));
  const read = (links) => { for (const a of links) {
    if (a.closest('header, footer, nav, form')) continue;
    const u = real(a);
    if (!u || !/^https?:$/.test(u.protocol)) continue;
    const inside = u.hostname === location.hostname || u.hostname.endsWith('.' + here) || u.hostname === here;
    if (inside) continue;
    const head = a.querySelector('h1, h2, h3, h4, [role=heading]') || a.closest('h1, h2, h3, h4') || a.querySelector('.title, [class*=title]');
    const title = line(head ? head.innerText : a.innerText);
    if (title.length < 4 || !head && (title.length < 15 || /^(https?:\/\/|www\.)/.test(title))) continue;
    const key = u.href.split('#')[0];
    if (seen.has(key)) continue;
    let box = a;
    for (let up = a.parentElement, i = 0; up && i < 9 && up !== document.body; up = up.parentElement, i++) {
      const others = [...up.querySelectorAll('h1 a, h2 a, h3 a, a h2, a h3')].filter((x) => !box.contains(x) && !x.contains(a) && !a.contains(x)).length;
      if (others > 1 || line(up.innerText).length > 1500) break;
      box = up;
      if (line(box.innerText).length > title.length + 160) break;
    }
    seen.add(key);
    out.push({ title: title.slice(0, 200), url: u.href, about: line(box.innerText).replace(title, '').trim().slice(0, 700) });
    if (out.length >= 12) break;
  } };
  if (!out.length) read(headed);
  if (out.length < 3) read(document.querySelectorAll('a[href]'));
  return { at: location.href, title: document.title, status: ((performance.getEntriesByType('navigation')[0] || {}).responseStatus) || 200, results: out, text: out.length > 2 ? '' : line(document.body && document.body.innerText).slice(0, 3000), done: document.readyState };
})
