// Listens whether a press is taken: called on the element that is to get it,
// or on nothing, for whatever lies at the point.
(function () {
  const el = this && this.nodeType === 1 ? this : null;
  const w = el ? el.ownerDocument.defaultView : window;
  const near = (e) => (e.closest && e.closest('button,a,input,select,textarea,label,[role],[onclick]')) || e;
  const cut = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  const looks = (e) => e.tagName + '|' + cut(e.textContent).slice(0, 300) + '|' + cut(e.value).slice(0, 300);
  const h = { got: 0, anew: false, other: '' };
  let meant = el, was = el ? looks(el) : '', first = null;
  const hear = (e) => {
    if (!e.isTrusted) return;
    h.got++;
    const path = e.composedPath(), at = path[0];
    if (e.type === 'mousedown') {
      first = at; h.anew = false; h.other = '';
      if (!el) { meant = near(at); was = looks(meant); }
      // Drawn anew before the press came: the same thing again is what was meant.
      else if (!el.isConnected && !path.includes(el) && looks(near(at)) === was) meant = near(at);
      else if (!el.isConnected && !path.includes(el)) h.other = cut(near(at).textContent).slice(0, 80) || at.localName || 'the page';
    }
    // Let go over the same thing drawn once more: the page gets no click.
    if (e.type === 'mouseup' && meant && !meant.isConnected && !path.includes(meant)) h.anew = path.some((n) => n.nodeType === 1 && looks(n) === was);
    if (e.type === 'click' && (at === first || path.includes(meant))) h.anew = false;
  };
  const all = ['pointerdown', 'mousedown', 'mouseup', 'click'];
  h.end = () => { for (const t of all) w.removeEventListener(t, hear, true); return [h.got, h.anew, h.other]; };
  for (const t of all) w.addEventListener(t, hear, { capture: true, passive: true });
  setTimeout(h.end, 60000);
  return h;
})
