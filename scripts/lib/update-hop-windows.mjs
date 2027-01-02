// Runs in the desktop. Keep references and launch addresses in this document only. A reload creates new
// elements and new runs, so compare the visible app, window type, bounds and stacking order across documents.
export function windowsOfToday(mode) {
  if (mode === "restore" && document.windowsBefore) return null;
  const visible = node => node?.checkVisibility({ visibilityProperty: true, opacityProperty: true });
  const open = [...document.querySelectorAll("section.window")].filter(visible)
    .sort((a, b) => Number(a.style.zIndex) - Number(b.style.zIndex));
  const active = one => one.classList.contains("window-active");
  if (!open.length || open.filter(active).length !== 1) return null;
  const nodes = [], windows = [];
  for (const one of open) {
    const { target } = one.dataset;
    const frame = one.querySelector(".window-frame");
    const holder = frame || one.querySelector(".desk-screen");
    if (!target || !visible(holder) || one.querySelector(".desk-note, .home-settings-failed, .window-error:not([hidden])")) return null;
    const route = holder.dataset.route || holder.src;
    let kind = holder.dataset.frame;
    let content;
    if (!frame) {
      if (holder.dataset.app !== target) return null;
      kind = "component";
      content = holder.querySelector('[data-frame-part="body"]');
    } else {
      if (!route) return null;
      const url = new URL(route, "http://home");
      if (holder.tagName === "IFRAME") {
        if (!holder.contentWindow || !url.pathname.startsWith(`/apps/${target}/`)) return null;
        kind = "iframe";
      } else {
        const root = holder.firstElementChild?.shadowRoot;
        if (kind === "settings" && target === "system" && url.pathname === "/apps/system/") {
          if (root?.querySelector(".system-error:not([hidden]), .system-start-failed:not([hidden])")) return null;
          content = root?.querySelector("main");
        } else if (kind === "screen" && url.pathname === "/home/screen" && url.searchParams.get("app") === target
          && !root?.querySelector(".s-stand")) {
          content = root?.querySelector(".s-screen:not([aria-busy])");
        } else return null;
      }
    }
    if (kind !== "iframe" && (!visible(content) || !content.innerText.trim())) return null;
    nodes.push([one, holder, route, holder.firstElementChild]);
    const { x, y, width, height } = one.getBoundingClientRect();
    if (!(width > 0 && height > 0)) return null;
    windows.push({ target, kind, active: active(one), x, y, width, height });
  }
  if (mode === "mark") document.windowsBefore = nodes;
  else if (mode === "same" || document.windowsBefore) {
    const saved = document.windowsBefore;
    if (saved?.length !== nodes.length || nodes.some((row, i) => row.some((node, j) => node !== saved[i][j]))) return null;
  }
  return windows;
}

// What Home says in the frame of an earlier release's System, which loads that frame again after the update: nothing of
// today stands in a frame (reload_home in browser_capsules.rs). It is the only page that may take System's place there.
export const UPDATED = "Home was updated. Press Reload above, or load Home in your browser again.";

// A sandboxed frame can report a load even on an error page. Read the actual child document through its frame. "loading": the
// very same windows are there, and the page in one of them is on its way. Only a look at the open page ("same") says so.
export async function readWindows(desktop, mode) {
  if (!desktop) return null;
  const windows = await desktop.evaluate(windowsOfToday, mode);
  if (!windows?.length) return null;
  const pages = windows.filter(one => one.kind === "iframe");
  if (pages.length) {
    const holders = await desktop.locator("section.window:visible iframe.window-frame:visible").elementHandles();
    if (holders.length !== pages.length) return null;
    for (const holder of holders) {
      const frame = await holder.contentFrame();
      const target = await holder.evaluate(node => node.closest("section.window").dataset.target);
      const read = frame && await frame.evaluate(([app, note]) => {
        if (document.readyState !== "complete") return "loading";
        const words = document.body.innerText.trim();
        return location.pathname.startsWith(`/apps/${app}/`) && Boolean(words)
          && !document.querySelector(".window-error, .home-settings-failed, .system-start-failed:not([hidden])")
          && (app === "system" ? Boolean(document.querySelector("#runtime-update")) || words === note : words !== note);
      }, [target, mode === "same" ? UPDATED : null]).catch(error => {
        if (/Execution context was destroyed|Cannot find context with specified id/.test(error.message)) return "loading";
        throw error;
      });
      if (read === "loading" && mode === "same") return read;
      if (read !== true) return null;
    }
  }
  return windows;
}

export function restored(before, after, cutover = false) {
  if (!before?.length) return false;
  // The published desktop started Library and System in frames. The same icons now open sealed screens.
  const wanted = cutover ? before.map(one => one.kind === "iframe" && ["library", "system"].includes(one.target)
    ? { ...one, kind: "screen" } : one) : before;
  return JSON.stringify(wanted) === JSON.stringify(after);
}
