// The tabs of Meccha's browser by the names the debugging protocol has for
// them. What the protocol itself can do to show a tab also brings the window
// to the front; what stands here does not.
const known = new Map();
// The tabs the person was in since they were last looked at.
const visited = new Set();
// The tab each window shows, and the new ones with the tab they came from.
const shown = new Map();
const fresh = new Set();
const sources = new Map();

async function learn() {
  for (const target of await chrome.debugger.getTargets()) {
    if (target.tabId !== undefined) known.set(target.id, target.tabId);
  }
}

async function tabOf(target) {
  if (!known.has(target)) await learn();
  return known.get(target);
}
const targetOf = async (tab) => {
  const find = () => [...known].find(([, id]) => id === tab)?.[0];
  return find() ?? (await learn(), find());
};

chrome.tabs.onRemoved.addListener((tab) => {
  visited.delete(tab);
  fresh.delete(tab);
  sources.delete(tab);
  for (const [target, id] of known) if (id === tab) known.delete(target);
});

// Whether nobody but Meccha has used the mouse and the keyboard lately. Chrome
// only knows that somebody did.
globalThis.alone = false;

// The title of the window of this browser the person is in, null when they
// are in another program, true where the system does not say. (Chrome itself
// takes a window for focused that asked for it and was not let.)
const waiting = new Map();
let last = 0;
const inFront = () => new Promise((done) => {
  if (!globalThis.mecchaAsks) return done(null);
  waiting.set(++last, done);
  mecchaAsks(JSON.stringify({ front: last }));
});
globalThis.told = (n, title, nobody) => {
  alone = nobody;
  waiting.get(n)?.(title);
  waiting.delete(n);
};

// The tab in front of the person, when somebody has touched the computer in
// the last minute.
async function front(title) {
  if (title === null || alone) return undefined;
  const windows = await chrome.windows.getAll({ populate: true });
  const shows = (w) => w?.tabs?.find((t) => t.active);
  // The system says it first: on a slow computer Chrome does not know yet that
  // its window has the focus. The title says which one it is.
  const tab = shows(windows.find((w) => w.focused) ?? windows.find((w) => named(title, shows(w)?.title)));
  if (!tab || (await chrome.idle.queryState(60)) !== "active") return undefined;
  visited.add(tab.id);
  return tab.id;
}
// Whether that is this one. Those with logins of their own are not among the
// windows here, but their window has the name of the tab it shows.
const named = (window, tab) => typeof window === "string" && !!tab && window.startsWith(tab);
async function isFront(tab) {
  const title = await inFront();
  if ((await front(title)) === tab.id) return true;
  if (alone || !tab.incognito || !tab.active || !named(title, tab.title)) return false;
  visited.add(tab.id);
  return true;
}
chrome.windows.onFocusChanged.addListener(async () => front(await inFront()));

// A tab that a page opens is shown at once. What one of Meccha's opens stays
// behind: the window goes on showing what it showed.
chrome.tabs.query({ active: true }).then((tabs) => tabs.forEach((tab) => shown.set(tab.windowId, tab.id)));
chrome.tabs.onCreated.addListener((tab) => {
  if (tab.active) fresh.add(tab.id);
  if (tab.active && !shown.has(tab.windowId)) shown.set(tab.windowId, tab.id);
});
chrome.webNavigation.onCreatedNavigationTarget.addListener(({ tabId, sourceTabId }) => sources.set(tabId, sourceTabId));
chrome.tabs.onActivated.addListener(async ({ tabId, windowId }) => {
  const before = shown.get(windowId);
  if (before === tabId) return;
  const title = await inFront();
  const from = sources.get(tabId);
  const opened = fresh.delete(tabId) && before !== undefined && globalThis.mecchaAsks && (title === null || (from !== undefined && from !== before));
  if (opened && (await chrome.tabs.update(before, { active: true }).catch(() => null))) return;
  shown.set(windowId, tabId);
  front(title);
});

// The tab a window shows while the work goes on in the others: a press or a
// dialog in the one that is shown brings its window to the front.
const RESTING = chrome.runtime.getURL("resting.html");

// A window to work in, when there is none. Whether it had to be made.
globalThis.room = async () => {
  if ((await chrome.windows.getAll({ windowTypes: ["normal"] })).length) return false;
  await chrome.windows.create({ url: RESTING, focused: false });
  return true;
};

globalThis.rest = async (target, title) => {
  const id = await tabOf(target);
  if (id === undefined) return "gone";
  const tab = await chrome.tabs.get(id);
  if (!tab.active) return "rests";
  const window = await chrome.windows.get(tab.windowId);
  if (title !== null && window.focused) return "theirs";
  // One a page has opened has room for no other tab.
  if (window.type !== "normal") return "apart";
  const tabs = await chrome.tabs.query({ windowId: tab.windowId });
  const resting = tabs.find((t) => (t.url || t.pendingUrl) === RESTING)
    ?? (await chrome.tabs.create({ windowId: tab.windowId, url: RESTING, index: 0, active: false }));
  await chrome.tabs.update(resting.id, { active: true });
  return "rests";
};

// Whether the person is in a tab, or was since it was last looked at; `seen`
// says that it is looked at now, `name` what the tab is called, `nobody` what
// `alone` is.
globalThis.met = async (target, seen, title, name, nobody) => {
  alone = nobody;
  const id = await tabOf(target);
  if (id === undefined) return { here: false, been: false };
  const listed = await chrome.tabs.get(id).then(() => true, () => false);
  const here = listed ? (await front(title)) === id : !alone && named(title, name);
  if (here) visited.add(id);
  const been = visited.has(id);
  if (seen && !here) visited.delete(id);
  return { here, been };
};

chrome.runtime.onMessage.addListener((said, { tab }, answer) => {
  if (!tab) return;
  // Somebody uses this tab: the person, or Meccha (clipboard.js).
  if (said.used) {
    isFront(tab).then(answer);
    return true;
  }
  // A link to a new tab (links.js): opened behind, unless it was the person's
  // click or nobody hears of it. The answer says which.
  if (said.opens) {
    Promise.all([isFront(tab), targetOf(tab.id)]).then(([theirs, source]) => {
      const ours = !theirs && !!globalThis.mecchaAsks;
      if (ours) mecchaAsks(JSON.stringify({ ...said, source }));
      answer(ours);
    }).catch(() => answer(false));
    return true;
  }
});

// What was copied is kept where the scripts in the pages find it.
chrome.storage.session.setAccessLevel({ accessLevel: "TRUSTED_AND_UNTRUSTED_CONTEXTS" });
