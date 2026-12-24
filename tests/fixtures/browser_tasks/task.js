// Shared by every task page. `report(v)` tells the server what happened: a
// task succeeds only when the reports are exactly the expected ones.
const TASK = new URLSearchParams(location.search).get('task') || '';
function report(v) { fetch(`${location.origin}/report?task=${encodeURIComponent(TASK)}&v=${encodeURIComponent(v)}`, {keepalive: true}); }
const $ = (s) => document.querySelector(s);
// `<body data-site="Name">` gets an ordinary site's header, side bar and
// footer around the page, so a page costs what a real page costs.
document.addEventListener('DOMContentLoaded', () => {
  const site = document.body.dataset.site;
  if (!site) return;
  const css = document.createElement('style');
  css.textContent = `body{font:15px/1.5 system-ui;margin:0}header,footer{background:#eef;padding:8px 16px}
    header a,footer a{margin-right:14px}main{padding:16px;max-width:900px}label{display:block;margin-top:8px}`;
  document.head.append(css);
  const links = (names) => names.map((n) => `<a href="#${n.toLowerCase().replace(/\W+/g, '-')}">${n}</a>`).join('');
  const h = document.createElement('header');
  h.innerHTML = `<b>${site}</b> <nav aria-label="Main">${links(['Products', 'Solutions', 'Resources', 'Company', 'Community', 'Support desk'])}</nav>`;
  const f = document.createElement('footer');
  f.innerHTML = links(['Privacy notice', 'Terms of use', 'Accessibility', 'Status page', 'Press room', 'Careers', 'Investors', 'Site map']);
  document.body.prepend(h);
  document.body.append(f);
});
