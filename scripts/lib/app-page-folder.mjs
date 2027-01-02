import { existsSync } from "node:fs";
import { checkArtifacts } from "../check-chat-ui-artifacts.mjs";

// Where the files behind `/apps/<name>/` are, for tests that serve them. Home's own page of System is a part of Home
// (gateway_home_page.rs), and System itself is a sealed app without a page. The icons of such an app are its own.
// These sealed apps used to have pages. The pages they had stay for the tests of what Home does around a page.
export const FORMER_PAGES = ["chat-room", "inbox", "library", "marketplace", "assistant"];
export const pageFolder = (app) => {
  if (FORMER_PAGES.includes(app)) return `scripts/fixtures/former-pages/${app}/browser`;
  return app === "system" ? "capsules/home/browser/settings" : `capsules/${app}/browser`;
};
// One file of that folder. The program of a former page lies there as `.wasm.fixture`, so that no build takes it for its own.
export const pageFile = (app, name) => {
  if (app === "chat-room" && ["chat_room_ui.js", "chat_room_ui_bg.wasm"].includes(name)) checkArtifacts();
  return `${pageFolder(app)}/${name || "index.html"}${FORMER_PAGES.includes(app) && name?.endsWith(".wasm") ? ".fixture" : ""}`;
};
const hasNoPage = (app) => existsSync(new URL(`../../capsules/${app}/icons`, import.meta.url));
export const iconFolder = (app) => FORMER_PAGES.includes(app)
  ? `capsules/${app}/${app === "chat-room" ? "app" : "sealed"}/icons`
  : hasNoPage(app) ? `capsules/${app}/icons` : `capsules/${app}/browser/icons`;

/** The address at which Home opens an app. Its room takes only the sealed Assistant, whose screen Home draws itself.
 * What stands behind that address in a test is a stand-in like the page of every other app. */
export const appRoute = (app, { open_run: run = "one", ...query } = {}) => {
  const asked = new URLSearchParams(app === "assistant" ? { app, run, ...query } : query);
  return `/apps/${app === "assistant" ? "home/gui/screen.html" : `${app}/`}${asked.size ? `?${asked}` : ""}`;
};
/** The app and the file that such an address names. */
export const appAndFile = (url) => url.pathname === "/apps/home/gui/screen.html" && url.searchParams.get("app") === "assistant"
  ? ["assistant", ""] : (/^\/apps\/([a-z0-9-]+)\/(.*)$/.exec(url.pathname) || []).slice(1);
/** Such a stand-in: a field for a question and a button, large enough for a finger. */
export const roomPage = `<!doctype html><html lang="en" data-screen="shown"><meta name="viewport" content="width=device-width"><title>Assistant</title>
<style>body{margin:24px;font:16px system-ui}input,button{box-sizing:border-box;min-height:48px;font:16px system-ui}</style>
<input aria-label="Your question"> <button type="button">Send the question</button></html>`;
