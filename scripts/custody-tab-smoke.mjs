// Custody in a browser tab of its own, on a desk and on a phone: the cards for
// the slots stay while a person refreshes, answers Home or cancels a choice, and
// Home's page does what this one may not. A small Home answers in place of the
// real one; the passkeys have their own test (custody-controller.test.mjs).
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "./lib/stand-in.mjs";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { soon } from "./lib/app-screen-fixture.mjs";
import { tabRules, createOpenings } from "./lib/tab-opening.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const folder = (path) => fileURLToPath(new URL(`../capsules/${path}/`, import.meta.url));
const [PAGES, HOME] = [folder("custody/browser"), folder("home/browser")];
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css" };
const ISSUER = "0x00000000000000000000000000000000000000aa";
const summary = {
  threshold: { required: 2, total: 3 }, term_presets_days: [182, 365, 730], runtime_issuer: ISSUER,
  signing_key: { present: true }, chain: { ready: true, network: "Base", proof_sources: 3 },
  local_node: { provisioned: false }, pool_installed: false, pool: null, node_requests: [],
};
const openings = createOpenings();
const asked = [];
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  const send = (status, body, type = "application/json", rules = null) => {
    response.writeHead(status, {
      "content-type": type, "cache-control": "no-store", "access-control-allow-origin": "*",
      "access-control-allow-headers": "content-type, x-elastos-home-token, accept",
      ...(rules && { "content-security-policy": rules }),
    });
    response.end(typeof body === "string" || Buffer.isBuffer(body) ? body : JSON.stringify(body));
  };
  if (request.method === "OPTIONS") return send(204, "");
  if (pathname.startsWith("/api/")) {
    const token = request.headers["x-elastos-home-token"];
    const parts = [];
    for await (const part of request) parts.push(part);
    const body = JSON.parse(Buffer.concat(parts).toString() || "{}");
    if (pathname === "/api/apps/home/tab") return send(...openings.tab(body, token));
    asked.push([`${request.method} ${pathname}`, token, body]);
    if (!openings.rows.has(token)) return send(403, { code: "not_this_tab" });
    if (pathname === "/api/apps/custody/summary") return send(200, summary);
    if (pathname === "/api/apps/custody/node-cards/read") {
      return send(200, { run_by: body.card.split(":").at(-1), location: "Paris", term_days: 365, fingerprint: "ab" });
    }
    return send(200, {});
  }
  try {
    if (pathname.startsWith("/apps/home/")) return send(200, await readFile(join(HOME, normalize(pathname.slice(11)))), TYPES[extname(pathname)]);
    assert.ok(pathname.startsWith("/apps/custody/"));
    const name = normalize(pathname.slice("/apps/custody/".length) || "index.html");
    assert.ok(!name.startsWith(".."));
    return send(200, await readFile(join(PAGES, name)), TYPES[extname(name)] || "application/octet-stream", tabRules("custody", `http://${request.headers.host}`));
  } catch {
    return send(404, "");
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

const playwright = await importProductSmokePlaywright();
let browser;
try {
  for (const engine of ["chromium", "webkit"]) {
    browser = await playwright[engine].launch(engine === "chromium" ? productSmokeLaunchOptions() : {});
    for (const phone of [false, true]) await uses(phone);
    await browser.close();
    console.log(`ok ${engine}`);
  }
  console.log("custody-tab-smoke: PASS");
} finally {
  await browser?.close();
  server.closeAllConnections();
  server.close();
}

async function uses(phone) {
  const context = await browser.newContext(phone
    ? { viewport: { width: 390, height: 780 }, hasTouch: true, isMobile: true } : { viewport: { width: 1200, height: 860 } });
  context.setDefaultTimeout(8_000);
  const errors = [];
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(String(error)));
  asked.length = 0;
  const row = openings.open("custody", {}, "Desktop");
  await page.goto(`http://localhost:${server.address().port}${row.address}`);
  await soon("Home hears that Custody is there", () => row.status === "ready");
  assert.equal(await page.evaluate(() => globalThis.origin), "null");
  const bar = page.locator("#custody-tab-bar");
  for (const name of ["Back", "Refresh"]) {
    const box = await bar.getByRole("button", { name, exact: true }).boundingBox();
    assert.ok(box.height >= 44 && box.x >= 0 && box.x + box.width <= (phone ? 390 : 1200), `${name}: ${JSON.stringify(box)}`);
  }
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert.ok(wide <= 0, `Custody is ${wide} pixels too wide`);

  // The address of this Home goes out through Home's page. After a no it stands there to copy by hand.
  const copy = page.locator('[data-action="copy"]').first();
  await copy.waitFor();
  const value = await copy.getAttribute("data-value");
  const waits = (operation) => soon(operation, () => row.asks.find((ask) => !ask.answer && ask.wish.operation === operation));
  await copy.click();
  const wish = (await waits("home:copy")).wish;
  assert.deepEqual(wish, { operation: "home:copy", purpose: await copy.getAttribute("data-purpose"), text: value });
  await page.getByText("Switch to Home to continue.").waitFor();
  row.answers(false);
  await soon("the value is chosen", async () => await page.evaluate(() => String(getSelection())) === value);
  await copy.click();
  await waits("home:copy");
  row.answers(true);
  await soon("copied", async () => await copy.getAttribute("data-copied") === "true");

  // Two cards for two slots, one choice after the other; a choice that is cancelled changes nothing.
  await page.locator('[data-action="go"][data-step="nodes"]').first().click();
  const slot = (index) => page.locator(`[data-action="choose-file"][data-slot="${index}"]`);
  const choose = async (index, name) => {
    const chooser = page.waitForEvent("filechooser");
    await slot(index).click();
    await (await chooser).setFiles(name ? [{ name: `${name}.node-card`, mimeType: "text/plain", buffer: Buffer.from(`elastos-node-card:v1:${name}`) }] : []);
  };
  const names = async () => (await page.locator("#pools-body").innerText()).match(/annannann|benbenben/g) || [];
  await choose(0, "annannann");
  await soon("the first card", async () => (await names()).includes("annannann"));
  await choose(1, "");
  assert.ok((await names()).includes("annannann"));
  await slot(1).waitFor();
  await choose(1, "benbenben");
  await soon("both cards", async () => new Set(await names()).size === 2);
  const reads = () => asked.filter(([what]) => what === "GET /api/apps/custody/summary").length;
  const before = reads();
  await page.locator("#custody-refresh").click();
  await soon("a new look", () => reads() > before);
  assert.equal(new Set(await names()).size, 2, "the cards stay");
  if (phone) {
    await page.setViewportSize({ width: 780, height: 390 });
    assert.equal(new Set(await names()).size, 2, "a turned phone keeps them");
  }

  // Back asks first, and the way back leads to where it was opened.
  await page.locator("#custody-back").click();
  await page.getByRole("button", { name: "Stay", exact: true }).click();
  assert.equal(row.status, "ready");
  await page.locator("#custody-back").click();
  await page.getByRole("button", { name: "Leave", exact: true }).click();
  await soon("the way back", () => row.status === "ended");
  assert.equal(row.choice, "done");
  assert.ok(asked.every(([, token]) => token === row.opening), "a request with another launch");
  assert.deepEqual(asked.filter(([what]) => !what.includes("/api/apps/custody/")), [], "Custody asks for no file and no other app");
  assert.deepEqual(errors, []);
  await context.close();
}
