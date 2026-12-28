// What a person waits for in Home, counted in requests and in their order, not
// in seconds. The page, the desktop and the browser are real; the Runtime's
// answers are a fixture that a test can hold back.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { startHome } from "./lib/home-desktop-fixture.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const hold = () => {
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  return { held, release };
};

/** What this page asks for from now on and what it has got in full, in order. */
function watch(page) {
  const seen = [], files = [];
  const note = (what) => (request) => {
    const { pathname } = new URL(request.url());
    seen.push(`${what} ${pathname}`);
    // Home and the desktop are two documents, so what both use comes once for each.
    if (what === "ask" && pathname.startsWith("/apps/")) files.push(`${request.frame() === page.mainFrame() ? "Home" : "desktop"} ${pathname}`);
  };
  page.on("request", note("ask"));
  page.on("requestfinished", note("got"));
  return { seen, files };
}

const desktopFrame = async (page) => {
  await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.src.includes("/apps/home-gui/"));
  const desktop = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await desktop.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
  return desktop;
};

test("a visit asks for each file once, for the session and Home first, and for the apps last", { timeout: 60_000 }, async (t) => {
  const home = await startHome(t);
  const { page } = await home.visit();
  // The first visit still asks when the second begins; what it asks for is not counted here.
  const url = page.url();
  await page.goto("about:blank");
  const { seen, files } = watch(page);
  // The page's largest file comes only when both questions are on their way: a page that asks them itself never does.
  const questions = ["/api/auth/sessions/refresh", "/api/apps/home/summary"];
  const asked = Promise.all(questions.map((question) => page.waitForRequest(`**${question}`))).catch(() => {});
  await page.route("**/home-shell-host.js*", async (route) => { await asked; await route.fallback(); });
  await page.goto(url);
  const desktop = await desktopFrame(page);
  await page.waitForFunction(() => performance.getEntriesByName(new URL("/api/apps/home/runtime/ensure", location).href).length);
  await desktop.waitForFunction(() => document.querySelector(".desktop-backdrop") && [...document.images].every((image) => image.complete));
  const at = (line) => { const index = seen.indexOf(line); assert.notEqual(index, -1, line); return index; };

  for (const file of new Set(files)) assert.equal(files.filter((other) => other === file).length, 1, `${file} is asked for again`);
  assert.ok(files.length <= 104, `${files.length} files for a visit, 104 is the limit`);

  // The two questions are on their way before the large files have come, and boot does not ask them again.
  for (const question of questions) {
    assert.ok(at(`ask ${question}`) < at("got /apps/home/home-shell-host.js"), `${question} waits for the page`);
  }
  const launch = at("ask /api/apps/home/launch");
  assert.equal(seen.slice(0, launch).filter((line) => line === "ask /api/apps/home/summary").length, 1);
  assert.equal(seen.slice(0, launch).filter((line) => line === "ask /api/auth/sessions/refresh").length, 1);

  // A browser asks for six things at a time: until the desktop's files are there, all six are for them.
  const ready = at("got /apps/home-gui/shell-expose.js");
  const second = seen.indexOf("ask /api/apps/home/summary", launch);
  assert.ok(at("ask /api/apps/home/runtime/ensure") > ready, "the start of the apps takes a place from the desktop");
  assert.ok(second === -1 || second > ready, "the second look takes a place from the desktop");
  const looks = seen.filter((line) => line === "ask /api/apps/home/summary").length;
  assert.ok(looks <= 3, `${looks} looks at Home for one visit`);
  assert.deepEqual(home.errors, []);
});

test("a press shows the window's place at once, and the answer decides what stays", { timeout: 60_000 }, async (t) => {
  let answer, refuse = false;
  const home = await startHome(t, { launch: async (target) => {
    if (target !== "library") return null;
    await answer.held;
    return refuse ? [500, { error: "fixture" }] : null;
  } });
  const press = async (options) => {
    const { desktop } = await home.visit(options);
    answer = hold();
    await desktop.locator('#taskbar-targets [data-target="library"]').first().click();
    const place = desktop.locator('.window-opening[data-opening-target="library"]');
    const real = desktop.locator(".window:not(.window-opening)");
    await place.waitFor(); // Home has not answered
    assert.equal(await real.count(), 0);
    assert.equal(await place.evaluate((node) => node.inert && getComputedStyle(node).pointerEvents === "none"), true);
    assert.equal(await place.locator(".window-opening-mark").isVisible(), true, "it says which app is on its way");
    return { desktop, place, real, bounds: await place.boundingBox() };
  };
  for (const options of [{}, { viewport: { width: 390, height: 844 }, phone: true }]) {
    const { place, real, bounds } = await press(options);
    answer.release();
    await real.locator("iframe").waitFor({ state: "attached" });
    assert.equal(await place.count(), 0, "the picture goes with the answer");
    assert.equal(await real.count(), 1);
    const { x, y, width, height } = await real.boundingBox();
    // On a phone the Dock makes room when the app is there.
    assert.deepEqual({ x, y, width, height: options.phone ? bounds.height : height }, bounds, "the window stands where its picture stood");
  }
  refuse = true;
  const { desktop, place, real } = await press({});
  answer.release();
  await desktop.locator(".window-error-title", { hasText: "Could not open Library" }).waitFor();
  assert.equal(await place.count(), 0);
  assert.equal(await real.count(), 1, "only the window that says why");
});

test("the Assistant's page is on its way while the Dock makes room", { timeout: 60_000 }, async (t) => {
  const answer = hold();
  const home = await startHome(t, { launch: async (target) => { if (target === "assistant") await answer.held; return null; } });
  const { page, desktop } = await home.visit();
  const launched = page.waitForRequest((request) => request.url().endsWith("/api/apps/home/launch")
    && request.postDataJSON()?.target === "assistant");
  await desktop.locator("#assistant-toggle").click();
  await launched;
  assert.equal(await desktop.locator("#assistant-space").isVisible(), false, "Home was asked before the room opened");
  answer.release();
  await desktop.locator("body.assistant-space-active").waitFor();
  assert.equal(home.loads.assistant, 1);
});

test("the first formula fetches KaTeX and is typeset in its place", { timeout: 60_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage(), asked = [];
  await page.route("http://home.test/**", async (route) => {
    const { pathname } = new URL(route.request().url());
    asked.push(pathname);
    const [, app, path] = /^\/apps\/([^/]+)\/(.+)$/.exec(pathname) || [];
    if (!app) return route.fulfill({ contentType: "text/html", body: "<!doctype html><main></main>" });
    return route.fulfill({ contentType: path.endsWith(".css") ? "text/css" : "text/javascript",
      body: await readFile(new URL(`../capsules/${app}/browser/${path}`, import.meta.url)) });
  });
  await page.goto("http://home.test/#home_token=fixture");
  const show = (text) => page.evaluate(async (text) => {
    const { renderMarkdown } = await import("/apps/assistant/agent-stream.js");
    document.querySelector("main").innerHTML = renderMarkdown(text);
    return document.querySelector("main").innerHTML;
  }, text);
  const katex = () => asked.filter((path) => path.endsWith("/katex.mjs")).length;
  await show("Two **words** and `code`.");
  assert.equal(katex(), 0, "an answer without a formula needs no KaTeX");
  assert.match(await show("It is $a_1*b_2*c$ here."), /<code class="agent-md-math-raw"/);
  await page.locator("main .agent-md-math .katex").waitFor();
  assert.equal(await page.locator("main .katex annotation").textContent(), "a_1*b_2*c", "the formula itself, untouched by the text around it");
  assert.equal(await page.locator("main [data-math-waiting]").count(), 0);
  assert.equal(katex(), 1);
});
