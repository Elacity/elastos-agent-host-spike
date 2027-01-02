import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { pageFolder } from "./lib/app-page-folder.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { inertSystemApiResponse, makeAppearanceRecord, makeSystemSummary } from "./system-uiux-fixture.mjs";

// The access of an open window ends after some hours. Home renews it before, and
// the page goes on without being loaded again: every read, every message to Home
// and every answer to the desktop carries the new access from then on.
const HOME = "https://home.test";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };
// The real page in the frame of a desktop that has no origin, in the frame of Home.
const fills = "<style>html, body, iframe { width: 100%; height: 100%; margin: 0; border: 0 }</style>";
const homePage = target => `<!doctype html>${fills}<script>
  window.said = [];
  addEventListener("message", event => {
    window.said.push(event.data);
    if (event.data?.type === "home:app-ready") window.app = event.source;
  });
  window.renew = homeToken => window.app.postMessage({ type: "elastos.home.authority.request/v1", homeToken }, "*");
  window.launched = (requestId, token) => window.app.postMessage({ type: "home:shell-response", requestId,
    result: { target: "${target}", attach_kind: "iframe", launch_status: "launched", route: "/apps/${target}/?home_origin=x#home_token=" + token } }, "*");
</script><iframe sandbox="allow-scripts allow-forms" src="/desktop/${target}"></iframe>`;
const desktopPage = target => `<!doctype html>${fills}<script>
  window.said = [];
  addEventListener("message", event => window.said.push(event.data));
  window.ask = homeToken => document.querySelector("iframe").contentWindow.postMessage(
    { type: "elastos.${target}.window-ready.request/v1", homeToken, requestId: "ask-" + homeToken }, "*");
</script><iframe sandbox="allow-scripts allow-forms" src="/apps/${target}/?home_origin=${encodeURIComponent(HOME)}#home_token=first"></iframe>`;

function answer(pathname) {
  if (pathname === "/api/apps/inbox/summary") return { wallet_session: false, notifications: { attention_count: 0, unread_count: 0, entries: [] } };
  if (pathname === "/api/apps/system/summary") return makeSystemSummary(makeAppearanceRecord());
  return inertSystemApiResponse(pathname) ?? {};
}

// `refused` looks at the part that renews get no answer; `looks` are the addresses asked for.
async function open(browser, target, refused = 0) {
  const page = await browser.newPage(), reads = [], looks = [];
  let failed = 0;
  page.setDefaultTimeout(10_000);
  page.on("console", message => { if (message.text().startsWith("Home cannot renew this window's access yet")) failed += 1; });
  if (refused) await page.clock.install();
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "*, content-type, x-elastos-home-token" };
    if (request.method() === "OPTIONS") return route.fulfill({ status: 204, headers });
    if (pathname === "/") return route.fulfill({ contentType: "text/html", body: homePage(target) });
    if (pathname.startsWith("/desktop/")) return route.fulfill({ contentType: "text/html", body: desktopPage(target) });
    if (pathname.startsWith("/api/")) {
      reads.push([pathname, request.headers()["x-elastos-home-token"]]);
      return route.fulfill({ headers, json: answer(pathname) });
    }
    const [, app, rest] = /^\/apps\/([a-z-]+)\/(.*)$/.exec(pathname) || [];
    if (!app || rest.includes("..")) return route.fulfill({ status: 404, headers });
    if (rest === "home-navigation-client.js" && looks.push(request.url()) <= refused) {
      return looks.length % 2 ? route.fulfill({ status: 503, headers }) : route.abort();
    }
    const path = rest || "index.html";
    return route.fulfill({ headers, contentType: types[path.split(".").pop()] || "application/octet-stream",
      body: readFileSync(new URL(`../${pageFolder(app)}/${path}`, import.meta.url)) });
  });
  await page.goto(`${HOME}/`);
  const frame = path => page.frames().find(one => new URL(one.url()).pathname === path);
  // The next look comes within a minute after each one that failed, however many there were.
  const until = async (what, done) => {
    for (const end = Date.now() + 10_000; !done(); await new Promise(next => setTimeout(next, 20))) assert.ok(Date.now() < end, what);
  };
  for (let tries = 1; tries <= refused; tries += 1) {
    await until(`look ${tries} fails`, () => failed === tries);
    await page.clock.fastForward(60_000);
    await until(`the page looks again after ${tries} failed looks`, () => looks.length > tries);
  }
  await page.waitForFunction(() => window.app);
  return { page, reads, looks, desktop: frame(`/desktop/${target}`), app: frame(`/apps/${target}/`) };
}

const said = (place, type) => place.evaluate(wanted => window.said.filter(one => one?.type === wanted), type);

for (const target of ["system", "inbox"]) {
  test(`an open ${target} window goes on with the access that Home renews`, { timeout: 60_000 }, async () => {
    const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
    try {
      const { page, reads, desktop, app } = await open(browser, target);
      const readAgain = () => page.evaluate(scope => window.app.postMessage({ type: "elastos:runtime-events",
        schema: "elastos.home.runtime-events/v1", events: [{ kind: `${scope}.changed`, scope }] }, "*"), target);
      const answered = async token => {
        await desktop.evaluate(asked => {
          window.said = window.said.filter(one => one?.requestId !== `ask-${asked}`);
          window.ask(asked);
        }, token);
        await desktop.waitForFunction(asked => window.said.some(one => one?.requestId === `ask-${asked}`), token);
      };
      await answered("first");
      assert.ok(reads.length > 0 && reads.every(([, token]) => token === "first"));
      // It is one document from the first moment to the last.
      await app.evaluate(() => { window.sameDocument = true; });

      // Home asks again and again, so a page that is still loading misses nothing.
      await page.waitForFunction(() => {
        window.renew("first");
        return window.said.some(one => one?.type === "home:launch-target");
      });
      const asked = await said(page, "home:launch-target");
      assert.deepEqual(asked, [{ type: "home:launch-target", requestId: asked[0].requestId, target, query: {}, homeToken: "first" }]);
      await page.evaluate(id => window.launched(id, "second"), asked[0].requestId);
      await page.waitForFunction(() => window.said.some(one => one?.type === "home:frame-authority-ready"));
      assert.deepEqual((await said(page, "home:frame-authority-ready")).map(one => one.homeToken), ["second"]);

      const before = reads.length;
      if (target === "system") await app.locator('button[data-settings="models"]').first().click();
      else await readAgain();
      for (const end = Date.now() + 10_000; reads.length === before; await page.waitForTimeout(20)) {
        assert.ok(Date.now() < end, "the page reads again");
      }
      assert.deepEqual([...new Set(reads.slice(before).map(([, token]) => token))], ["second"]);

      // The desktop speaks with the window under its new access, not the old one.
      await desktop.evaluate(() => { window.said.length = 0; });
      await desktop.evaluate(() => window.ask("first"));
      await answered("second");
      assert.deepEqual((await said(desktop, `elastos.${target}.window-ready.result/v1`)).map(one => one.homeToken), ["second"]);
      // An access that is not this window's is not renewed.
      await page.evaluate(() => window.renew("first"));
      await answered("second");
      assert.equal((await said(page, "home:launch-target")).length, 1);
      assert.equal(await app.evaluate(() => window.sameDocument), true);
    } finally {
      await browser.close();
    }
  });
}

for (const target of ["system", "inbox"]) {
  test(`an open ${target} window is renewed also when Home did not answer at first`, { timeout: 60_000 }, async () => {
    const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
    try {
      const { page, looks } = await open(browser, target, 9);
      await page.waitForFunction(() => {
        window.renew("first");
        return window.said.some(one => one?.type === "home:launch-target");
      });
      const [asked] = await said(page, "home:launch-target");
      assert.deepEqual([asked.target, asked.homeToken], [target, "first"]);
      await page.evaluate(id => window.launched(id, "second"), asked.requestId);
      await page.waitForFunction(() => window.said.some(one => one?.type === "home:frame-authority-ready" && one.homeToken === "second"));
      // Each look has an address of its own, and none follows the one that was answered.
      await page.clock.fastForward(60_000);
      await page.evaluate(() => fetch("/api/after"));
      assert.deepEqual(looks.map(url => new URL(url).search), ["", ...Array.from({ length: 9 }, (_, tries) => `?try=${tries + 1}`)]);
    } finally {
      await browser.close();
    }
  });
}
