// A page has no leave to write to the person's clipboard. What it wants to
// copy by itself goes the way of a copied selection, which clipboard.js takes.
if (globalThis.Clipboard) {
  const copied = (texts) => {
    let took = false;
    const fill = (e) => {
      for (const [type, text] of texts) e.clipboardData.setData(type, text);
      e.preventDefault();
      e.stopImmediatePropagation();
      took = true;
    };
    addEventListener("copy", fill, true);
    document.execCommand("copy");
    removeEventListener("copy", fill, true);
    return took;
  };
  const instead = (name, does) => {
    Clipboard.prototype[name] = new Proxy(Clipboard.prototype[name], { apply: (native, self, args) => does(args[0], () => Reflect.apply(native, self, args)) });
  };
  instead("writeText", (text, native) => (copied([["text/plain", String(text)]]) ? Promise.resolve() : native()));
  instead("write", async (items, native) => {
    const texts = [];
    for (const item of items ?? []) {
      for (const type of item.types) if (type.startsWith("text/")) texts.push([type, await (await item.getType(type)).text()]);
    }
    if (!texts.length || !copied(texts)) return native();
  });
}
