// DEMO-ISSUES A: the Elacity Player in a real browser, under the document
// policy Runtime serves for it.
//
// The Player attaches every protected video through
// `URL.createObjectURL(MediaSource)` (player.js). Whether the browser lets a
// `blob:` URL load is decided by the document's `media-src`, which Runtime
// sets in `shell_content_security_policy` (browser_capsules.rs). This test
// builds that exact policy from the Runtime source, serves the real Player
// files under it, and plays a real DASH v2 item (avc1.640028 + mp4a.40.2,
// the Player's pinned pair) through stub `/api/provider/object/*` routes.
//
// The control serves the same Player and media under the same policy with
// only `blob:` added to `media-src`, so nothing else on the client path
// (open parse, MediaSource, append, play) is left unproven.
//
// The product smoke browser must decode H.264/AAC. The synthetic item is
// checked in so a missing encoder can never turn playback into a skipped test.

import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { compileFunction } from "node:vm";

import { readDashItem } from "./lib/elacity-player-dash-fixture/item.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const repoRoot = fileURLToPath(new URL("../", import.meta.url));
const playerRoot = join(repoRoot, "capsules/elacity-player/browser");
const capsulePolicySource = join(
  repoRoot,
  "elastos/crates/elastos-server/src/api/browser_capsules.rs",
);
const MINT = "4".repeat(64);
const HANDLE = "5".repeat(64);
const SECOND = "6".repeat(64);

// 5b's smoke is an executable without exports. Use its actual Home page and
// Runtime stand-in without also starting the other smoke's browser and clocks.
function tabFixture() {
  const source = readFileSync(new URL("./home-tab-smoke.mjs", import.meta.url), "utf8");
  const start = source.indexOf("const header =");
  const end = source.indexOf("async function exercise(");
  assert.ok(start >= 0 && end > start);
  return compileFunction(source.slice(start, end) + "\nreturn { homePage, ...runtime() };", ["assert"])(assert);
}

/**
 * The policy `shell_content_security_policy` returns for the
 * `elacity-player` document, read from the Runtime source so this test
 * follows the code rather than a copy of it.
 */
function runtimePlayerPolicy(homeSource) {
  const source = readFileSync(capsulePolicySource, "utf8");
  const media = source.match(/"elacity-player" => Some\(\("", "", format!\("([^"]+)"\)\)\)/);
  const template = source.match(
    /"(sandbox allow-scripts allow-forms\{modals\} allow-downloads; default-src \{home_source\};[^"]*\{media\}[^"]*)"/,
  );
  assert.ok(media, "browser_capsules.rs: the elacity-player media directive was not found");
  assert.ok(template, "browser_capsules.rs: the viewer policy template was not found");
  return template[1]
    .replaceAll("{modals}", "")
    .replaceAll("{script_extra}", "")
    .replaceAll("{img_extra}", "")
    .replaceAll("{media}", media[1])
    .replaceAll("{frame_ancestors}", "; frame-ancestors 'none'")
    .replaceAll("{home_source}", homeSource);
}

function withBlobMedia(policy) {
  return policy.replace(/media-src ([^;]+)/, "media-src $1 blob:");
}

const CONTENT_TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".png": "image/png" };

function pendingOpen(stage) {
  const awaitingWallet = stage === "rights_approval";
  const now = Math.floor(Date.now() / 1000);
  return {
    status: "error",
    code: "library_error",
    message: "Runtime custody viewer release is pending",
    open_progress: {
      schema: "elastos.protected-content.open-progress/v1",
      stage,
      resumable: true,
      awaits_person: awaitingWallet,
      connector_id: awaitingWallet ? "metamask" : null,
      approval_request_id: awaitingWallet ? "approval-7" : null,
      expires_at: awaitingWallet ? now + 290 : null,
      ready_at: awaitingWallet ? null : now + 15,
    },
  };
}

/** The Player's own files under `policy`, and a provider that serves `item`. */
async function startPlayerHome(item, policyFor, waitForFinality, tabs) {
  const calls = { open_viewer: 0, read_viewer: 0, close_viewer: 0 };
  const openRequests = [];
  const closed = new EventEmitter();
  const streams = new Map([[MINT, { item, nextPart: 0, closes: 0 }]]);
  if (tabs) streams.set(SECOND, {
    item: readDashItem(SECOND, "7".repeat(64)), nextPart: 0, closes: 0, failOnce: true,
  });
  const server = createServer((req, res) => {
    const url = new URL(req.url, "http://placeholder");
    const cors = {
      "access-control-allow-origin": "*",
      "access-control-allow-headers": "content-type, x-elastos-home-token",
      "access-control-allow-methods": "GET, POST",
      "cache-control": "no-store",
    };
    if (req.method === "OPTIONS") {
      res.writeHead(204, cors);
      res.end();
      return;
    }
    const send = (status, type, body, extra = {}) => {
      res.writeHead(status, { ...cors, "content-type": type, ...extra });
      res.end(body);
    };
    if (tabs && url.pathname === "/home/") return send(200, "text/html", tabs.homePage);
    if (tabs && /^\/apps\/home\/(home-tab|tab-client|words|words-client|yes-no-sheet|answers|style)\.(js|css)$/.test(url.pathname)) {
      const file = url.pathname.split("/").pop();
      return send(200, CONTENT_TYPES[file.slice(file.lastIndexOf("."))],
        readFileSync(join(repoRoot, "capsules/home/browser", file)));
    }
    if (url.pathname.startsWith("/api/provider/object/") || (tabs && url.pathname === "/api/apps/home/tab")) {
      const op = url.pathname.slice("/api/provider/object/".length);
      let body = "";
      req.on("data", (chunk) => (body += chunk));
      req.on("end", () => {
        const request = JSON.parse(body);
        if (url.pathname === "/api/apps/home/tab") {
          assert.equal(req.method, "POST");
          return send(200, "application/json", JSON.stringify(tabs.call(request)));
        }
        const stream = streams.get(request.mint_id);
        assert.ok(stream);
        const { open, parts } = stream.item;
        calls[op] = (calls[op] ?? 0) + 1;
        const json = (data) => send(200, "application/json", JSON.stringify({ status: "ok", data }));
        if (op === "open_viewer") {
          openRequests.push(request);
          if (stream.failOnce) {
            stream.failOnce = false;
            return send(503, "application/json", JSON.stringify({ status: "error" }));
          }
          const stage = waitForFinality && ["finalizing", "rights_approval"][openRequests.length - 1];
          if (stage) return send(409, "application/json", JSON.stringify(pendingOpen(stage)));
          stream.nextPart = 0;
          return json(open);
        }
        assert.equal(request.viewer_session_handle, open.viewer_session_handle);
        if (op === "close_viewer") {
          stream.closes++;
          closed.emit(request.mint_id);
          return json({ closed: true });
        }
        if (op === "read_viewer") {
          const part = parts[stream.nextPart];
          const asked = request.segment_index ?? null;
          if (!part || asked !== part.segmentIndex) {
            return send(409, "application/json", JSON.stringify({ status: "error", message: "out of order" }));
          }
          stream.nextPart += 1;
          return json({
            schema: "elastos.library.runtime-custody-viewer-part/v1",
            mint_id: open.mint_id,
            viewer_session_handle: open.viewer_session_handle,
            encoding: "base64",
            data: part.bytes.toString("base64"),
          });
        }
        send(404, "application/json", "{}");
      });
      return;
    }
    if (url.pathname === "/apps/home/home-navigation-client.js") {
      send(200, "text/javascript", "export function createHomeNavigationClient() { return { setQuery() {} }; }");
      return;
    }
    if (url.pathname.startsWith("/apps/elacity-player/")) {
      const relative = url.pathname.slice("/apps/elacity-player/".length) || "index.html";
      try {
        const bytes = readFileSync(join(playerRoot, relative));
        const extension = relative.slice(relative.lastIndexOf("."));
        const extra = relative === "index.html" ? { "content-security-policy": policyFor(origin) } : {};
        send(200, CONTENT_TYPES[extension] ?? "application/octet-stream", bytes, extra);
      } catch {
        send(404, "text/plain", "not found");
      }
      return;
    }
    send(404, "text/plain", "not found");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  return { origin, calls, streams, closed, openRequests, partsTotal: item.parts.length,
    partsRead: () => streams.get(MINT).nextPart, close: () => server.close() };
}

/** Opens the Player as Home launches it and reports where playback ended. */
async function playUnder(policyFor, { waitForFinality = false } = {}) {
  let home;
  let browser;
  const consoleLines = [];
  try {
    home = await startPlayerHome(readDashItem(MINT, HANDLE), policyFor, waitForFinality);
    const { chromium } = await importProductSmokePlaywright();
    browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
    const page = await browser.newPage();
    page.on("console", (message) => consoleLines.push(`${message.type()}: ${message.text()}`));
    await page.goto(`${home.origin}/apps/elacity-player/?mint_id=${MINT}#home_token=demo-home-token`);
    if (waitForFinality) {
      const overlay = page.locator("#player-overlay-text");
      await overlay.filter({ hasText: /Your media is confirmed\. It plays on its own when it is ready/ }).waitFor({ timeout: 5_000 });
      assert.equal(home.calls.open_viewer, 1);
      assert.equal(home.calls.read_viewer, 0);
      assert.equal(await page.locator(".player-action:visible").count(), 0);

      await overlay.filter({ hasText: /approve playing this in metamask/i }).waitFor({ timeout: 20_000 });
      assert.equal(home.calls.open_viewer, 2);
      assert.equal(home.calls.read_viewer, 0);
      assert.equal(await page.locator(".player-action:visible").count(), 0);
    }
    // Chromium can refuse unprompted playback. Follow the visible Player
    // control in that case. The Wallet journey must still start on its own.
    const deadline = Date.now() + 20_000;
    const remaining = () => Math.max(1, deadline - Date.now());
    if (!waitForFinality) {
      const status = page.locator('#player-status:is([data-state="ready"], [data-state="error"])');
      await status.waitFor({ timeout: remaining() });
      const prompt = page.locator('#player-status[data-state="ready"]').filter({ hasText: /^Tap Play to start$/ });
      if (await prompt.isVisible()) {
        await page.locator("#player-video[controls]").click({ timeout: remaining() });
      }
    }
    await page
      .waitForFunction(
        () => {
          const status = document.getElementById("player-status")?.dataset.state;
          const video = document.getElementById("player-video");
          return status === "error" || (video && video.currentTime > 0.5);
        },
        undefined,
        { timeout: remaining() },
      )
      .catch(() => {});
    const seen = await page.evaluate(() => {
      const video = document.getElementById("player-video");
      return {
        status: document.getElementById("player-status")?.textContent ?? "",
        state: document.getElementById("player-status")?.dataset.state ?? "",
        currentTime: video?.currentTime ?? 0,
        mediaError: video?.error ? video.error.code : null,
        src: video?.currentSrc ?? "",
      };
    });
    return { ...seen, calls: { ...home.calls }, openRequests: home.openRequests, partsRead: home.partsRead(), partsTotal: home.partsTotal, console: consoleLines };
  } finally {
    await browser?.close();
    home?.close();
  }
}

test("the Player plays a protected DASH v2 item under the policy Runtime serves for it", async () => {
  const seen = await playUnder(runtimePlayerPolicy);
  assert.notEqual(
    seen.status,
    "Playback failed.",
    `the Player failed before reading any media: ${JSON.stringify(seen, null, 2)}`,
  );
  assert.equal(seen.partsRead, seen.partsTotal, JSON.stringify(seen, null, 2));
  assert.ok(seen.currentTime > 0.5, JSON.stringify(seen, null, 2));
});

test("control: the same Player and item play once media-src also allows blob:", async () => {
  const seen = await playUnder((origin) => withBlobMedia(runtimePlayerPolicy(origin)));
  assert.equal(seen.mediaError, null, JSON.stringify(seen, null, 2));
  assert.equal(seen.calls.open_viewer, 1);
  assert.equal(seen.partsRead, seen.partsTotal, JSON.stringify(seen, null, 2));
  assert.ok(seen.currentTime > 0.5, JSON.stringify(seen, null, 2));
});

test("the Player retries after chain finality and plays once Wallet approval is ready", async () => {
  const seen = await playUnder(runtimePlayerPolicy, { waitForFinality: true });
  assert.deepEqual(seen.openRequests, Array.from({ length: 3 }, () => ({ mint_id: MINT })));
  assert.equal(seen.partsRead, seen.partsTotal, JSON.stringify(seen, null, 2));
  assert.ok(seen.currentTime > 0.5, JSON.stringify(seen, null, 2));
});

async function playerTabs(t) {
  const tabs = tabFixture();
  const home = await startPlayerHome(readDashItem(MINT, HANDLE), runtimePlayerPolicy, false, tabs);
  t.after(() => home.close());
  const { chromium } = await importProductSmokePlaywright();
  const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  const context = await browser.newContext({ isMobile: true, hasTouch: true, viewport: { width: 375, height: 667 } });
  context.setDefaultTimeout(5000);
  const source = await context.newPage();
  await source.goto(home.origin + "/home/");
  async function open(mint_id) {
    const answer = tabs.launch("elacity-player", { mint_id });
    await source.evaluate(answer => begin(answer, false), answer);
    const link = source.getByRole("link", { name: "Open Player in a new tab" });
    const next = context.waitForEvent("page");
    await link.tap();
    const tab = await next;
    await tab.waitForLoadState();
    assert.equal(tab.url(), home.origin + "/apps/elacity-player/#opening=" + answer.opening);
    assert.equal(await tab.evaluate(() => window.opener), null);
    await source.waitForFunction(() => answers.length);
    assert.deepEqual(await source.evaluate(() => answers.splice(0)), [true]);
    const row = tabs.rows.get(answer.opening);
    assert.deepEqual([row.reads, row.request.successes], [1, 1]);
    return { tab, row, video: tab.locator("video"), stream: home.streams.get(mint_id) };
  }
  return { home, open, source, context };
}

test("two Player tabs seek and retry separately, then Back stops only the second film", async t => {
  const { home, open, source, context } = await playerTabs(t);
  const first = await open(MINT);
  await first.tab.waitForFunction(() => {
    const ranges = document.querySelector("video").buffered;
    return ranges.length && ranges.end(0) > 2.5;
  });
  const play = first.tab.locator("#player-play");
  if (await play.isVisible()) await play.tap();
  await first.video.evaluate(video => { video.pause(); video.currentTime = 0.5; });
  await first.tab.waitForFunction(() => !document.querySelector("video").seeking);

  // A phone can require a fresh tap even after the purchase and launch taps.
  await context.addInitScript(() => {
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () {
      HTMLMediaElement.prototype.play = play;
      return Promise.reject(new DOMException("Tap to play", "NotAllowedError"));
    };
  });
  const second = await open(SECOND);
  await second.tab.getByRole("button", { name: "Open Library" }).waitFor();
  await second.tab.getByRole("button", { name: "Try again" }).tap();
  await second.tab.getByRole("button", { name: /Play/ }).tap();
  await second.tab.waitForFunction(() => document.querySelector("video").currentTime > 0.1);
  await second.video.evaluate(video => { video.currentTime = 1.5; });
  await second.tab.waitForFunction(() => document.querySelector("video").currentTime > 1.6);
  assert.equal(await first.video.evaluate(video => video.currentTime), 0.5);
  assert.deepEqual(home.openRequests, [MINT, SECOND, SECOND].map(mint_id => ({ mint_id })));
  for (const { stream, row } of [first, second]) {
    assert.equal(stream.nextPart, stream.item.parts.length);
    assert.equal(stream.closes, 0);
    assert.equal(row.reads, 1);
  }
  await first.video.evaluate(video => video.play());
  const stopped = await second.video.elementHandle();
  const secondClose = once(home.closed, SECOND, { signal: AbortSignal.timeout(5000) });
  await second.tab.evaluate(() => { window.close = () => {}; });
  await second.tab.getByRole("button", { name: "Back", exact: true }).tap();
  await second.tab.getByText(/Close this tab.*Home.*Library/).waitFor();
  assert.equal(second.row.choice, "done");
  assert.deepEqual(await stopped.evaluate(video => [video.paused, video.srcObject, video.getAttribute("src")]),
    [true, null, null]);
  await secondClose;
  assert.equal(second.stream.closes, 1);
  await first.tab.bringToFront();
  const time = await first.video.evaluate(video => video.currentTime);
  await first.tab.waitForFunction(time => {
    const video = document.querySelector("video");
    return !video.paused && !video.muted && video.volume > 0 && video.webkitAudioDecodedByteCount > 0
      && video.currentTime > time + 0.2;
  }, time);
  assert.equal(first.stream.closes, 0);
  const closed = once(home.closed, MINT, { signal: AbortSignal.timeout(5000) });
  await first.tab.close({ runBeforeUnload: true });
  await closed;
  assert.equal(first.stream.closes, 1);
  await source.bringToFront();
  await source.waitForFunction(() => returns.length);
  assert.deepEqual(await source.evaluate(() => [returns, document.activeElement.id, list.scrollTop]),
    [[["done", 7, second.row.answer.opening]], "row", 60]);
});

test("Open Library is a separate destination after a tab playback failure", async t => {
  const { open, source } = await playerTabs(t);
  const { tab, row } = await open(SECOND);
  await tab.getByRole("button", { name: "Back", exact: true }).waitFor();
  await tab.getByRole("button", { name: "Open Library" }).tap();
  await source.bringToFront();
  await source.waitForFunction(() => returns.length);
  assert.deepEqual(await source.evaluate(() => returns), [[{ target: "library" }, 7, row.answer.opening]]);
});

test("a missing tab client replaces loading with a way back to Home", async t => {
  const { bootstrapPlayer } = await import("../capsules/elacity-player/browser/player.js");
  const nodes = {
    "player-overlay-text": { textContent: "Loading media..." },
    "player-status": { hidden: false },
    "player-overlay": { appendChild(link) { this.link = link; } },
  };
  globalThis.window = { location: { hash: "#opening=first" } };
  window.top = window;
  globalThis.document = { getElementById: id => nodes[id], createElement: tag => ({ tag }) };
  t.after(() => { delete globalThis.window; delete globalThis.document; });

  // Node cannot import the Home module at its browser-only absolute path.
  await bootstrapPlayer();
  assert.equal(nodes["player-overlay-text"].textContent, "The page could not load. Return to Home and try again.");
  assert.equal(nodes["player-status"].hidden, true);
  const { tag, href, textContent } = nodes["player-overlay"].link;
  assert.deepEqual([tag, href, textContent], ["a", "/home/", "Open Home"]);
});

test("the 5b client accepts the purchase before playback and releases it before returning", async t => {
  const { openPlayerTab } = await import("../capsules/elacity-player/browser/player.js");
  const { createTabClient } = await import("../capsules/home/browser/tab-client.js");
  const tabs = tabFixture();
  const answer = tabs.launch("elacity-player", { mint_id: MINT });
  const row = tabs.rows.get(answer.opening);
  const calls = [];
  const element = () => Object.assign(new EventTarget(), {
    style: {}, dataset: {}, append() {}, replaceChildren() {}, showModal() {},
    appendChild() {}, removeChild() {}, removeAttribute() {},
  });
  const video = Object.assign(element(), {
    pause() { calls.push("pause"); },
    webkitDisplayingFullscreen: true,
    webkitExitFullscreen() { calls.push("fullscreen exit"); },
  });
  const nodes = new Map([["player-video", video]]);
  const location = { hash: "#opening=" + answer.opening };
  const globals = {
    location, window: Object.assign(new EventTarget(), { location, close() { calls.push("close"); } }),
    document: Object.assign(new EventTarget(), {
      body: element(), createElement: element,
      getElementById(id) {
        if (!nodes.has(id)) nodes.set(id, element());
        return nodes.get(id);
      },
    }),
    MediaSource: class {},
    async fetch(url, options) {
      const request = JSON.parse(options.body);
      if (url === "/api/apps/home/tab") {
        calls.push(request.action);
        return Response.json(tabs.call(request));
      }
      calls.push([url, request]);
      return Response.json({ status: "error" }, { status: 503 });
    },
  };
  for (const [key, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    t.after(() => previous ? Object.defineProperty(globalThis, key, previous) : delete globalThis[key]);
    globalThis[key] = value;
  }
  await openPlayerTab(createTabClient);
  t.after(() => globals.window.dispatchEvent(new Event("pagehide")));
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls.slice(0, 3), ["start", "ready", ["/api/provider/object/open_viewer", { mint_id: MINT }]]);
  assert.equal(row.reads, 1);
  assert.equal(row.request.successes, 1);
  assert.equal(nodes.get("player-open-library").hidden, false);
  nodes.get("player-back").dispatchEvent(new Event("click"));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(row.choice, "done");
  assert.deepEqual(calls.slice(-4), ["fullscreen exit", "pause", "done", "close"]);

  const other = tabs.launch("elacity-player", { mint_id: SECOND });
  location.hash = "#opening=" + other.opening;
  nodes.clear();
  nodes.set("player-video", video);
  video.webkitDisplayingFullscreen = false;
  document.fullscreenElement = video;
  document.exitFullscreen = async () => {
    calls.push("fullscreen refused");
    throw new Error("Fullscreen exit refused");
  };
  await openPlayerTab(createTabClient);
  await new Promise(resolve => setImmediate(resolve));
  nodes.get("player-open-library").dispatchEvent(new Event("click"));
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(tabs.rows.get(other.opening).choice, { target: "library" });
  assert.deepEqual(calls.slice(-4), ["fullscreen refused", "pause", "done", "close"]);
  assert.equal(row.choice, "done");
});
