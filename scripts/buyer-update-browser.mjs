#!/usr/bin/env node
// The buyer opens each of their films once from Home's own page, in a real browser: from Marketplace into the Player, which
// has a tab of its own, with a yes in Wallet when the Player waits for one, until the film plays.
// scripts/v3-acceptance/buyer_update.py starts the installed Home and calls this. Told that this browser has no decoder for
// such a film, it wants to see that this is so, and that the Player opens the film and then says it.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { CONTENT, contentOf, readyDesktop } from "./lib/home-place.mjs";
import { Person, WAIT, until } from "./lib/journey.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, pictures] = process.argv.slice(2);
assert(base && pictures, "usage: buyer-update-browser.mjs <Home address> <folder for pictures>");
const { name, id, key, count, passphrase, films, decoder } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
const person = new Person(name, base, "desk", context, page, pictures);
let step = "sign in";

const shown = (player) => player.evaluate(() => {
  const status = document.getElementById("player-status"), video = document.getElementById("player-video");
  return { state: status?.dataset.state || "", words: status?.textContent || "", time: video?.currentTime || 0,
    width: video?.videoWidth || 0, error: video?.error ? video.error.code : 0 };
});

const NO_DECODER = "This browser cannot play protected media.";

async function approve() {
  const desktop = await person.desktop();
  const rail = desktop.locator('[data-rail="wallet"][data-shown="true"]');
  if (!await rail.isVisible()) await desktop.locator('[data-id="bar.wallet"]').click(WAIT);
  const holder = rail.locator(CONTENT);
  await holder.waitFor(WAIT);
  const wallet = await contentOf(holder, WAIT);
  await person.screen(wallet, "wallet");
  const title = wallet.locator('[data-id="asked.title"]');
  const waiting = wallet.locator('[data-id="waiting"]').getByRole("option");
  const there = async () => await title.isVisible() || await waiting.count();
  // Wallet may still run for the test's own sign-in. A press on Refresh makes it read for this one.
  const soon = Date.now() + 5000;
  while (!await there() && Date.now() < soon) await page.waitForTimeout(250);
  if (!await there()) await wallet.locator('[data-id="refresh.here"]').click(WAIT);
  await until("Wallet shows the request", there);
  const asked = title.filter({ hasText: /^Open paid content$/ });
  // A press while Wallet draws anew is lost, and the person presses again.
  for (let press = 0; press < 5 && !await asked.isVisible(); press += 1) {
    if (!await title.isVisible()) await waiting.first().click({ timeout: 10000 }).catch(() => {});
    await asked.waitFor({ timeout: 5000 }).catch(() => {});
  }
  await asked.waitFor(WAIT);
  await wallet.locator('[data-id="approve"]').click(WAIT);
  const question = page.locator("dialog.home-question");
  await question.getByRole("button", { name: "Approve", exact: true }).click(WAIT);
  await question.waitFor({ state: "detached", ...WAIT });
  await title.waitFor({ state: "hidden", ...WAIT });
  await wallet.getByText("Request signed.", { exact: true }).first().waitFor({ state: "attached", ...WAIT });
  await desktop.locator('[data-id="rail.wallet.close"]').click(WAIT);
  await rail.waitFor({ state: "hidden", ...WAIT });
}

async function watch({ title, mint }) {
  step = `open film ${title} in Marketplace`;
  const market = await person.open("marketplace", { screen: true });
  await market.getByRole("option", { name: /^Media/ }).first().click(WAIT);
  const row = market.locator(`[data-key="${mint}"]`).first();
  await row.waitFor({ timeout: 120000 });
  await row.hover(WAIT);
  const opens = context.waitForEvent("page", WAIT);
  opens.catch(() => {});
  await row.locator('.s-row-button[title="Open"]').click(WAIT);
  // Where the browser does not take the tab at once, Home shows its link in a sheet.
  const link = page.getByRole("dialog").getByRole("link", { name: /^Open .* in a new tab$/ });
  await Promise.race([opens, link.waitFor(WAIT).then(() => link.click(WAIT)).catch(() => {})]);
  const player = await opens;
  await player.waitForURL((url) => url.origin === base && url.pathname === "/apps/elacity-player/", WAIT);
  await player.locator("#player-back").waitFor({ state: "attached", ...WAIT });
  step = `play film ${title}`;
  let approved = 0, seen = {};
  const end = Date.now() + 300000;
  while (Date.now() < end) {
    seen = await shown(player);
    if (!decoder && approved && seen.words === NO_DECODER) break;
    assert(seen.state !== "error" && !seen.error, `the Player says ${JSON.stringify(seen)}`);
    if (seen.time > 0.5 && seen.width > 0) break;
    if (/^(Approve playing this in your wallet app|Your wallet is approving this)/.test(seen.words) && !approved) {
      step = `approve film ${title} in Wallet`;
      await page.bringToFront();
      await approve();
      approved += 1;
      await player.bringToFront();
      step = `play film ${title}`;
    } else if (seen.words === "Tap Play to start") {
      await player.locator("#player-video").click(WAIT);
    }
    await player.waitForTimeout(250);
  }
  if (decoder) assert(seen.time > 0.5 && seen.width > 0, `film ${title} did not play: ${JSON.stringify(seen)}`);
  else assert(approved === 1 && seen.words === NO_DECODER, `film ${title} did not open: ${JSON.stringify(seen)}`);
  await player.screenshot({ path: join(pictures, `film-${title}.png`) });
  await Promise.all([player.waitForEvent("close", WAIT), player.locator("#player-back").click(WAIT)]);
  await page.bringToFront();
  const windows = await (await person.desktop()).locator("section.window[data-target]").evaluateAll((all) => all.map((one) => one.dataset.target));
  assert.deepEqual(windows, ["marketplace"], `another window stands on the desktop after film ${title}`);
  await person.close("marketplace");
  return decoder ? { seconds: seen.time, width: seen.width, approved } : { opened: true, said: seen.words, approved };
}

try {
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
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  assert.equal(await page.evaluate(() => MediaSource.isTypeSupported('video/mp4; codecs="avc1.64001f"')), decoder,
    `this browser ${decoder ? "has no" : "has a"} decoder for such a film`);
  await page.locator("#home-unlock-person").click(WAIT);
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, WAIT);
  if (await page.locator("#home-keys[open]").isVisible()) await openInstalledHomeKeys(page, "Unlock Home", 60000, passphrase);
  await readyDesktop(page, WAIT);
  const played = {};
  for (const film of films) played[film.title] = await watch(film);
  assert.deepEqual(person.outside, [], "the page asked another place than Home");
  console.log("PASS " + JSON.stringify(played));
} catch (error) {
  const seen = [];
  for (const [index, tab] of context.pages().entries()) {
    await tab.screenshot({ path: join(pictures, `stopped-${index}.png`) }).catch(() => {});
    for (const frame of tab.frames()) {
      const words = await frame.evaluate(() => document.body?.innerText.trim().slice(0, 400)).catch(() => "");
      if (words) seen.push(`${new URL(frame.url() || "about:blank").pathname}: ${words}`);
    }
  }
  console.error(`${step}: ${error.message}. The page shows: ${JSON.stringify(seen)}. Told: ${JSON.stringify(person.told.slice(-15))}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
