(all) => {
  // What an order must never press or write in: the controls in view, and
  // what has the keyboard.
  const out = [];
  const roles = { button: 'button', link: 'link', checkbox: 'checkbox', switch: 'switch', radio: 'radio button', combobox: 'combo box', listbox: 'combo box', textbox: 'text box', searchbox: 'text box', slider: 'slider', spinbutton: 'spinner', tab: 'tab', menuitem: 'menu item', menuitemcheckbox: 'menu item', menuitemradio: 'menu item', option: 'list item', treeitem: 'tree item' };
  const kinds = { checkbox: 'checkbox', radio: 'radio button', range: 'slider', button: 'button', submit: 'button', reset: 'button', image: 'button', file: 'button', color: 'button', password: 'password box' };
  const role = (e) => {
    const t = e.localName;
    if (t === 'input') return e.type === 'hidden' ? '' : kinds[e.type] || 'text box';
    if (t === 'textarea' || e.isContentEditable && !(e.parentElement && e.parentElement.isContentEditable)) return 'text box';
    return roles[(e.getAttribute('role') || '').trim().toLowerCase()] || (t === 'button' || t === 'summary' ? 'button' : t === 'select' ? 'combo box' : (t === 'a' || t === 'area') && e.hasAttribute('href') ? 'link' : '');
  };
  const name = (e) => (e.getAttribute('aria-label') || e.innerText || e.title || e.placeholder || e.value || '').trim().replace(/\s+/g, ' ').slice(0, 60);
  const visit = (root, dx, dy, keyboard) => {
    for (const e of root.querySelectorAll('*')) {
      const has = keyboard && root.activeElement === e;
      if (e.shadowRoot) visit(e.shadowRoot, dx, dy, has);
      const frame = e.localName === 'iframe' || e.localName === 'frame';
      const what = frame ? '' : role(e);
      if (!what && !frame) continue;
      const r = e.getBoundingClientRect();
      const place = { x: r.x + dx, y: r.y + dy, w: r.width, h: r.height };
      const shows = r.width > 0 && r.height > 0 && (!e.checkVisibility || e.checkVisibility({ visibilityProperty: true }));
      if (frame) {
        let inside = null;
        try { inside = e.contentDocument; } catch {}
        if (inside) visit(inside, dx + r.x + e.clientLeft, dy + r.y + e.clientTop, has);
        else if (shows) out.push({ role: 'button', name: "a part of another site's, whose controls cannot be read here", ...place, focused: false });
      } else if (shows || has) out.push({ role: what, name: what === 'password box' ? '' : name(e), ...place, focused: has });
    }
  };
  if (!all) {
    // Only what has the keyboard, however deep it lies.
    for (let d = document; d;) {
      const e = d.activeElement;
      if (!e) break;
      let inside = e.shadowRoot && e.shadowRoot.activeElement ? e.shadowRoot : null;
      try { inside = inside || e.contentDocument || null; } catch {}
      if (inside) { d = inside; continue; }
      const what = role(e);
      return what ? [{ role: what, name: what === 'password box' ? '' : name(e) }] : [];
    }
    return [];
  }
  visit(document, 0, 0, true);
  return out;
}
