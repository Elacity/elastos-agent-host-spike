// A page of its own around one window of an app, for tests that look at such a
// window alone. Home has no such page: it draws every window in its own one
// (capsules/home/browser/gui/desk/screen-here.js), with the same code.
import { fileURLToPath } from "node:url";

export const SCREEN_PAGE = "/test/screen.html";
const FOLDER = new URL("../fixtures/screen-page/", import.meta.url);

/** The file behind such an address, or "" for another address. */
export const screenPageFile = (path) => {
  const name = /^\/test\/((?:screen\.html)|(?:main\.js))$/.exec(path)?.[1];
  return name ? fileURLToPath(new URL(name, FOLDER)) : "";
};
