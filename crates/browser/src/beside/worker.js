// The tabs of Meccha's browser by the names the debugging protocol has for
// them. What the protocol itself can do to show a tab also brings the window
// to the front; what stands here does not.
const known = new Map();
// The tabs the person was in since they were last looked at.
const visited = new Set();

async function learn() {
  for (const target of await chrome.debugger.getTargets()) {
    if (target.tabId !== undefined) known.set(target.id, target.tabId);
  }
}

async function tabOf(target) {
  if (!known.has(target)) await learn();
  return known.get(target);
}

chrome.tabs.onRemoved.addListener((tab) => {
  visited.delete(tab);
  for (const [target, id] of known) if (id === tab) known.delete(target);
});

// The tab in front of the person, when one of these windows is in front and
// somebody has touched the computer in the last minute.
async function front() {
  const window = (await chrome.windows.getAll({ populate: true })).find((w) => w.focused);
  const tab = window?.tabs?.find((t) => t.active);
  if (!tab || (await chrome.idle.queryState(60)) !== "active") return undefined;
  visited.add(tab.id);
  return tab.id;
}
chrome.windows.onFocusChanged.addListener(front);
chrome.tabs.onActivated.addListener(front);

// The tab a window shows while the work goes on in the others: a press or a
// dialog in the one that is shown brings its window to the front.
const RESTING = chrome.runtime.getURL("resting.html");

// A window to work in, when there is none. Whether it had to be made.
globalThis.room = async () => {
  if ((await chrome.windows.getAll({ windowTypes: ["normal"] })).length) return false;
  await chrome.windows.create({ url: RESTING, focused: false });
  return true;
};

globalThis.rest = async (target) => {
  const id = await tabOf(target);
  if (id === undefined) return "gone";
  const tab = await chrome.tabs.get(id);
  if (!tab.active) return "rests";
  if ((await chrome.windows.get(tab.windowId)).focused) return "theirs";
  const tabs = await chrome.tabs.query({ windowId: tab.windowId });
  const resting = tabs.find((t) => (t.url || t.pendingUrl) === RESTING)
    ?? (await chrome.tabs.create({ windowId: tab.windowId, url: RESTING, index: 0, active: false }));
  await chrome.tabs.update(resting.id, { active: true });
  return "rests";
};

// Make a tab the one its window shows, for a picture of it. In the window the
// person has in front nothing is turned under their hands: there the tab gets
// a window of its own.
globalThis.pick = async (target) => {
  const id = await tabOf(target);
  if (id === undefined) return "gone";
  const tab = await chrome.tabs.get(id);
  if (tab.active) return "shown";
  if ((await chrome.windows.get(tab.windowId)).focused) {
    await chrome.windows.create({ tabId: id, focused: false });
    return "moved";
  }
  await chrome.tabs.update(id, { active: true });
  return "picked";
};

// Whether the person is in a tab, or was since it was last looked at; `seen`
// says that it is looked at now.
globalThis.met = async (target, seen) => {
  const id = await tabOf(target);
  if (id === undefined) return { here: false, been: false };
  const here = (await front()) === id;
  const been = visited.has(id);
  if (seen && !here) visited.delete(id);
  return { here, been };
};
