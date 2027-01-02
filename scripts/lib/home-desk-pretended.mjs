// For tests of Home's page that run it in Node with a page that they pretend: the
// place of the desktop is their own element "#active-shell-frame", which has the
// window that they give it, and the view of the Desktop is quiet. Import this before
// Home's page. The desktop is called by `deskToken`, or by the name that a test sets.
import { registerHooks } from "node:module";

export const deskToken = "gui-token";
/** What Home answers to the start of the view. */
export const VIEW = Object.freeze({ target: "home-desk", title: "Desktop", attach_kind: "component", role: "shell",
  launch_status: "launched", capsule_id: "home-desk", route: "" });
const STAND_INS = {
  "home-desk-stage.js": `export const deskRoute = (origin) => "/home/desktop?" + new URLSearchParams({ home_origin: origin })
      + "#home_token=" + (globalThis.pretendedDeskToken || ${JSON.stringify(deskToken)});
    export const createDeskStage = () => document.querySelector("#active-shell-frame");`,
  "home-desk-relay.js": `export const createDeskRelay = () => ({ show() {}, hide() {}, tell: async () => ({ ok: true }) });`,
};
registerHooks({
  resolve(name, about, next) {
    const file = Object.keys(STAND_INS).find((one) => name.replace(/\?.*$/, "").endsWith(`/${one}`));
    return file ? { shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(STAND_INS[file])}` } : next(name, about);
  },
});
