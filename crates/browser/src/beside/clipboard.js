// What is copied here is kept with Meccha, and pasted from there: the
// system's clipboard is the person's. The page is told as it would be, by an
// event it can answer. Where the person is in the tab it is as ever.
let held = {};
let yours = false;
let asked = 0;
const kept = chrome.storage.session;
const take = (now) => { held = now ?? {}; };
kept.get("held").then((all) => take(all.held), () => {});
kept.onChanged.addListener((all) => all.held && take(all.held.newValue));
// Whose hands these are: told in the time from a click, or from Ctrl, to C.
const used = () => {
  if (Date.now() - asked < 1000 || !chrome.runtime?.id) return;
  asked = Date.now();
  chrome.runtime.sendMessage({ used: true }).then((theirs) => { yours = theirs === true; }, () => {});
};

const own = (e) => {
  if (!e.isTrusted || yours || !chrome.runtime?.id) return;
  const pastes = e.type !== "copy" && e.type !== "cut";
  e.preventDefault();
  e.stopImmediatePropagation();
  const at = e.composedPath()[0];
  const data = new DataTransfer();
  if (pastes) for (const [type, text] of Object.entries(held)) data.setData(type, text);
  const told = new ClipboardEvent(pastes ? "paste" : e.type, { clipboardData: data, bubbles: true, cancelable: true, composed: true });
  const goesOn = at.dispatchEvent(told);
  // Not within a command of the page's: that one would refuse it.
  const does = (what, text) => document.execCommand(what, false, text) || setTimeout(() => document.execCommand(what, false, text));
  if (pastes) {
    if (goesOn && held["text/plain"]) does("insertText", held["text/plain"]);
    return;
  }
  const taken = {};
  if (goesOn) {
    const text = typeof at.selectionStart === "number" ? at.value.slice(at.selectionStart, at.selectionEnd) : String(getSelection());
    if (!text || at.type === "password") return;
    taken["text/plain"] = text;
    if (e.type === "cut") does("delete");
  } else for (const type of data.types) taken[type] = data.getData(type);
  if (!Object.keys(taken).length) return;
  take(taken);
  kept.set({ held: taken });
};
for (const type of ["copy", "cut", "paste"]) addEventListener(type, own, true);

// A paste already at its key, once the page has had that: it would first
// fetch what the person has, from a program that may take its time.
const key = (e) => {
  if (!e.defaultPrevented && (e.ctrlKey || e.metaKey) && !e.altKey && e.code === "KeyV") own(e);
};
addEventListener("keydown", () => {
  used();
  removeEventListener("keydown", key);
  addEventListener("keydown", key);
}, true);
addEventListener("pointerdown", used, true);
