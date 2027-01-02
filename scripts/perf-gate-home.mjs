#!/usr/bin/env node
// The browser half of scripts/perf-gate.py: sign in to a fresh installed Home,
// leave it idle, then open the app that its owner installed and time the frame.
// Protocol: the owner's passkey is the first line in. One JSON line goes out per
// finished step; after all but the last, wait for a line.
import assert from "node:assert/strict";
import { Person } from "./lib/journey.mjs";
import { createInterface } from "node:readline";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { desktopOf } from "./lib/home-place.mjs";

const [base, target] = process.argv.slice(2);
assert(base && target, "usage: perf-gate-home.mjs <Home URL> <the app to open>");
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const say = value => console.log(JSON.stringify(value));
const owner = JSON.parse((await lines.next()).value);
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());

// `Server-Timing: name;dur=1.2, …`: what Home says each part of its answer took.
const parts = text => (text || "").split(",").map(part => part.trim().split(";dur=")).filter(part => part.length === 2)
  .map(([name, ms]) => ({ name, ms: Number(ms) }));

// The files of Home's own pages, each from its request to its last byte.
function watchFiles(page) {
  const times = [];
  page.on("requestfinished", request => {
    if (/^\/(home|apps)\//.test(new URL(request.url()).pathname)) times.push(request.timing().responseEnd);
  });
  return () => {
    const real = times.filter(ms => ms > 0).sort((a, b) => a - b);
    return { files: real.length, middle_ms: real[Math.floor(real.length / 2)] ?? 0, slowest_ms: real.at(-1) ?? 0 };
  };
}

async function openHome() {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: owner.id, isResidentCredential: true, rpId: "localhost", privateKey: owner.key, signCount: owner.count,
    userHandle: Buffer.from(owner.name).toString("base64"),
  } });
  owner.count += 1000;
  const ensured = page.waitForResponse(r => r.url().endsWith("/api/apps/home/runtime/ensure"), { timeout: 180000 });
  ensured.catch(() => {});
  const files = watchFiles(page);
  const asked = performance.now();
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  const pageMs = performance.now() - asked;
  await page.locator("#home-unlock-person").click({ timeout: 60000 });
  const signing = performance.now();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  const shell = await desktopOf(page);
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible" });
  // No limit is promised for these. They say where a slower Home got slower.
  const pages = { first_page_ms: pageMs, desktop_ms: performance.now() - signing, ...files() };
  assert.equal(shell.parentFrame(), null, "the desktop stands in Home's own page");
  const person = new Person(owner.name, base, "desk", context, page);
  // Home starts its app Runtime after sign-in, for as long as this request of
  // its page lasts. Going on sooner would time that start as an app's, and
  // closing sooner would end it.
  const started = await ensured;
  assert((await started.json()).running, "Home's app Runtime runs");
  return { context, page, shell, person, pages, runtime: parts(started.headers()["server-timing"]) };
}

try {
  const first = await openHome();
  await first.person.later();
  await first.context.close();
  say({ step: "idle", app_runtime_start: first.runtime });
  await lines.next();

  const { context, page, shell, person, pages } = await openHome();
  // Later is remembered on the second visit.
  assert(!await shell.locator('[data-id="wish.around"]').isVisible(), "Home greets this person once");
  // Home prepares its own apps now. The gate waits for that, so that the
  // opening is not timed together with it.
  say({ step: "desktop" });
  await lines.next();

  // The click and the frame are in one page, so one clock reads both.
  await shell.evaluate(target => {
    window.perfGate = new Promise(resolve => {
      let pressed;
      window.addEventListener("click", event => {
        if (pressed === undefined && event.target.closest(`[data-id="app.${target}"]`)) pressed = event.timeStamp;
      }, true);
      const look = () => {
        const frame = [...document.querySelectorAll(`section.window[data-target="${target}"] .desk-screen`)].at(-1);
        if (pressed !== undefined && frame?.checkVisibility({ opacityProperty: true, visibilityProperty: true })) {
          const body = frame.querySelector('[data-frame-part="body"]');
          if (body?.innerText.trim() && body.getClientRects().length) {
            requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - pressed)));
            return;
          }
        }
        requestAnimationFrame(look);
      };
      look();
    });
  }, target);

  const answer = page.waitForResponse(
    r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target,
  );
  const painted = page.waitForResponse(async r => r.url().endsWith("/api/apps/home/frame/shown")
    && r.request().postDataJSON().app === (await (await answer).json()).opening, { timeout: 60000 });
  // What fails first is reported, not one of these waits when the browser closes.
  for (const wait of [answer, painted]) wait.catch(() => {});
  await person.press(target);
  const response = await answer;
  const reply = await response.json();
  assert.equal(response.status(), 200, `${target} launch: ${reply.code || "unexpected answer"}`);
  assert.equal(reply.attach_kind, "component", `${target} opens as a standard component app`);
  const steps = parts(response.headers()["server-timing"]);
  const visible = await Promise.race([
    shell.evaluate(() => window.perfGate),
    new Promise((_, refuse) => setTimeout(() => refuse(new Error(`${target} showed no readable frame in 60 seconds`)), 60000).unref()),
  ]);
  assert.equal((await painted).status(), 204, "Home recorded the painted opening");
  const answered = await page.evaluate(() => {
    const call = performance.getEntriesByType("resource").filter(row => row.name.endsWith("/api/apps/home/launch")).at(-1);
    return call.responseEnd - call.startTime;
  });
  await context.close();
  say({ step: "opened", opening: reply.opening, visible_ms: visible, launch_answer_ms: answered, steps, pages });
} finally {
  process.stdin.destroy();
  await browser.close();
}
