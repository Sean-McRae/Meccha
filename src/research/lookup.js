((own) => {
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
    if (own ? !(inside && new RegExp(own).test(u.pathname + u.search)) : inside) continue;
    const head = a.querySelector('h1, h2, h3, h4, [role=heading]') || a.closest('h1, h2, h3, h4') || (own ? a : a.querySelector('.title, [class*=title]'));
    const title = line(head ? head.innerText : a.innerText);
    if (title.length < 4 || !head && (title.length < 15 || /^(https?:\/\/|www\.)/.test(title))) continue;
    const key = own ? u.origin + u.pathname + (u.searchParams.get('v') || '') : u.href.split('#')[0];
    if (seen.has(key)) continue;
    let box = a;
    for (let up = a.parentElement, i = 0; up && i < 9 && up !== document.body; up = up.parentElement, i++) {
      const others = [...up.querySelectorAll('h1 a, h2 a, h3 a, a h2, a h3')].filter((x) => !box.contains(x) && !x.contains(a) && !a.contains(x)).length;
      if (others > 1 || line(up.innerText).length > 1500) break;
      box = up;
      if (line(box.innerText).length > title.length + 160) break;
    }
    seen.add(key);
    out.push({ title: title.slice(0, 200), url: own && u.searchParams.get('v') ? u.origin + u.pathname + '?v=' + u.searchParams.get('v') : u.href, about: line(box.innerText).replace(title, '').trim().slice(0, 700) });
    if (out.length >= 12) break;
  } };
  // A video site brings its list along before it draws it.
  const videos = (o, depth) => {
    if (!o || typeof o !== 'object' || depth > 40 || out.length >= 12) return;
    const v = o.videoRenderer;
    if (v && v.videoId) {
      const said = (t) => line(t && (t.simpleText || (t.runs || []).map((r) => r.text).join('')));
      const about = [v.ownerText, v.lengthText, v.viewCountText, v.publishedTimeText].map(said).filter(Boolean).join(' · ');
      const words = (v.detailedMetadataSnippets || []).map((s) => said(s.snippetText)).join(' ');
      out.push({ title: said(v.title).slice(0, 200), url: location.origin + '/watch?v=' + v.videoId, about: line(about + '. ' + words).slice(0, 700) });
      return;
    }
    for (const k of Object.keys(o)) videos(o[k], depth + 1);
  };
  if (own && window.ytInitialData) videos(window.ytInitialData, 0);
  if (!out.length) read(headed);
  if (out.length < 3) read(document.querySelectorAll('a[href]'));
  return { at: location.href, title: document.title, status: ((performance.getEntriesByType('navigation')[0] || {}).responseStatus) || 200, results: out, text: out.length > 2 ? '' : line(document.body && document.body.innerText).slice(0, 3000), done: document.readyState };
})
