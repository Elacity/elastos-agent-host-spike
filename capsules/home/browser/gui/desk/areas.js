// The parts of Home by keyboard: F6 goes from the bar to an open panel, the app
// in front, the Dock and the icons (or the start screen of a phone), and round
// again; Shift+F6 goes back. Each part remembers its last place. Inside the bar
// and the Dock the arrow keys go from button to button, beside Tab.
import "../words.js";
import { FRAMES, frameOf } from "./frames.js";

const BAR_PLACES = ".toolbar-btn, .toolbar-menu-title, .toolbar-clock, .home-reminder button";
const DOCK_PLACES = ".taskbar-item, .taskbar-window-count";
const REACHABLE = "a[href], button, input, select, textarea, iframe, [tabindex='0']";

const usable = (node) => Boolean(node) && !node.disabled && !node.closest("[inert], [hidden]") && node.checkVisibility?.() !== false;
const firstIn = (root, selector) => [...(root?.querySelectorAll(selector) || [])].find(usable) || null;

export function createAreas({ root, doc = document, view = window }) {
  const last = new Map();
  const dock = () => root.querySelector(".desk-dock-row");
  const inPanel = (node) => firstIn(node, "input") || firstIn(node, REACHABLE) || node;
  // In the order in which they stand on the screen.
  const areas = [
    { name: "bar", at: () => root.querySelector(".toolbar"), first: (node) => firstIn(node, BAR_PLACES) },
    { name: "panel",
      at: () => [...root.querySelectorAll(".desk-panel-layer:not([data-leaving]) > .desk-panel")].at(-1)
        || root.querySelector(".desk-rail[data-shown='true']"),
      first: (node) => firstIn(node, FRAMES) || inPanel(node) },
    { name: "app", at: () => root.querySelector(".window.window-active:not(.hidden)"),
      first: (node) => firstIn(node, FRAMES) || firstIn(node.querySelector(".window-body"), REACHABLE) || node },
    { name: "dock", at: dock, first: (node) => firstIn(node, DOCK_PLACES) },
    { name: "icons", at: () => root.querySelector(".desktop-shortcuts"), first: (node) => (node.querySelector(".desktop-shortcut") ? node : null) },
    { name: "home", at: () => root.querySelector(".desk-home"), first: (node) => firstIn(node, ".phone-home-app, button") },
  ];

  function go(node) {
    if (!node) return false;
    // The key may have been pressed inside an app: the mark comes all the same.
    if (view.elastosKeyboard) view.elastosKeyboard.go(node);
    else node.focus({ preventScroll: true });
    return node.contains(doc.activeElement);
  }

  function move(delta) {
    const here = doc.activeElement;
    const there = areas.map((area) => ({ ...area, node: area.at() })).filter(({ node }) => usable(node));
    if (there.length === 0) return false;
    let at = there.findIndex(({ node }) => node.contains(here));
    // The window itself has the keyboard, or its title bar: the app is one step on.
    if (at >= 0 && there[at].name === "app" && !frameOf(here) && !here?.closest?.(".window-body") && delta > 0) at -= 1;
    // A button can go with the press on it, and the keyboard with the button. The person is still in that app.
    if (at < 0 && (!here || here === doc.body)) at = there.findIndex(({ name }) => name === "app");
    if (at < 0 && delta < 0) at = 0;
    for (let step = 1; step <= there.length; step += 1) {
      const area = there[(((at + delta * step) % there.length) + there.length) % there.length];
      const before = last.get(area.name);
      if (go(before && area.node.contains(before) && usable(before) ? before : area.first(area.node))) return true;
    }
    return false;
  }

  doc.addEventListener("focusin", (event) => {
    const area = areas.find(({ at }) => at()?.contains(event.target));
    // Of a window the app is the place, not its title bar.
    if (area && (area.name !== "app" || event.target.closest(".window-body"))) last.set(area.name, event.target);
  });

  // Safari gives a button that is pressed no keyboard. It is the last place all the same.
  root.addEventListener("click", (event) => {
    const [name, places] = event.target.closest(".toolbar") ? ["bar", BAR_PLACES] : event.target.closest(".desk-dock-row") ? ["dock", DOCK_PLACES] : [];
    const node = name && event.target.closest(places);
    if (node) last.set(name, node);
  });

  // Arrow keys inside the bar, the Dock and the dots of a phone's pages. An open
  // menu has the arrows first.
  doc.addEventListener("keydown", (event) => {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key) || event.defaultPrevented
      || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const here = event.target;
    const [node, places] = here.closest?.(".toolbar") ? [here.closest(".toolbar"), BAR_PLACES]
      : here.closest?.(".desk-dock-row") ? [dock(), DOCK_PLACES]
        : here.closest?.(".desk-home-dots") ? [here.closest(".desk-home-dots"), ".desk-home-dot"] : [];
    if (!node || !here.matches(places)) return;
    const all = [...node.querySelectorAll(places)].filter(usable);
    const at = all.indexOf(here);
    const side = event.key === "ArrowRight" ? 1 : -1;
    // The Dock keeps its order in every language.
    const step = places === DOCK_PLACES ? side : elastosWords.along(side);
    const next = event.key === "Home" ? all[0] : event.key === "End" ? all.at(-1) : all[(at + step + all.length) % all.length];
    if (!next || next === here) return;
    event.preventDefault();
    next.focus({ preventScroll: true });
    // A dot is a page: the keyboard chooses as it goes.
    if (places === ".desk-home-dot") next.click();
  });

  return { move };
}
