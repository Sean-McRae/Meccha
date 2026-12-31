// A link that opens a new tab would bring its window in front of the person.
// Meccha opens it instead, behind. The page has its click first, and sees
// nothing of this.
const click = (e) => {
  if (!e.isTrusted || e.defaultPrevented || e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  const link = e.composedPath().find((n) => n instanceof HTMLAnchorElement || n instanceof HTMLAreaElement);
  if (!link || !/^https?:$/.test(link.protocol) || link.hasAttribute("download")) return;
  // One whose page wants to talk to this one is left to Chrome.
  const target = link.target || document.querySelector("base[target]")?.target || "";
  if (target.toLowerCase() !== "_blank" || link.relList.contains("opener") || !chrome.runtime?.id) return;
  e.preventDefault();
  // Where it came from, as far as the page lets that be told.
  const policy = link.relList.contains("noreferrer") ? "no-referrer"
    : link.referrerPolicy || document.querySelector("meta[name=referrer i]")?.content || "";
  chrome.runtime.sendMessage({ opens: link.href, from: location.href, policy });
};
// Heard last, also behind what the page has added meanwhile.
addEventListener("click", () => {
  removeEventListener("click", click);
  addEventListener("click", click);
}, true);
