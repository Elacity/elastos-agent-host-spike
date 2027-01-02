import { UPDATED } from "./update-hop-windows.mjs";

// Small DOM for the installed update journey's window reader. Each call makes fresh windows.
export function fixtureWindows(older = false, first = false) {
  const visible = { checkVisibility() { return !this.hidden; } };
  return [older || first ? "library" : "people", "system"].map((target, index) => {
    const kind = older ? undefined : first ? "screen" : index ? "settings" : "component";
    const rendered = { ...visible, innerText: target };
    const route = first ? "/home/screen?app=" + target : "/apps/" + target + "/";
    const holder = {
      ...visible, tagName: older ? "IFRAME" : "DIV", src: route, contentWindow: older ? {} : null,
      dataset: { frame: kind, route, app: target },
      firstElementChild: { shadowRoot: { querySelector: selector =>
        selector === (first ? ".s-screen:not([aria-busy])" : "main") ? rendered : null } },
      querySelector: selector => selector.includes("data-frame-part") ? rendered : null,
    };
    const win = {
      ...visible, dataset: { target }, active: Boolean(index), x: index * 20, style: { zIndex: String(10 + index) },
      classList: { contains: name => name === "window-active" && win.active },
      getBoundingClientRect() { return { x: this.x, y: 12, width: 500, height: 300 }; },
      holder,
      querySelector(selector) {
        if (selector === (kind === "component" ? ".desk-screen" : ".window-frame")) return this.holder;
        return selector.includes(this.failure) ? visible : null;
      },
    };
    return win;
  });
}

// The published desk lives in its own frame. Its app frames have separate documents.
export function previousDesktop(fault, onNewPage) {
  let windows, looks = 0;
  return {
    locator: () => ({ elementHandles: () => windows.map(({ dataset: { target } }) => ({
      evaluate: read => read({ closest: () => ({ dataset: { target } }) }),
      contentFrame: () => ({ async evaluate(read, app) {
        location.pathname = "/apps/" + target + "/";
        // After the update the frame of System loads again. Then Home stands there and says what to press.
        const about = fault(), again = looks && target === (about === "note_elsewhere" ? "library" : "system");
        const loads = again && (about === "stays_loading" || about === "loads_again" && looks < 4);
        if (loads && looks === 2) throw new Error("Execution context was destroyed, most likely because of a navigation");
        const noted = again && ["loads_again", "noted", "note_elsewhere"].includes(about);
        const innerText = about === "blank_page" && looks ? "" : noted ? `${UPDATED}\n`
          : again && about === "another_note" ? "Home could not load this." : target;
        const own = id => id === "#runtime-update" && !noted && !(again && about === "another_note");
        Object.assign(document, { body: { innerText }, readyState: loads ? "loading" : "complete", querySelector: own });
        return read(app);
      } }),
    })) }),
    evaluate: async (act, mode) => {
      if (onNewPage()) throw new Error("today's page has no frame with a desktop");
      if (mode === "mark" || !document.windowsBefore) {
        windows = fixtureWindows(true);
        looks = 0;
      }
      if (mode === "same") {
        looks++;
        switch (fault()) {
          case "windows_gone": windows = fixtureWindows(true); break;
          case "another_window": windows[1] = { ...fixtureWindows(true)[1], fromBefore: true }; break;
          case "one_window_gone": windows.length = 1; break;
          case "windows_go_later": if (looks > 1) windows = []; break;
          case "windows_hidden": windows[0].hidden = true; break;
          case "empty_frame": windows[0].holder = null; break;
        }
      }
      document.querySelectorAll = () => windows;
      return act(mode);
    },
  };
}
