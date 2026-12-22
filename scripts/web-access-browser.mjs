#!/usr/bin/env node
// The owner allows an address in Marketplace, in Home's own page and a real browser: read the sentence, press Allow,
// read Home's box, confirm with the passkey, and see the item. Then the same shelf at phone size.
// scripts/v3-acceptance/path-09-messages-and-web.py starts the installed Home and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, item, picture] = process.argv.slice(2);
assert(base && item, "usage: web-access-browser.mjs <Home address> <name of the item> [folder for pictures]");
const { name, id, key, count, hosts } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Where these words are in their own document, or null while something hides them there. The element that holds the
// words must itself be in front at their beginning, middle and end: words cut off by a parent do not count.
const placeOf = ({ words, most }) => {
  if (innerWidth > most) return null;
  for (const node of document.querySelectorAll("body *")) {
    if (node.children.length || node.textContent.trim() !== words || getComputedStyle(node).visibility !== "visible") continue;
    const range = document.createRange();
    range.selectNodeContents(node);
    const lines = [...range.getClientRects()].filter(({ width, height }) => width > 0 && height > 0);
    const points = lines.flatMap(({ left, top, width, height }) => [0.02, 0.5, 0.98].map((part) => [left + width * part, top + height / 2]));
    if (points.length && points.every(([x, y]) => document.elementFromPoint(x, y) === node)) return points;
  }
  return null;
};

// The same points seen from every page around the frame: nothing of Home's own may lie over the app.
async function uncovered(frame, points) {
  for (let inner = frame; inner.parentFrame(); inner = inner.parentFrame()) {
    const element = await inner.frameElement();
    points = await element.evaluate((node, points) => {
      const { left, top } = node.getBoundingClientRect();
      const moved = points.map(([x, y]) => [x + left + node.clientLeft, y + top + node.clientTop]);
      return moved.every(([x, y]) => document.elementFromPoint(x, y) === node) ? moved : null;
    }, points);
    if (!points) return false;
  }
  return true;
}

// A person can read these words, for a second in a row, in a page of this width.
async function readable(page, frame, words) {
  const { width: most } = page.viewportSize();
  for (let tries = 0, steady = 0; steady < 5; tries += 1) {
    assert(tries < 300, `nobody could read "${words}" at a width of ${most}`);
    await frame.getByText(words, { exact: true }).first().scrollIntoViewIfNeeded(wait);
    await page.waitForTimeout(200);
    const points = await frame.evaluate(placeOf, { words, most });
    steady = points && await uncovered(frame, points) ? steady + 1 : 0;
  }
}

try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  // Home's page must not reach another address either.
  const strangers = [];
  await context.route("**/*", (route) => {
    const url = route.request().url();
    if (/^https?:/.test(url) && new URL(url).origin !== new URL(base).origin) {
      strangers.push(url);
      return route.abort();
    }
    return route.continue();
  });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount: count,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);

  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator("#desktop").waitFor({ state: "visible", ...wait });
  await shell.locator("#setup-sheet-close").click({ timeout: 8000 }).catch(() => {}); // when Home shows its first steps
  await shell.getByRole("button", { name: /^Marketplace\. \d+ window/ }).first().click(wait);
  let frame;
  for (let tries = 0; tries < 300 && !frame; tries += 1) {
    for (const found of page.frames().filter((each) => each.url().includes("/apps/marketplace/"))) {
      if (await (await found.frameElement()).isVisible().catch(() => false)) frame = found;
    }
    if (!frame) await page.waitForTimeout(200);
  }
  assert(frame, "Marketplace did not open");
  await frame.locator('[data-destination="media"]').first().click(wait);

  const ask = frame.locator(".store-web-access");
  await ask.locator("button").waitFor({ state: "visible", ...wait });
  const sentence = await ask.locator("p").innerText();
  for (const host of hosts) assert(sentence.includes(host), `the sentence leaves out ${host}: ${sentence}`);
  await readable(page, frame, sentence);
  assert.equal(await frame.getByText(item).count(), 0, "the item is there before the owner allowed its address");
  await ask.locator("button").click(wait);

  const box = page.locator("#home-web-access");
  await box.waitFor({ state: "visible", ...wait });
  assert.deepEqual(await box.locator("li").allInnerTexts(), hosts, "Home's box lists other addresses");
  for (const host of hosts) await readable(page, page.mainFrame(), host);
  if (picture) await page.screenshot({ path: `${picture}/home-asks.png` });
  await box.locator("#home-web-access-allow").click(wait);

  await readable(page, frame, item);
  await ask.waitFor({ state: "detached", ...wait });
  if (picture) await page.screenshot({ path: `${picture}/item-desktop.png` });
  console.log("PASS the item appears after Allow, at desktop size");

  await page.setViewportSize({ width: 390, height: 844 });
  await shell.locator('body[data-form-factor="phone"]:not([data-stage-reset])').waitFor({ state: "attached", ...wait });
  await readable(page, frame, item);
  if (picture) await page.screenshot({ path: `${picture}/item-phone.png` });
  console.log("PASS the item is there at phone size");
  assert.deepEqual(strangers, [], "Home's page asked another address");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await browser.close();
}
