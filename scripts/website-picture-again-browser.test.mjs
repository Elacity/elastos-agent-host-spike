// The window of Browser in a real browser, while Home does not answer for a
// moment. A browser keeps a failed look at a module, so "Try again" has to ask
// under an address of its own. A stand-in for import() cannot show that.
import assert from "node:assert/strict";
import test from "node:test";
import { element, serve } from "./lib/app-screen-fixture.mjs";
import { windowTestOptions } from "./lib/walletconnect-window-resources.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const playwright = await importProductSmokePlaywright();
const SCREEN = "/apps/home/gui/screen/";

/** A page with windows of Browser. While `home.away`, it does not get this one file. */
async function browserWindows(t, engine, file) {
  const home = { away: true, asked: 0 };
  const { server, origin } = await serve(async ({ url, send }) => {
    if (url.pathname === "/window") send(200, "<!doctype html><title>Browser</title><main></main>", "text/html");
    else if (url.pathname !== SCREEN + file) return false;
    else {
      home.asked += 1;
      if (!home.away) return false;
      send(503, "");
    }
    return true;
  });
  t.after(() => {
    server.closeAllConnections();
    return new Promise((done) => server.close(done));
  });
  const browser = await playwright[engine].launch({ ...(engine === "chromium" ? productSmokeLaunchOptions() : { headless: true }), timeout: 30_000 });
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(15_000);
  await page.goto(`${origin}/window`);
  const website = element("picture", "surface", { label: "One", shows: "browser:one" });
  const open = () => page.evaluate(async (shown) => {
    const { createPainter } = await import("/apps/home/gui/screen/paint.js");
    const root = document.querySelector("main").appendChild(document.createElement("section"));
    createPainter(root, {
      app: "browser", over: document.createElement("aside"), width: () => "wide", seen: () => ({ front: true }),
      layers: { ends: () => () => {}, open() {}, close() {} }, menus: { open() {}, close() {} },
      drawn: () => 1, did: async () => {}, bring() {}, tell() {}, write: async () => {}, service: () => new Promise(() => {}),
    }).apply({ order: [shown.id], elements: [shown] });
  }, website);
  return {
    home, page, open,
    again: page.getByRole("button", { name: "Try again" }),
    note: page.locator(".service-display-note"),
    video: (at) => page.locator("section").nth(at).locator("video").waitFor({ state: "attached" }),
  };
}

for (const engine of ["chromium", "webkit"]) {
  test(`${engine}: what draws a website comes after "Try again", and once for all windows`, windowTestOptions(engine, 60_000), async (t) => {
    const { home, open, again, note, video } = await browserWindows(t, engine, "service-display.js");
    await open();
    await again.waitFor();
    assert.equal(await note.textContent(), "The picture did not come back.");
    // Home is still away at the first press.
    await again.click();
    await again.waitFor();
    home.away = false;
    await again.click();
    await video(0);
    assert.equal(await again.count(), 0);
    const enough = home.asked;
    await open();
    await video(1);
    assert.equal(home.asked, enough, "a second window brought it once more");
  });

  test(`${engine}: a late file of Home comes with the next press after it did not`, windowTestOptions(engine, 60_000), async (t) => {
    const { home, page } = await browserWindows(t, engine, "browser-input.js");
    await page.evaluate(async () => {
      const { lateFile } = await import("/apps/home/home-later-part.js");
      window.file = lateFile((again) => import(`/apps/home/gui/screen/browser-input.js?v=1${again}`));
    });
    const press = () => page.evaluate(() => window.file().then((it) => typeof it.selkiesMessagesForInput, () => "nothing"));
    assert.deepEqual([await press(), await press(), home.asked], ["nothing", "nothing", 2]);
    home.away = false;
    assert.deepEqual([await press(), await press(), home.asked], ["function", "function", 3]);
  });

  test(`${engine}: a part of it that did not come needs a new load of Home, and the window says so`, windowTestOptions(engine, 60_000), async (t) => {
    const { home, page, open, again, note, video } = await browserWindows(t, engine, "browser-input.js");
    await open();
    await again.waitFor();
    assert.equal(await note.textContent(), "The picture did not come back. Reload Home and try again.");
    home.away = false;
    await page.reload();
    await open();
    await video(0);
  });
}
