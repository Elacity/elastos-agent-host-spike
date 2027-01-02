// The drawer lives in the panel, including when the desktop gives it a narrow window.
import { FORM_FACTORS, measuredFormFactor } from "../gui/shell-form-factor.js?v=home-20261101d";

export function bindDrawer(root, signal) {
  const panel = root.querySelector(".home-system");
  const toggle = root.querySelector(".sidebar-toggle");
  const drawer = root.querySelector("[data-el-drawer]");
  const room = root.querySelector("[data-el-drawer-room]");
  const search = drawer.querySelector("input");
  const home = panel.ownerDocument.documentElement;
  let open = false;

  function show(next) {
    open = next;
    const state = open ? "open" : "closed";
    drawer.dataset.elDrawerState = room.dataset.elDrawerState = state;
    toggle.setAttribute("aria-expanded", String(open));
    drawer.inert = !open;
    if (open) search.focus({ preventScroll: true });
    else toggle.focus({ preventScroll: true });
  }

  function close() {
    if (!open) return false;
    show(false);
    return true;
  }

  function layout() {
    panel.dataset.elTheme = home.dataset.elTheme || "dark";
    // Home's page has no mark for a phone on its root. A large phone held sideways
    // is one too, although there is room for the list.
    const phone = measuredFormFactor(panel.ownerDocument.defaultView) === FORM_FACTORS.phone || panel.clientWidth < 768;
    if (phone === (panel.dataset.elFormFactor === "phone")) return;
    if (phone) {
      const inDrawer = drawer.contains(root.activeElement);
      panel.dataset.elFormFactor = "phone";
      toggle.setAttribute("aria-controls", drawer.id);
      toggle.setAttribute("aria-expanded", "false");
      drawer.dataset.elDrawerState = room.dataset.elDrawerState = "closed";
      drawer.inert = true;
      if (inDrawer) toggle.focus({ preventScroll: true });
    } else {
      const onToggle = root.activeElement === toggle;
      open = false;
      delete panel.dataset.elFormFactor;
      delete drawer.dataset.elDrawerState;
      delete room.dataset.elDrawerState;
      drawer.inert = false;
      toggle.removeAttribute("aria-controls");
      toggle.removeAttribute("aria-expanded");
      if (onToggle) search.focus({ preventScroll: true });
    }
  }

  toggle.addEventListener("click", () => show(!open), { signal });
  room.addEventListener("click", (event) => {
    if (!close()) return;
    event.preventDefault();
    event.stopPropagation();
  }, { capture: true, signal });
  root.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || event.isComposing || root.querySelector("dialog[open]")) return;
    if (event.key === "Escape" || (event.key === "Enter" && event.target === search)) {
      if (!close()) return;
      event.preventDefault();
      event.stopPropagation();
    }
  }, { signal });
  const size = new ResizeObserver(layout);
  const preferences = new MutationObserver(layout);
  size.observe(panel);
  preferences.observe(home, { attributeFilter: ["data-el-theme"] });
  // A window that keeps its size on a screen that became lower tells nothing by itself.
  panel.ownerDocument.defaultView.addEventListener("resize", layout, { signal });
  signal.addEventListener("abort", () => {
    size.disconnect();
    preferences.disconnect();
  }, { once: true });
  layout();
  const entry = drawer.inert ? toggle : search;
  entry.focus({ preventScroll: true });
  return { close };
}
