import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// A person writes in one window, looks at another and comes back. Typing on
// must not close anything. The shell is Home's own, the keys are real keys;
// only the two apps in the windows are a fixture.
const root = new URL("../capsules/home-gui/browser/", import.meta.url);
const types = { ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png" };

async function serve() {
  const template = await readFile(new URL("home-gui-template.html", root), "utf8");
  const page = `<!doctype html><link rel="stylesheet" href="/apps/home-gui/elastos-ui.css"><link rel="stylesheet" href="/apps/home-gui/style.css">${template}<script type="module">
    import * as core from "/apps/home-gui/shell-core.js?v=home-20261101d";
    import * as windows from "/apps/home-gui/shell-windows.js?v=home-20261101d";
    import * as keyboard from "/apps/home-gui/shell-keyboard.js?v=home-20261101d";
    import * as spotlight from "/apps/home-gui/shell-spotlight.js?v=home-20261101d";
    for (const node of document.querySelectorAll("[data-home-gui-hidden-by-host]")) { node.hidden = false; node.inert = false; }
    core.shellState.currentSummary = { targets: [
      { target: "letters", title: "Letters", window_policy: "hybrid" }, { target: "pictures", title: "Pictures", window_policy: "hybrid" }] };
    let serial = 0;
    windows.configureWindowHooks({ clearIdentitySurface() {}, refreshLauncherIfVisible() {}, hideLauncher() {}, renderDesktop() {},
      renderTaskbar() {}, updateTaskbarState() {}, syncMenubar() {},
      launchTarget: async (target) => ({ target, title: target === "letters" ? "Letters" : "Pictures", attach_kind: "iframe",
        launch_status: "launched", route: "/app/?home_origin=" + encodeURIComponent(location.origin) + "#home_token=" + (serial += 1) }) });
    core.shellState.homeGuiMounted = true;
    keyboard.bindShellKeyboard();
    spotlight.bindSpotlight();
    window.shell = { core, windows, spotlight };
  </script>`;
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    const html = (body) => response.writeHead(200, { "content-type": "text/html" }).end(body);
    if (pathname === "/") return html(page);
    if (pathname === "/app/") return html("<!doctype html><textarea aria-label='Message'></textarea>");
    try {
      const file = await readFile(new URL(pathname.replace("/apps/home-gui/", ""), root));
      response.writeHead(200, { "content-type": types[extname(pathname)] || "application/octet-stream" }).end(file);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  return server;
}

// Letters holds a half-written message, and Pictures stands in front of it.
async function openHome(t) {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  t.after(() => browser.close());
  const server = await serve();
  t.after(async () => { server.closeAllConnections(); await new Promise((done) => server.close(done)); });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.setDefaultTimeout(10000);
  await page.clock.install();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.waitForFunction(() => Boolean(window.shell));
  const frame = (name) => page.locator(`.window[data-target="${name}"]`);
  const message = page.frameLocator('iframe[title="Letters"]').getByLabel("Message");
  await page.evaluate(() => window.shell.windows.openTarget("letters"));
  await message.click();
  await page.keyboard.type("Dear");
  await page.evaluate(() => window.shell.windows.openTarget("pictures"));
  await page.locator('.window-active[data-target="pictures"]').waitFor();
  // A window just opened holds its Close for a while. That time is over.
  await page.clock.runFor(5000);
  return { page, frame, message };
}

const waysBack = {
  "the Dock": (page) => page.evaluate(() => window.shell.windows.openTarget("letters")),
  "the key for the next window": (page) => page.keyboard.press("Control+Backquote"),
  "Spotlight": async (page) => {
    await page.keyboard.press("Control+Space");
    await page.keyboard.type("Letters");
    await page.locator("#spotlight [aria-selected='true']", { hasText: "Letters" }).waitFor();
    await page.keyboard.press("Enter");
  },
};

for (const [way, comeBack] of Object.entries(waysBack)) {
  test(`typing on after coming back with ${way} leaves the window open`, async (t) => {
    const { page, frame, message } = await openHome(t);
    await comeBack(page);
    await page.locator('.window-active[data-target="letters"]').waitFor();
    await page.clock.runFor(5000);
    await page.keyboard.type("Mother how are you");
    await page.keyboard.press("Enter");
    assert.equal(await frame("letters").count(), 1, "Letters is still open");
    assert.equal(await message.inputValue(), "Dear", "the message is still there");
    assert.equal(await frame("pictures").count(), 1, "Pictures is still open");
  });
}

test("the keyboard closes the window that it chose, and not the one behind it", async (t) => {
  const { page, frame, message } = await openHome(t);
  await frame("pictures").locator("[data-action='close']").focus();
  await page.keyboard.press("Space");
  await frame("pictures").waitFor({ state: "detached" });
  await page.locator('.window-active[data-target="letters"]').waitFor();
  await page.clock.runFor(5000);
  await page.keyboard.press("Space");
  await page.keyboard.press("Enter");
  assert.equal(await frame("letters").count(), 1, "Letters is still open");
  assert.equal(await message.inputValue(), "Dear", "the message is still there");
  // One Tab reaches Close, for a person who wants it.
  await page.keyboard.press("Tab");
  await page.keyboard.press("Space");
  await frame("letters").waitFor({ state: "detached" });
});

test("bringing a window forward does not move the desktop", async (t) => {
  const { page, frame } = await openHome(t);
  await frame("letters").evaluate((node) => {
    node.dataset.maximized = "false";
    Object.assign(node.style, { left: "900px", top: "600px", width: "800px", height: "500px" });
  });
  await waysBack["the Dock"](page);
  await page.locator('.window-active[data-target="letters"]').waitFor();
  assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll("html, body, main, #desktop")]
    .map((node) => [node.scrollLeft, node.scrollTop])), [[0, 0], [0, 0], [0, 0], [0, 0]]);
});
