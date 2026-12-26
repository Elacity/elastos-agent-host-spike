#!/usr/bin/env node
// The browser half of scripts/perf-gate.py: sign in to a fresh installed Home,
// leave it idle, then open Documents for the first time and time the frame.
// Protocol: print one JSON line per finished step; after the first, wait for a line.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: perf-gate-home.mjs <Home URL>");
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const say = value => console.log(JSON.stringify(value));
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());

async function openHome(credentials) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  for (const credential of credentials) await cdp.send("WebAuthn.addCredential", { authenticatorId, credential });
  const ensured = page.waitForResponse(r => r.url().endsWith("/api/apps/home/runtime/ensure"), { timeout: 180000 });
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  if (credentials.length) {
    await page.locator("#home-unlock-person").click({ timeout: 60000 });
  } else {
    await page.locator("#home-unlock-name").fill("Performance gate", { timeout: 60000 });
    await page.locator("#home-unlock-primary").click();
  }
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible" });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  // Home starts its app Runtime after sign-in, for as long as this request of
  // its page lasts. Going on sooner would time that start as an app's, and
  // closing sooner would end it.
  const started = await ensured;
  assert((await started.json()).running, "Home's app Runtime runs");
  return { context, page, shell, credentials: async () => (await cdp.send("WebAuthn.getCredentials", { authenticatorId })).credentials };
}

try {
  const first = await openHome([]);
  const credentials = await first.credentials();
  await first.context.close();
  say({ step: "idle" });
  await lines.next();

  const { context, page, shell } = await openHome(credentials);
  const homeToken = await page.locator("#active-shell-frame").evaluate(frame =>
    new URLSearchParams(new URL(frame.dataset.route || frame.src, location.href).hash.slice(1)).get("home_token"));
  const launch = async (target, query = {}) => {
    const answer = page.waitForResponse(r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target);
    // The click comes from Home's page, which reads its clock in the same step: this script's own way to the browser is
    // not counted. It reaches the desktop as an event, as a person's does, and the desktop asks Home for the app. Both
    // ends are read in Home's page: a frame's clock begins at the computer's time of day, which may be set back.
    await shell.evaluate(message => addEventListener("message", function clicked(event) {
      if (event.source !== parent || event.data !== message.requestId) return;
      removeEventListener("message", clicked);
      parent.postMessage(message, "*");
    }), { type: "home:launch-target", requestId: `perf-${target}`, target, query, homeToken });
    const started = await page.evaluate(click => {
      const started = performance.now();
      document.querySelector("#active-shell-frame").contentWindow.postMessage(click, "*");
      return started;
    }, `perf-${target}`);
    const response = await answer;
    const reply = await response.json();
    assert.equal(response.status(), 200, `${target} launch: ${reply.code || "unexpected answer"}`);
    return { started, reply };
  };
  // Library saves the one file Documents will show. Documents itself has not run yet.
  const library = (await launch("library")).reply;
  const token = new URLSearchParams(new URL(library.route, base).hash.slice(1)).get("home_token");
  const root = await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return (await fetchJson("/api/apps/home/summary")).browser_state.localhost_root;
  });
  const uri = `${root}/Documents/perf-gate.md`;
  const written = await context.request.post(`${base}/api/provider/object/write`, {
    headers: { "x-elastos-home-token": token, origin: "null", referer: `${base}/apps/library/` },
    data: { uri, data: Buffer.from("# First open\n\nBody.\n").toString("base64") },
  });
  assert.equal(written.status(), 200, "the document is saved");
  // The page itself records the first painted frame that holds the app's button.
  await page.evaluate(() => {
    window.perfGateVisible = new Promise(resolve => {
      const look = () => {
        const button = [...document.querySelectorAll('#home-v2-frame[data-app="documents"] button')]
          .find(item => item.textContent.trim() === "Outline" && item.getClientRects().length);
        if (button) resolve(performance.now());
        else requestAnimationFrame(look);
      };
      look();
    });
  });
  const { started, reply } = await launch("documents", { uri });
  assert.equal(reply.attach_kind, "component", "Documents opens as a standard component app");
  const visible = await Promise.race([
    page.evaluate(() => window.perfGateVisible),
    new Promise((_, refuse) => setTimeout(() => refuse(new Error("Documents showed no frame in 60 seconds")), 60000).unref()),
  ]);
  const answered = await page.evaluate(() => {
    const calls = performance.getEntriesByType("resource").filter(row => row.name.endsWith("/api/apps/home/launch"));
    return calls.at(-1).responseEnd;
  });
  await context.close();
  say({ step: "opened", visible_ms: visible - started, launch_answer_ms: answered - started });
} finally {
  process.stdin.destroy();
  await browser.close();
}
