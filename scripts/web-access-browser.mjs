#!/usr/bin/env node
// The owner allows an address in Marketplace, in Home's own page and a real browser: open Media, read the sentence, press
// Allow, read Home's question and Home's box, confirm with the passkey, and see the item. Then the same shelf at phone
// size. Marketplace is the sealed app that a release brings, and Home draws its screen.
// scripts/v3-acceptance/path-09-messages-and-web.py starts the installed Home and calls this.
// With "-" for the name any item counts that Home really got from the public list. With "gone" the owner has taken the yes
// back: the page must ask again and show no item.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { readable as readableIn } from "./lib/readable-words.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { narrow, openScreen, readyDesktop, screensOf } from "./lib/home-place.mjs";

let [base, item, picture] = process.argv.slice(2);
const real = item === "-";
assert(base && item, "usage: web-access-browser.mjs <Home address> <name of the item> [folder for pictures]");
const { name, id, key, count, hosts, gone } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const wait = { timeout: 60000 };
const readable = (page, frame, words) => readableIn(page, frame, words, wait);

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// The items that other people offer. A title that the page cuts off cannot be read whole.
const offered = (frame) => frame.locator('.s-rows[data-look="tiles"] [role="option"]');
async function realItem(frame) {
  const end = Date.now() + wait.timeout;
  while (Date.now() < end) {
    for (const row of await offered(frame).all()) {
      const title = row.locator(".s-title").first();
      const seen = await title.evaluate((node) => ({
        whole: node.scrollWidth <= node.clientWidth && node.scrollHeight <= node.clientHeight + 1, words: node.innerText.trim(),
      }), undefined, { timeout: 2000 }).catch(() => null); // the list may be drawn anew at this moment
      if (seen?.whole && seen.words && seen.words !== "No longer there") return seen.words;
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
  const shell = await readyDesktop(page, wait);
  // Home brings back the windows that were open, so there may be one already.
  const frame = await openScreen(shell, "marketplace", { wait });
  await frame.getByRole("option", { name: /^Media/ }).first().click(wait);
  await frame.getByRole("heading", { name: "Media", exact: true }).first().waitFor({ state: "visible", ...wait });

  const ask = frame.getByRole("group", { name: "Permission", exact: true });
  await ask.getByRole("button", { name: "Allow", exact: true }).waitFor({ state: "visible", ...wait });
  // A Marketplace that went on says what it knew before, until Home has answered the look of this opening.
  let sentence;
  for (const end = Date.now() + wait.timeout; ; await page.waitForTimeout(200)) {
    sentence = await ask.getByText(/^Marketplace needs your permission/).innerText();
    if (hosts.every((host) => sentence.includes(host)) || Date.now() > end) break;
  }
  for (const host of hosts) assert(sentence.includes(host), `the sentence leaves out ${host}: ${sentence}`);
  await readable(page, frame, sentence);
  if (real) assert.equal(await offered(frame).count(), 0, "an item is there although no address is allowed");
  else assert.equal(await frame.getByText(item).count(), 0, "the item is there before the owner allowed its address");
  if (gone) {
    await page.waitForTimeout(5000); // a late answer would show now
    assert.equal(await offered(frame).count(), 0, "an item came although the owner took the yes back");
    await readable(page, frame, sentence);
    assert.deepEqual(strangers, [], "Home's page asked another address");
    console.log("PASS no item after the owner took the yes back");
  } else {
    // The box stands beside the passkey. It is read while Home prepares that question.
    const read = Promise.withResolvers();
    await page.route("**/api/auth/passkey-step-up/begin", async (route) => { await read.promise; return route.continue(); });
    await ask.getByRole("button", { name: "Allow", exact: true }).click(wait);
    // Home's own question, never the app's: whose it is, and each address.
    const question = frame.locator("dialog.s-home-sheet[open]");
    await question.waitFor({ state: "visible", ...wait });
    const asks = await question.innerText();
    assert(asks.includes("Home asks") && asks.includes("“Marketplace” asked for this."), `the question does not say whose it is: ${asks}`);
    for (const host of hosts) assert(asks.includes(host), `Home's question leaves out ${host}: ${asks}`);
    if (picture) await page.screenshot({ path: `${picture}/home-question.png` });
    await question.getByRole("button", { name: /^Allow/ }).click(wait);

    const box = page.locator("#home-web-access");
    await box.waitFor({ state: "visible", ...wait });
    assert.deepEqual(await box.locator("li").allInnerTexts(), hosts, "Home's box lists other addresses");
    for (const host of hosts) await readable(page, page.mainFrame(), host);
    if (picture) await page.screenshot({ path: `${picture}/home-asks.png` });
    assert.deepEqual(await box.getByRole("button").allInnerTexts(), ["Cancel"], "Home's box asks a second time");
    read.resolve();
    await box.waitFor({ state: "hidden", ...wait });

    if (real) item = await realItem(frame);
    await readable(page, frame, item);
    // Nobody asks again for what was allowed. Home can have found out meanwhile that the copy of a publisher does not
    // answer: then the sentence is about that address alone.
    for (const end = Date.now() + wait.timeout; ;) {
      const said = (await ask.allInnerTexts()).join(" ");
      if (!hosts.some((host) => said.includes(host))) break;
      assert(Date.now() < end, `Marketplace still asks for what the owner allowed: ${said}`);
      await page.waitForTimeout(200);
    }
    if (picture) await page.screenshot({ path: `${picture}/item-desktop.png` });
    console.log("PASS the item appears after Allow, at desktop size");

    await page.setViewportSize({ width: 390, height: 844 });
    await shell.locator('body[data-form-factor="phone"]:not([data-stage-reset])').waitFor({ state: "attached", ...wait });
    await narrow(frame, wait);
    if (real) item = await realItem(frame); // another width cuts off other titles
    await readable(page, frame, item);
    if (picture) await page.screenshot({ path: `${picture}/item-phone.png` });
    console.log("PASS the item is there at phone size");
    assert.deepEqual(strangers, [], "Home's page asked another address");
  }
} catch (error) {
  console.error(error);
  // What Marketplace says at that moment names the address that it still waits for.
  for (const page of browser.contexts().flatMap((context) => context.pages())) {
    const market = screensOf(page, "marketplace").last();
    console.error(`Marketplace says: ${await market.innerText({ timeout: 5000 }).catch(() => "nothing")}`);
  }
  process.exitCode = 1;
} finally {
  await browser.close();
}
