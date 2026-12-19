import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire, registerHooks } from "node:module";
import test from "node:test";
import { STATE_WAIT_MS, waitForBrowserState } from "./lib/browser-state-fixture.mjs";
import { runInNewContext } from "node:vm";
import { requireProductSmokePlaywright, productSmokeLaunchOptions, playwrightCoreDir } from "./product-smoke-browser.mjs";

// Import the complete smoke with its CLI entry disabled, as in the host tests.
// Keep its helpers and their dependencies together instead of extracting code.
const smokeURL = new URL("./home-passkey-virtual-auth-smoke.mjs", import.meta.url).href;
const playwrightPath = createRequire(import.meta.url).resolve(playwrightCoreDir());
const previousProfile = process.env.HOME_VIRTUAL_AUTH_PROFILE;
process.env.HOME_VIRTUAL_AUTH_PROFILE = "unused-signed-out-test-profile";
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "playwright") {
      return nextResolve(playwrightPath, context);
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    const loaded = nextLoad(url, context);
    if (url !== smokeURL) return loaded;
    assert.ok(String(loaded.source).includes("try { await main(); }"));
    return { ...loaded, source: String(loaded.source).replace("try { await main(); }", "try { /* CLI disabled in fixture */ }")
      + "\nexport { homeState, assertSignedOutShell };\n" };
  },
});
const { homeState, assertSignedOutShell } = await import(smokeURL);
hooks.deregister();
if (previousProfile === undefined) delete process.env.HOME_VIRTUAL_AUTH_PROFILE;
else process.env.HOME_VIRTUAL_AUTH_PROFILE = previousProfile;

test("a hidden signed-out frame can clear after five seconds without a paint", async t => {
  const progress = t.mock.method(console, "log", () => {});
  const document = { URL: "about:blank", head: { childNodes: [] }, body: { childNodes: ["mounted"] } };
  const frame = { waitForFunction(predicate, _, { timeout, polling }) {
    const empty = runInNewContext(predicate.toString(), { document });
    assert.equal(empty(), false);
    assert.ok(timeout >= 5_001, "the frame must still be checked at 5001 ms");
    assert.ok(Number.isFinite(polling) && polling > 0, "poll without a paint");
    document.body.childNodes = [];
    assert.equal(empty(), true);
  } };
  const page = { locator: () => ({ elementHandle: () => ({ contentFrame: () => frame }) }) };
  const state = { authority: "unsigned", shell: "resolving", gui: "dormant",
    activeShellRootHidden: true, activeShellFrameHidden: true, activeShellFrameSrc: "about:blank" };
  await assertSignedOutShell(page, state);
  assert.deepEqual(document.body.childNodes, []);
  assert.deepEqual(progress.mock.calls.map(c => c.arguments), [["Signed-out Home cleared the frame (about:blank)"]]);
  frame.waitForFunction = () => { throw Object.assign(new Error("still mounted"), { name: "TimeoutError" }); };
  await assert.rejects(assertSignedOutShell(page, state), {
    code: "ERR_ASSERTION", message: `Timeout waiting for an empty #active-shell-frame after ${STATE_WAIT_MS} ms: still mounted`,
  });
});

// A hidden frame can commit before the handle arrives, then receive no more paints.
const waitForMountedShell = frame => waitForBrowserState("mounted about:srcdoc", timeout =>
  frame.waitForFunction(() => document.URL === "about:srcdoc", null, { timeout, polling: 100 }));
test("signed-out Home observes the mounted document even after commit without a paint", async () => {
  await waitForMountedShell({ waitForFunction(predicate, _, options) {
    assert.deepEqual(options, { timeout: STATE_WAIT_MS, polling: 100 });
    for (const URL of ["about:blank", "about:srcdoc"]) assert.equal(runInNewContext(predicate.toString(), { document: { URL } })(), URL === "about:srcdoc");
  } });
  await assert.rejects(waitForMountedShell({waitForFunction() { throw Object.assign(Error("missing"), {name:"TimeoutError"}); }}),
    { code:"ERR_ASSERTION", message:`Timeout waiting for mounted about:srcdoc after ${STATE_WAIT_MS} ms: missing` });
});
// Report each 30 s check during the 240 s test before 120 s of inactivity.
test("passkey smoke accepts empty signed-out documents and rejects a mounted shell in Chromium", { timeout: 240_000 }, async () => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    console.log("Signed-out Home browser started");
    const page = await browser.newPage();
    page.setDefaultTimeout(STATE_WAIT_MS);
    const errors = [], launches = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", async route => {
      const url = new URL(route.request().url());
      assert.equal(url.origin, "https://signed-out.test");
      if (url.pathname === "/apps/home-gui/wallpaper.webp") return route.fulfill({ contentType: "image/webp",
        body: readFileSync(new URL("../capsules/home-gui/browser/wallpaper.webp", import.meta.url)) });
      if (url.pathname === "/api/auth/sessions/refresh") return route.fulfill({ status: 401, json: { error: "sign in required" } });
      if (url.pathname === "/api/apps/home/summary") return route.fulfill({ json: { authority: { signed_in: false }, targets: [] } });
      if (url.pathname === "/api/auth/passkey/status") return route.fulfill({ json: { registered: true } });
      if (url.pathname.startsWith("/api/")) {
        launches.push(url.pathname);
        return route.fulfill({ status: 500, json: { error: "unexpected request" } });
      }
      assert.ok(url.pathname.startsWith("/apps/home/"), url.pathname);
      const path = url.pathname.slice("/apps/home/".length);
      assert.ok(!path.includes(".."));
      const contentType = path.endsWith(".js") || path.endsWith(".mjs") ? "text/javascript"
        : path.endsWith(".css") ? "text/css" : path.endsWith(".html") ? "text/html"
        : path.endsWith(".svg") ? "image/svg+xml" : "application/octet-stream";
      return route.fulfill({ contentType, body: readFileSync(new URL(`../capsules/home/browser/${path}`, import.meta.url)) });
    });
    await page.goto("https://signed-out.test/apps/home/index.html");
    await page.waitForFunction(() => document.body.dataset.homeStatus === "ready" && document.body.dataset.homeGui === "dormant");
    console.log("Signed-out Home is ready");
    const iframe = page.locator("#active-shell-frame");
    assert.equal(await iframe.getAttribute("src"), null, "cold signed-out host keeps src absent");
    for (const source of [null, "", "about:blank"]) {
      await iframe.evaluate((element, value) => {
        if (value === null) element.removeAttribute("src");
        else element.setAttribute("src", value);
      }, source);
      await assertSignedOutShell(page, await homeState(page));
    }
    assert.deepEqual(launches, [], "signed-out Home launches no shell");
    assert.deepEqual(errors, []);

    await iframe.evaluate(element => { element.dataset.route = "/apps/home-gui/#home_token=stale"; });
    let state = await homeState(page);
    await assert.rejects(() => assertSignedOutShell(page, state), /remained mounted/);
    await iframe.evaluate(element => { element.dataset.route = ""; element.srcdoc = "<script>setInterval(() => {}, 10)</script>"; });
    state = await homeState(page);
    await assert.rejects(() => assertSignedOutShell(page, state), /remained mounted/);
    const frame = await (await iframe.elementHandle()).contentFrame();
    await waitForMountedShell(frame);
    console.log("Signed-out Home committed the mounted document");
    await iframe.evaluate(element => element.removeAttribute("srcdoc"));
    state = await homeState(page);
    await assertSignedOutShell(page, state);
    await frame.evaluate(() => { document.body.textContent = "shell still mounted"; });
    await assert.rejects(() => assertSignedOutShell(page, state), {
      code: "ERR_ASSERTION", message: /Timeout waiting for an empty #active-shell-frame/,
    });
  } finally {
    await browser.close();
  }
});
