// The five apps that open in a browser tab, each under the rules that Home serves it with and in both
// engines: all that the page names loads, and it asks Home for its item. A rule that names 'self' alone
// stops everything in Safari, because such a page has no origin.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "./lib/stand-in.mjs";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { TAB_APPS, createOpenings, tabRules } from "./lib/tab-opening.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const CAPSULES = fileURLToPath(new URL("../capsules/", import.meta.url));
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json" };
const STARTS = { "elacity-player": { mint_id: "ab".repeat(32) }, "elacity-reader": { mint_id: "ab".repeat(32) }, "file-viewer": { name: "Plan.txt" } };
const openings = createOpenings();
const missing = [];
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  const send = (status, body, more = {}) => {
    response.writeHead(status, { "cache-control": "no-store", "access-control-allow-origin": "*",
      "access-control-allow-headers": "content-type, x-elastos-home-token, accept", "content-type": "application/json", ...more });
    response.end(typeof body === "string" || Buffer.isBuffer(body) ? body : JSON.stringify(body));
  };
  if (request.method === "OPTIONS") return send(204, "");
  if (pathname === "/api/apps/home/tab") {
    const parts = [];
    for await (const part of request) parts.push(part);
    return send(...openings.tab(JSON.parse(Buffer.concat(parts)), request.headers["x-elastos-home-token"]));
  }
  // Home has no item here: what a page does with it is for its own test.
  if (pathname.startsWith("/api/")) return send(503, { error: "not here" });
  const [, app, path] = pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/) || [];
  const name = normalize(path || "index.html");
  try {
    assert.ok(app && !name.startsWith(".."));
    const type = TYPES[extname(name)] || "application/octet-stream";
    return send(200, await readFile(join(CAPSULES, app, "browser", name)), { "content-type": type,
      ...(TAB_APPS.includes(app) && name === "index.html" && { "content-security-policy": tabRules(app, `http://${request.headers.host}`) }) });
  } catch {
    // A browser looks for this one by itself.
    if (pathname !== "/favicon.ico") missing.push(pathname);
    return send(404, "");
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

const playwright = await importProductSmokePlaywright();
const failed = [];
try {
  for (const engine of ["chromium", "webkit"]) {
    const browser = await playwright[engine].launch(engine === "chromium" ? productSmokeLaunchOptions() : {});
    try {
      for (const app of TAB_APPS) await opens(browser, app).then(
        () => console.log(`ok ${engine}: ${app}`),
        (error) => { failed.push(app); console.log(`not ok ${engine}: ${app}\n${error?.message || error}`); },
      );
    } finally {
      await browser.close();
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
assert.deepEqual(failed, []);
console.log("home-tab-pages-smoke: PASS");

async function opens(browser, app) {
  const context = await browser.newContext({ viewport: { width: 390, height: 780 } });
  const refused = [];
  const page = await context.newPage();
  page.on("console", (message) => { if (/refused to|content security policy/i.test(message.text())) refused.push(message.text()); });
  page.on("pageerror", (error) => refused.push(String(error)));
  missing.length = 0;
  const row = openings.open(app, STARTS[app] || {});
  await page.goto(`http://localhost:${server.address().port}${row.address}`);
  for (const until = Date.now() + 10_000; !row.visit && Date.now() < until;) await new Promise((resolve) => setTimeout(resolve, 50));
  await page.waitForLoadState("load");
  assert.deepEqual({ asked: Boolean(row.visit), refused, missing }, { asked: true, refused: [], missing: [] });
  assert.equal(await page.evaluate(() => globalThis.origin), "null");
  await context.close();
}
