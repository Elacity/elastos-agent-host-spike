// A website in Browser shows the hours and the languages of the person's own
// device, not those of the machine that Browser runs on. The engine's own page
// code drives a real Chromium that stands on UTC and English.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { SelkiesPage } from "./browser-selkies-control-service.mjs";
import { browserViewerSettings } from "../capsules/browser/browser/browser-runtime-api.js";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { chromium } from "./system-uiux-fixture.mjs";

const PAGE = `<!doctype html><title>Clock</title>`;
const READ = `JSON.stringify({
  zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  hour: new Date(Date.UTC(2026, 0, 15, 13, 5)).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }),
  summer: new Date(Date.UTC(2026, 6, 15, 13, 5)).getHours(),
  languages: [...navigator.languages], language: navigator.language,
  number: (1234.5).toLocaleString(), agent: navigator.userAgent, brands: navigator.userAgentData?.brands?.length,
})`;

async function openWith(t, viewer) {
  const asked = [];
  const server = http.createServer((request, response) => {
    asked.push({ host: request.headers.host.split(":")[0], languages: request.headers["accept-language"], agent: request.headers["user-agent"], brands: request.headers["sec-ch-ua"] });
    response.writeHead(200, { "content-type": "text/html" }).end(PAGE);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "browser-viewer-"));
  t.after(() => fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 }));
  const options = productSmokeLaunchOptions();
  const context = await chromium.launchPersistentContext(profile, {
    ...options, headless: true, env: { ...process.env, TZ: "UTC", LANG: "en_US.UTF-8" },
    args: [...(options.args || []), "--remote-debugging-port=0", "--site-per-process", "--lang=en-US", "--host-resolver-rules=MAP *.example 127.0.0.1"],
  });
  t.after(() => context.close());
  const control = fs.readFileSync(path.join(profile, "DevToolsActivePort"), "utf8").split("\n")[0];
  // A site by name, or this computer, which Chromium trusts like https.
  const at = (name) => `http://${name === "trusted" ? "127.0.0.1" : `${name}.example`}:${server.address().port}/`;
  const session = new SelkiesPage({
    selkiesWsUrl: new URL("ws://127.0.0.1:1"), runtimeFetchProxyUrl: new URL(at("home")),
    browserControl: { kind: "cdp_http", endpoint: new URL(`http://127.0.0.1:${control}`), timeoutMs: 15_000 },
    displaySurface: { stream: { width: 1280, height: 720 } }, iceServers: [],
  }, { page_id: "page:test", stream_id: "stream:test", url: at("mail"), ...(viewer ? { viewer } : {}) });
  const page = session.adoptLaunchBrowserPage(await session.openLaunchBrowserPage({}), {});
  t.after(() => session.closeAndPersist());
  const loaded = async (address) => {
    for (let left = 200; left > 0; left -= 1) {
      const state = await page._cdp.request("Runtime.evaluate", { expression: `document.readyState === "complete" && location.href`, returnByValue: true }).catch(() => null);
      if (state?.result?.value === address) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    throw new Error(`${address} did not load`);
  };
  await loaded(at("mail"));
  return {
    asked,
    read: async () => JSON.parse((await page._cdp.request("Runtime.evaluate", { expression: READ, returnByValue: true })).result.value),
    async go(name) {
      await page._cdp.request("Runtime.evaluate", { expression: `location.href = "${at(name)}"` });
      await loaded(at(name));
    },
  };
}

test("a website prints the time zone and the languages of the person's device", async (t) => {
  const plain = await openWith(t, null);
  const machine = await plain.read();
  assert.equal(machine.zone, "UTC");
  assert.equal(machine.language, "en-US");
  await plain.go("trusted");
  const trusted = await plain.read();
  assert.ok(trusted.brands > 0);

  const berlin = await openWith(t, { time_zone: "Europe/Berlin", languages: ["de-DE", "de", "en"] });
  for (const site of ["mail", "calendar"]) {
    if (site !== "mail") await berlin.go(site);
    const seen = await berlin.read();
    assert.equal(seen.zone, "Europe/Berlin", site);
    assert.equal(seen.hour, "14:05", `${site}: a winter hour`);
    assert.equal(seen.summer, 15, `${site}: a summer hour`);
    assert.deepEqual(seen.languages, ["de-DE", "de", "en"], site);
    assert.equal(seen.language, "de-DE", site);
    assert.equal(seen.number, "1.234,5", site);
    assert.equal(seen.agent, machine.agent, "the browser itself says the same as before");
    const request = berlin.asked.find((entry) => entry.host === `${site}.example`);
    assert.match(request.languages, /^de-DE,de;q=0\.9,en;q=0\.8$/, site);
    assert.equal(request.agent, plain.asked[0].agent);
  }
  await berlin.go("trusted");
  assert.equal((await berlin.read()).brands, trusted.brands, "and names itself as before");
  const named = (browser) => browser.asked.find((entry) => entry.host === "127.0.0.1").brands;
  assert.ok(named(plain));
  assert.equal(named(berlin), named(plain));
});

test("a time zone that the engine does not know opens the page all the same", async (t) => {
  const odd = await openWith(t, { time_zone: "Mars/Base", languages: ["vi-VN"] });
  const seen = await odd.read();
  assert.equal(seen.zone, "UTC");
  assert.deepEqual(seen.languages, ["vi-VN"]);
});

test("Browser reports the device's own settings", () => {
  const host = { Intl: { DateTimeFormat: class { resolvedOptions() { return { timeZone: "Asia/Bangkok" }; } } }, navigator: { languages: ["th-TH", "en"] } };
  assert.deepEqual(browserViewerSettings(host), { time_zone: "Asia/Bangkok", languages: ["th-TH", "en"] });
  assert.deepEqual(browserViewerSettings({ Intl: host.Intl, navigator: {} }).languages, []);
});
