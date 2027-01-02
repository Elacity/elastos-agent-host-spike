// The website offers the download with its own icon only when it is there, and
// to each computer the one that fits. Without it the command stays the way.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import test from "node:test";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const { chromium, webkit } = requireProductSmokePlaywright();
const site = resolve(new URL("../website/elastos", import.meta.url).pathname);
const kinds = { ".html": "text/html", ".css": "text/css", ".js": "application/javascript", ".svg": "image/svg+xml", ".woff2": "font/woff2" };
const pictures = process.env.WEBSITE_DOWNLOAD_PICTURES;
const row = (name) => ({ name, size: 1, sha256: "0".repeat(64) });
const all = {
  schema: "elastos.home-downloads/v1", version: "3.1.0",
  files: {
    mac: row("elastos-home-3.1.0-mac.dmg"),
    "linux-amd64-deb": row("elastos-home-3.1.0-linux-amd64.deb"),
    "linux-arm64-deb": row("elastos-home-3.1.0-linux-arm64.deb"),
    "linux-amd64-tar.gz": row("elastos-home-3.1.0-linux-amd64.tar.gz"),
  },
};
const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.0 Safari/605.1.15";
const LINUX = "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const PHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 27_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.0 Mobile/15E148 Safari/604.1";

test("each computer is offered what fits it, and only what is there", { timeout: 60000 }, async (t) => {
  let downloads = null;
  const server = createServer((request, response) => {
    const path = new URL(request.url, "http://site").pathname;
    if (path === "/downloads/home.js") { response.writeHead(404).end(); return; }
    if (path === "/downloads/home.json") {
      if (!downloads) { response.writeHead(404).end(); return; }
      response.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(downloads));
      return;
    }
    const file = resolve(site, path === "/" ? "index.html" : `.${path}`);
    if (!file.startsWith(site + sep)) { response.writeHead(404).end(); return; }
    try { response.writeHead(200, { "Content-Type": kinds[extname(file)] || "application/octet-stream" }).end(readFileSync(file)); }
    catch { response.writeHead(404).end(); }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  const browser = await chromium.launch(productSmokeLaunchOptions());
  t.after(async () => { await browser.close(); server.close(); });

  async function visit(userAgent, platform, { touch = 0, size = [1440, 900], picture } = {}) {
    const context = await browser.newContext({ userAgent, viewport: { width: size[0], height: size[1] }, deviceScaleFactor: picture ? 2 : 1 });
    await context.addInitScript(([name, points]) => {
      Object.defineProperty(navigator, "platform", { get: () => name });
      Object.defineProperty(navigator, "userAgentData", { get: () => undefined });
      Object.defineProperty(navigator, "maxTouchPoints", { get: () => points });
      navigator.share = (what) => { window.shared = what; return Promise.resolve(); };
    }, [platform, touch]);
    const page = await context.newPage();
    const answered = page.waitForResponse((answer) => answer.url().endsWith("/downloads/home.json"));
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await answered;
    await page.waitForFunction((there) => document.querySelector("#get").classList.contains("has-download") === there,
      Boolean(downloads && Object.values(downloads.files).some((file) => /^elastos-home/.test(file.name))));
    if (pictures && picture) {
      mkdirSync(pictures, { recursive: true });
      await page.screenshot({ path: `${pictures}/${picture}.png` });
    }
    const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.ok(wide <= 0, `the page is ${wide} too wide`);
    return page;
  }
  const first = (page) => page.locator("#get-first");

  // No download yet: the page is the one of the command.
  let page = await visit(MAC, "MacIntel", { picture: "icon-website-before-the-download" });
  assert.match(await first(page).textContent(), /^Install ElastOS/);
  assert.equal(await first(page).getAttribute("href"), "#install");
  for (const hidden of ["#get-other", "#get-note", "#get-steps", "#get-files", "#command-too"]) assert.equal(await page.locator(hidden).isVisible(), false, hidden);

  // A list that names something else offers nothing.
  downloads = { ...all, files: { mac: row("../../elsewhere.dmg"), "linux-amd64-deb": row("https://a.example/x.deb") } };
  page = await visit(MAC, "MacIntel");
  assert.equal(await first(page).getAttribute("href"), "#install");

  downloads = all;
  page = await visit(MAC, "MacIntel", { picture: "icon-website" });
  assert.equal(await first(page).textContent(), "Download for Mac");
  assert.equal(await first(page).getAttribute("href"), "./downloads/elastos-home-3.1.0-mac.dmg");
  assert.equal(await page.locator("#get-note").textContent(), "For Macs with Apple silicon. ");
  await page.getByRole("button", { name: "Linux" }).click();
  assert.equal(await page.locator("#get-files a").count(), 3);
  assert.equal(await page.locator("#install-command").isVisible(), true, "the command went away");
  assert.equal(await page.locator("#command-too").isVisible(), true);
  const desktop = page.locator("#command-too a");
  assert.match(await desktop.innerText(), /download/i);
  assert.equal(await desktop.getAttribute("href"), "#get-first");
  assert.match(await page.locator("#command-too").innerText(), /without a terminal/i);

  page = await visit(LINUX, "Linux x86_64");
  assert.equal(await first(page).textContent(), "Download for Linux");
  assert.equal(await page.locator("#command-too a").getAttribute("href"), "#get-first");
  assert.equal(await page.locator("#get-files").isVisible(), false);
  await first(page).press("Enter");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("href")), "./downloads/elastos-home-3.1.0-linux-amd64.deb");

  const packages = page.locator('#get-files li').filter({ has: page.locator('a[href$=".deb"]') });
  assert.equal(await packages.count(), 2);
  for (const item of await packages.all()) {
    assert.match(await item.innerText(), /Install.*package.*Open ElastOS Home.*press Install/s);
  }
  const archive = page.locator('#get-files li').filter({ has: page.locator('a[href$=".tar.gz"]') });
  assert.match(await archive.innerText(), /Extract.*ElastOS Home.*elastos-home-icon.*Install/s);
  assert.doesNotMatch(await page.locator('#get-files li').first().innerText(), /Extract/);

  // Nothing of another computer's download is said where none fits.
  const onlyTheCommand = async () => {
    assert.match(await first(page).textContent(), /^Install ElastOS/);
    assert.equal(await first(page).getAttribute("href"), "#install");
    for (const hidden of ["#get-other", "#get-steps", "#get-files", "#command-too"]) assert.equal(await page.locator(hidden).isVisible(), false, hidden);
    assert.equal(await page.locator("#hero-lead").isVisible(), true);
    assert.equal(await page.locator("#install-command").isVisible(), true);
  };
  page = await visit(WINDOWS, "Win32");
  await onlyTheCommand();
  assert.match(await page.locator("#get-note").textContent(), /Windows is not ready yet/);
  assert.equal(await page.locator("#get-note a").count(), 0);
  downloads = { ...all, tell_me: "home@maker.example" };
  page = await visit(WINDOWS, "Win32");
  assert.match(await page.locator("#get-note a").getAttribute("href"), /^mailto:home@maker\.example\?subject=/);
  await onlyTheCommand();
  const { mac, ...forLinux } = all.files;
  for (const [files, agent, platform] of [[forLinux, MAC, "MacIntel"], [{ mac }, LINUX, "Linux x86_64"]]) {
    downloads = { ...all, files };
    page = await visit(agent, platform);
    await onlyTheCommand();
    assert.equal(await page.locator("#get-note").isVisible(), false);
  }
  downloads = all;

  for (const [agent, platform] of [[PHONE, "iPhone"], [MAC, "MacIntel"]]) {
    page = await visit(agent, platform, { touch: 5, size: [390, 844], picture: agent === PHONE ? "icon-website-phone" : undefined });
    assert.equal(await first(page).textContent(), "Send the link to my computer");
    assert.equal(await page.locator("#command-too").isVisible(), false);
    assert.equal(await page.locator("#hero-tagline").isVisible(), false);
    await first(page).click();
    assert.deepEqual(await page.evaluate(() => window.shared), { title: "My own Home", url: `http://127.0.0.1:${server.address().port}/` });
  }
});

const gateway = readFileSync(resolve(site, "../../elastos/crates/elastos-server/src/api/gateway_site.rs"), "utf8");
const [policy, pagePolicy] = gateway.split("fn sandbox_content_response(")[1].match(/sandbox [^"]+connect-src 'none'/g);

test("only the Home download page permits downloads in the gateway sandbox", () => {
  assert.equal(policy, "sandbox allow-scripts allow-forms allow-popups; connect-src 'none'");
  assert.equal(pagePolicy, "sandbox allow-scripts allow-forms allow-popups allow-downloads; connect-src 'none'");
});

for (const engine of [chromium, webkit]) test(`${engine.name()} downloads Mac and Linux files with the gateway page policy`, async (t) => {
  const dir = mkdtempSync(resolve(tmpdir(), "home-downloads-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const { name } of Object.values(all.files)) writeFileSync(resolve(dir, name), `\0fixture: ${name}`);
  execFileSync("python3", ["-I", resolve(site, "../../scripts/home-icon/package.py"),
    "index", "--version", all.version, "--output", dir]);
  const requests = [];
  let versionMismatch = false;
  const server = createServer((request, response) => {
    const path = new URL(request.url, "http://site").pathname;
    requests.push(path);
    if (versionMismatch && path === "/downloads/home.js") return response.writeHead(409).end();
    const file = path.startsWith("/downloads/") ? resolve(dir, path.split("/").pop())
      : resolve(site, path === "/" ? "index.html" : `.${path}`);
    if (!file.startsWith(site + sep) && !file.startsWith(dir + sep)) return response.writeHead(404).end();
    response.setHeader("Content-Security-Policy", path === "/" && !versionMismatch ? pagePolicy : policy);
    response.setHeader("Content-Type", kinds[extname(file)] || "application/octet-stream");
    try { response.end(readFileSync(file)); }
    catch { response.writeHead(404).end(); }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => server.close());
  const browser = await engine.launch(engine === chromium ? productSmokeLaunchOptions() : {});
  t.after(() => browser.close());
  for (const [userAgent, kind] of [[MAC, "Mac"], [LINUX, "Linux"]]) {
    const page = await browser.newPage({ userAgent });
    await page.addInitScript((platform) => {
      Object.defineProperty(navigator, "platform", { get: () => platform });
      Object.defineProperty(navigator, "userAgentData", { get: () => undefined });
    }, kind);
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const first = page.locator("#get-first");
    assert.equal(await first.textContent(), `Download for ${kind}`);
    if (kind === "Linux") await first.click();
    const { mac, ...forLinux } = all.files;
    const files = kind === "Mac" ? [mac] : Object.values(forLinux);
    for (const [index, file] of files.entries()) {
      const link = kind === "Mac" ? first : page.locator("#get-files a").nth(index);
      assert.equal(await link.getAttribute("href"), `./downloads/${file.name}`);
      const [download] = await Promise.all([page.waitForEvent("download", { timeout: 10000 }), link.click()]);
      assert.equal(download.suggestedFilename(), file.name);
      assert.deepEqual(readFileSync(await download.path()), readFileSync(resolve(dir, file.name)));
    }
    assert.ok(!requests.includes("/downloads/home.json"));
  }

  // A different site version keeps the command even with home.json on disk.
  versionMismatch = true;
  const page = await browser.newPage({ userAgent: MAC });
  const refused = page.waitForResponse((r) => r.url().endsWith("/downloads/home.js") && r.status() === 409);
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await refused;
  assert.equal(await page.locator("#get-first").getAttribute("href"), "#install");
  await page.locator("#get-first").click();
  assert.equal(new URL(page.url()).hash, "#install");
  assert.ok(await page.locator("#install-command").isVisible());
  assert.ok(!requests.includes("/downloads/home.json"));
});
