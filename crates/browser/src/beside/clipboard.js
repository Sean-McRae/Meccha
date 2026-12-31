// Copy, cut or paste with a clipboard of Meccha's own (`held`), in place of
// what the next key press would do with the person's. The page is asked and
// told as it would be: by the key, and by the event of that name.
(kind, held) => new Promise((done) => {
  let w = window;
  for (;;) {
    const f = w.document.activeElement;
    let inside = null;
    try { inside = f && f.contentDocument && f.contentWindow; } catch { /* another site's */ }
    if (!inside) break;
    w = inside;
  }
  const end = (v) => { clearTimeout(late); w.removeEventListener('keydown', pressed, true); done(v); };
  const late = setTimeout(end, 1000, null);
  const pressed = (key) => {
    let refused = false;
    key.preventDefault();
    key.preventDefault = () => { refused = true; };
    setTimeout(() => {
      if (refused) return end(null);
      const at = w.document.activeElement || w.document.body;
      const field = 'value' in at && typeof at.selectionStart === 'number';
      const data = new w.DataTransfer();
      if (kind === 'paste') for (const [type, text] of Object.entries(held || {})) data.setData(type, text);
      const event = new w.ClipboardEvent(kind, { clipboardData: data, bubbles: true, cancelable: true, composed: true });
      const goes_on = at.dispatchEvent(event);
      if (kind === 'paste') {
        const text = (held || {})['text/plain'];
        if (goes_on && text) w.document.execCommand('insertText', false, text);
        return end(null);
      }
      const taken = {};
      if (!goes_on) for (const type of data.types) taken[type] = data.getData(type);
      else {
        const text = field ? at.value.slice(at.selectionStart, at.selectionEnd) : String(w.getSelection());
        if (!text || at.type === 'password') return end(null);
        taken['text/plain'] = text;
        if (kind === 'cut') w.document.execCommand('delete');
      }
      end(taken);
    });
  };
  w.addEventListener('keydown', pressed, true);
})
