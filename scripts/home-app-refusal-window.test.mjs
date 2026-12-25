import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// What a person reads in the window when an app does not open. The page is
// Home's own; only the answer to the launch is a fixture.
const root = new URL("../capsules/home-gui/browser/", import.meta.url);
const types = { ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png" };
const visitors = "Visitors cannot open installed apps on this Home.";
const advice = "The files of this app now carry another publisher's signature. Get the app again from the publisher with the key ab12-cd34. Your saved data is still there.";
const leftRunning = "Runtime gave no answer for 120 seconds. It was left running, and so were the open apps. Try again in a moment. If this goes on, save your work and restart Home.";

async function serve() {
  const template = await readFile(new URL("home-gui-template.html", root), "utf8");
  const page = `<!doctype html><link rel="stylesheet" href="/apps/home-gui/style.css">${template}<script type="module">
    import * as core from "/apps/home-gui/shell-core.js?v=home-20261101d";
    import * as windows from "/apps/home-gui/shell-windows.js?v=home-20261101d";
    for (const node of document.querySelectorAll("[data-home-gui-hidden-by-host]")) { node.hidden = false; node.inert = false; }
    core.shellState.currentSummary = { targets: [{ target: "notes-app", title: "Notes App" }] };
    windows.configureWindowHooks({ clearIdentitySurface() {}, refreshLauncherIfVisible() {}, hideLauncher() {}, renderDesktop() {},
      renderTaskbar() {}, updateTaskbarState() {}, syncMenubar() {},
      launchTarget: async (target) => ({ target, title: target, attach_kind: "component", ...window.answer }) });
    window.windows = windows;
  </script>`;
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (pathname === "/") return response.writeHead(200, { "content-type": "text/html" }).end(page);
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

async function startWindowTest(t, launch, listen = serve) {
  let browser;
  try {
    browser = await launch();
  } catch (cause) {
    throw new Error(`Home needs a Playwright test browser. Chromium could not start. ${cause.message}`, { cause });
  }
  t.after(() => browser.close());
  const server = await listen();
  t.after(async () => {
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  });
  return { browser, server };
}

test("a missing test browser fails before the window server listens", async (t) => {
  let listened = false;
  const listen = () => { listened = true; };
  const launch = async () => { throw new Error("Executable missing"); };
  await assert.rejects(startWindowTest(t, launch, listen), {
    message: "Home needs a Playwright test browser. Chromium could not start. Executable missing",
  });
  assert.equal(listened, false);
});

test("the window tells the owner how to get an app back, and hides technical causes", async (t) => {
  const { browser, server } = await startWindowTest(t, () => requireProductSmokePlaywright().chromium.launch({ headless: true }));
  for (const [answer, expected] of [
    [{ launch_status: "publisher_changed", launch_detail: advice }, advice],
    [{ launch_status: "closed_to_visitors", launch_detail: visitors }, visitors],
    [{ launch_status: "failed", launch_detail: "app_worker_unavailable:" },
      "Home could not start the program that runs apps. The disk may be full, or a file of Home was changed."],
    [{ launch_status: "failed", launch_detail: "v2 resident cap" },
      "This Home is already running as many apps as it can. Try again later."],
    [{ launch_status: "failed", launch_detail: "app_too_large:" }, "This app is too large to open."],
    [{ launch_status: "failed", launch_detail: "app_not_prepared:" },
      "This app could not be prepared. Open it again."],
    [{ launch_status: "runtime_left_running", launch_detail: leftRunning }, leftRunning],
    [{ launch_status: "failed", launch_detail: "runtime launch failed (400): bundle_store_io" },
      "Runtime refused to open this app."],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    page.setDefaultTimeout(10000);
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => Boolean(window.windows));
    await page.evaluate((value) => { window.answer = value; window.windows.openTarget("notes-app"); }, answer);
    const copy = page.locator(".window-error-copy");
    await copy.waitFor();
    assert.equal(await page.locator(".window-error-title").innerText(), "Could not open Notes App");
    assert.equal(await copy.innerText(), expected);
    const cut = await copy.evaluate((node) => node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1);
    assert.equal(cut, false, "the sentence is cut off");
    if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/refusal-${answer.launch_status}.png` });
    await page.close();
  }
});
