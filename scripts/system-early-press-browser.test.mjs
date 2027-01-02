// A person presses a section of System while its page still loads. Its files
// come one after the other, and on a busy computer that takes a moment.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const home = new URL("../capsules/home/browser/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png" };

test("a section of System that is pressed while the page loads is the one that opens", async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true });
  t.after(() => browser.close());
  let comes;
  let held;
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (pathname.endsWith("/system-load.mjs")) await held;
    const file = pathname.startsWith("/apps/system/") ? `settings/${pathname.slice("/apps/system/".length) || "index.html"}` : pathname.replace("/apps/home/", "");
    try {
      const bytes = await readFile(new URL(file, home));
      response.writeHead(200, { "content-type": types[extname(file)] || "application/octet-stream" }).end(bytes);
    } catch {
      response.writeHead(404, { "content-type": "application/json" }).end("{}");
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); server.close(); });
  for (const [size, press] of [["desk", (item) => item.click()], ["keys", async (item) => { await item.focus(); await item.press("Enter"); }]]) {
    held = new Promise((resolve) => { comes = resolve; });
    const page = await browser.newPage({ viewport: { width: 1100, height: 760 } });
    page.setDefaultTimeout(10_000);
    await page.goto(`http://127.0.0.1:${server.address().port}/apps/system/#home_token=t`, { waitUntil: "commit" });
    const item = page.locator('button.settings-sidebar-item[data-settings="shell"]');
    await item.waitFor();
    await press(item);
    comes();
    await page.locator(".settings-sidebar-item[aria-current='page']").waitFor();
    assert.equal(await page.locator(".settings-sidebar-item[aria-current='page']").getAttribute("data-settings"), "shell", size);
    assert.equal(await page.locator('.settings-content[data-settings="shell"]').isVisible(), true, size);
    await page.close();
  }
});
