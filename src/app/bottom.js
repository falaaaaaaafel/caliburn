// Does this page need its lower edge? Runs in Caliburn's own world of the page; `true` when the
// address bar must not lie over it.
(() => {
  const root = document.scrollingElement || document.documentElement;
  if (!root || !document.body) return false;
  const style = (e) => getComputedStyle(e);
  // It does not scroll as a whole, like a chat or a map: whatever is at the bottom stays there.
  // `SPARE` is what the page has less of while it is docked, so that docking does not undo itself.
  if (root.scrollHeight <= innerHeight + SPARE || [root, document.body].some((e) => /hidden|clip/.test(style(e).overflowY))) return true;
  // It scrolls, but something is fixed to the bottom: a notice about cookies, a player.
  return [0.3, 0.5, 0.7].some((x) => {
    for (let e = document.elementFromPoint(innerWidth * x, innerHeight - 24); e && e !== document.body && e !== root; e = e.parentElement || e.getRootNode().host) {
      if (/fixed|sticky/.test(style(e).position)) return e.getBoundingClientRect().height < innerHeight * 0.8;
    }
    return false;
  });
})()
