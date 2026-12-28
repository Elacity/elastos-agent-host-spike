// What lies under another window is not seen, and Chat and Inbox call no message
// read there. Home tells each app; real desktop, real browser.
import assert from "node:assert/strict";
import test from "node:test";
import { startHome } from "./lib/home-desktop-fixture.mjs";

test("Home tells an app that another window or a panel covers it, and when that ends", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const visitor = await home.visit();
  const page = await visitor.open("people");
  await page.evaluate(() => {
    addEventListener("message", ({ data }) => {
      if (data?.type === "elastos:shell-layout") window.seen = data.layout.visible;
    });
    parent.postMessage({ type: "elastos:shell-layout", request: true }, "*");
  });
  const seen = (expected) => page.waitForFunction((expected) => window.seen === expected, expected);
  await seen(true);

  await visitor.open("library");
  await seen(false);
  // Pulled aside, the window below can be read again without a press on it.
  const move = (place) => visitor.windowOf("library").evaluate((node, place) => Object.assign(node.style, place), place);
  await move({ left: "900px" });
  await seen(true);
  await move({ left: "0px", width: "1400px" });
  await seen(false);
  await visitor.press("library", "minimize");
  await seen(true);

  // A panel of Home's own page lies over the desktop, which cannot see it itself.
  const panel = (covered) => visitor.page.evaluate((covered) => document.querySelector("#active-shell-frame")
    .contentWindow.postMessage({ type: "home:gui-command", command: "covered", covered }, "*"), covered);
  await panel(true);
  await seen(false);
  await panel(false);
  await seen(true);
  await visitor.noErrors();
});
