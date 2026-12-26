((n, part) => {
  const w = document.querySelector('pdf-viewer');
  let v;
  try { v = w.viewport; } catch {}
  if (!v) return null;
  const all = (v.pageDimensions_ || []).length, state = String(w.loadState_ || ''), asks = !!w.shadowRoot.querySelector('viewer-password-dialog');
  if (state !== 'success' || n >= all) return { state, all, asks };
  // The part wanted, in pixels of the page drawn as large as the window.
  const [x, y, wide, high, sharp] = part, side = innerWidth;
  const at = () => {
    const z = v.getZoom(), r = v.getPageScreenRect(n), whole = (side - 12) / Math.max(r.width / z, r.height / z), k = z / whole;
    const most = (side - 12) / Math.max(Math.min(wide, r.width / k), Math.min(high, r.height / k));
    return { z, whole, zoom: whole * Math.min(sharp, most), x: r.x + x * k, y: r.y + y * k, w: Math.min(wide * k, r.width - x * k), h: Math.min(high * k, r.height - y * k) };
  };
  const inside = a => a.x > -1 && a.y > -1 && a.x + a.w < side + 1 && a.y + a.h < innerHeight + 1;
  let a = at();
  const key = [n, part].join(), first = window.mecchaAt !== key;
  window.mecchaAt = key;
  if (first && Math.abs(a.z / a.zoom - 1) > 0.002) {
    // Small pages need more than the five times it stops at.
    v.clampZoom_ = z => z;
    v.setZoom(a.zoom);
    a = at();
  }
  const there = !first && inside(a);
  if (!there) {
    let to = [0, 0];
    for (let i = 0; i < 3 && (i === 0 || !inside(a)); i++) {
      if (i) to = [to[0] + (a.x - 4) / a.z, to[1] + (a.y - 4) / a.z];
      else to = [x / a.whole, y / a.whole];
      v.goToPageAndXy(n, ...to);
      a = at();
    }
  }
  return { state, all, asks, there, x: a.x, y: a.y, w: a.w, h: a.h };
})
