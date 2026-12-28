#!/usr/bin/env node
// The owner allows an address in Marketplace, in Home's own page and a real browser: read the sentence, press Allow,
// read Home's box, confirm with the passkey, and see the item. Then the same shelf at phone size.
// scripts/v3-acceptance/path-09-messages-and-web.py starts the installed Home and calls this.
// With "-" for the name any item counts that Home really got from the public list. With "gone" the owner has taken the yes
// back: the page must ask again and show no item.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { openInstalledApp } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

let [base, item, picture] = process.argv.slice(2);
const real = item === "-";
assert(base && item, "usage: web-access-browser.mjs <Home address> <name of the item> [folder for pictures]");
const { name, id, key, count, hosts, gone } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Whether these words can be seen. Pictures decide, whatever may hide the words: the place where they are changes when
// only the paint of the letters is taken away, and is the same again afterwards. That holds at the beginning, middle and end of
// every line, so half covered words do not count.
async function visible(page, frame, words) {
  const { width, height } = page.viewportSize();
  for (const element of await frame.getByText(words, { exact: true }).elementHandles()) {
    const box = await element.boundingBox();
    if (!box) continue;
    const spots = await element.evaluate((node, box) => {
      const own = node.getBoundingClientRect();
      const range = document.createRange();
      range.selectNodeContents(node);
      const lines = [...range.getClientRects()].filter((line) => line.width > 0 && line.height > 0);
      return lines.flatMap((line) => [0, 0.5, 1].map((part) => {
        const wide = Math.min(24, line.width); // room for a letter
        const x = box.x + line.left - own.left + (line.width - wide) * part;
        return { x, y: box.y + line.top - own.top, width: wide, height: line.height };
      }));
    }, box);
    const inside = spots.every((spot) => spot.x >= 0 && spot.y >= 0 && spot.x + spot.width <= width && spot.y + spot.height <= height);
    if (!spots.length || !inside) continue;
    const look = async () => {
      const pictures = [];
      for (const clip of spots) pictures.push((await page.screenshot({ clip })).toString("base64"));
      return pictures;
    };
    const before = await look();
    const style = await element.evaluate((node) => {
      const style = node.style.cssText;
      node.style.setProperty("transition", "none", "important");
      node.style.setProperty("-webkit-text-fill-color", "transparent", "important");
      return style;
    });
    const without = await look();
    // Home's page refuses a style attribute that is set as text, so it is put back this way.
    await element.evaluate((node, style) => { node.style.cssText = style; }, style);
    const after = await look();
    if (before.every((picture, at) => picture !== without[at] && picture === after[at])) return true;
  }
  return false;
}

// A person can read these words, twice in a row, in a page of this width.
async function readable(page, frame, words) {
  const end = Date.now() + wait.timeout;
  for (let steady = 0; steady < 2;) {
    assert(Date.now() < end, `nobody could read "${words}" at a width of ${page.viewportSize().width}`);
    await frame.getByText(words, { exact: true }).first().scrollIntoViewIfNeeded(wait);
    await page.waitForTimeout(200);
    steady = await visible(page, frame, words) ? steady + 1 : 0;
  }
}

// The title of a card that is about an item in Home's own answer. A title that the page cuts off cannot be read whole.
async function realItem(frame, items) {
  const end = Date.now() + wait.timeout;
  while (Date.now() < end) {
    for (const entry of items()) {
      const title = frame.locator(`.store-row-media[data-id="${entry.ledger}:${entry.tokenId}"] .card-title`).first();
      if (!await title.count()) continue;
      const whole = await title.evaluate((node) => node.scrollWidth <= node.clientWidth && node.scrollHeight <= node.clientHeight + 1);
      const words = (await title.innerText()).trim();
      if (whole && words) return words;
    }
    await new Promise((done) => setTimeout(done, 500));
  }
  throw new Error("no real item appeared after the owner allowed the address");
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
  let items = []; // what Home gave the page last
  page.on("response", async (response) => {
    if (new URL(response.url()).pathname !== "/api/apps/marketplace/items" || !response.ok()) return;
    items = (await response.json().catch(() => ({}))).items ?? [];
  });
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
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);

  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  const frame = await openInstalledApp(page, "marketplace");
  await frame.locator('[data-destination="media"]').first().click(wait);

  const ask = frame.locator(".store-web-access");
  await ask.locator("button").waitFor({ state: "visible", ...wait });
  const sentence = await ask.locator("p").innerText();
  for (const host of hosts) assert(sentence.includes(host), `the sentence leaves out ${host}: ${sentence}`);
  await readable(page, frame, sentence);
  if (real) assert.equal(await frame.locator(".store-row-media").count(), 0, "an item is there although no address is allowed");
  else assert.equal(await frame.getByText(item).count(), 0, "the item is there before the owner allowed its address");
  if (gone) {
    await page.waitForTimeout(5000); // a late answer would show now
    assert.equal(await frame.locator(".store-row-media").count(), 0, "an item came although the owner took the yes back");
    await readable(page, frame, sentence);
    assert.deepEqual(strangers, [], "Home's page asked another address");
    console.log("PASS no item after the owner took the yes back");
  } else {
    // The box stands beside the passkey. It is read while Home prepares that question.
    const read = Promise.withResolvers();
    await page.route("**/api/auth/passkey-step-up/begin", async (route) => { await read.promise; return route.continue(); });
    await ask.locator("button").click(wait);

    const box = page.locator("#home-web-access");
    await box.waitFor({ state: "visible", ...wait });
    assert.deepEqual(await box.locator("li").allInnerTexts(), hosts, "Home's box lists other addresses");
    for (const host of hosts) await readable(page, page.mainFrame(), host);
    if (picture) await page.screenshot({ path: `${picture}/home-asks.png` });
    assert.deepEqual(await box.getByRole("button").allInnerTexts(), ["Cancel"], "Home's box asks a second time");
    read.resolve();
    await box.waitFor({ state: "hidden", ...wait });

    if (real) item = await realItem(frame, () => items);
    await readable(page, frame, item);
    await ask.waitFor({ state: "detached", ...wait });
    if (picture) await page.screenshot({ path: `${picture}/item-desktop.png` });
    console.log("PASS the item appears after Allow, at desktop size");

    await page.setViewportSize({ width: 390, height: 844 });
    await shell.locator('body[data-form-factor="phone"]:not([data-stage-reset])').waitFor({ state: "attached", ...wait });
    if (real) item = await realItem(frame, () => items); // another width cuts off other titles
    await readable(page, frame, item);
    if (picture) await page.screenshot({ path: `${picture}/item-phone.png` });
    console.log("PASS the item is there at phone size");
    assert.deepEqual(strangers, [], "Home's page asked another address");
  }
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await browser.close();
}
