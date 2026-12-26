#!/usr/bin/env node
// A person in a real browser on their installed Home: create the passkey, set the
// Home passphrase, find the app in Marketplace, install it, approve its publisher, open it, answer its
// question in Inbox, and remove it. Every step is a click a person makes. With
// `update` the publisher offers a newer version meanwhile, and the person
// presses Update before removing the app. Path 13 of scripts/v3-acceptance runs
// this.
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, about] = process.argv.slice(2);
assert(base && about, "usage: marketplace-installed-home-browser.mjs <Home URL> <{name,key,shown,update?:{shown,waits}}>");
const { name, key, shown, update } = JSON.parse(about);
const shots = process.env.SMOKE_SCREENSHOTS || "";
const { chromium } = requireProductSmokePlaywright();
let browser;
try {
  browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
let step = "start";
const told = [];
page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
const shot = async (label) => {
  if (!shots) return;
  await page.waitForTimeout(600); // panels fade in
  await page.screenshot({ path: join(shots, `installed-home-${label}.png`) });
};

try {
  step = "create the passkey";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  await page.locator("#home-unlock-name").fill("Carol", { timeout: 60000 });
  await page.locator("#home-unlock-primary").click();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  step = "set the Home passphrase";
  await openInstalledHomeKeys(page);
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible" });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  // Click the app's icon, as a person does, and take the frame that opens.
  const open = async (target, button) => {
    const live = () => page.frames().filter((one) => one.url().includes(`/apps/${target}/`) && !one.isDetached());
    const before = new Set(live());
    await button.click();
    for (let tries = 0; tries < 300; tries += 1) {
      const frame = live().find((one) => !before.has(one)) || (tries > 15 && live().at(-1));
      if (frame) return frame;
      await page.waitForTimeout(200);
    }
    throw new Error(`${target} never opened`);
  };

  step = "find the app in Marketplace";
  const market = await open("marketplace", shell.getByRole("button", { name: /Marketplace/ }).first());
  const row = market.locator("#found-apps .store-row", { hasText: name });
  await row.waitFor({ timeout: 120000 });
  await row.locator(".store-row-title").click();
  const detail = market.locator("#detail-content");
  await detail.getByText("What it asks for").waitFor();
  const text = await detail.innerText();
  assert.ok(text.includes(key) && text.includes("New publisher") && text.includes('Read and write "note.txt" in its own folder.'), `the details show: ${text}`);
  await shot("1-details");

  step = "install it and approve its publisher";
  await detail.getByRole("button", { name: "Install" }).click();
  const card = page.locator("#home-publisher-trust-prompt");
  await card.waitFor({ state: "visible", timeout: 60000 });
  assert.ok((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
  await shot("2-publisher");
  await card.getByRole("button", { name: "Trust publisher" }).click();
  await market.getByText(`${name} is installed.`).waitFor({ timeout: 60000 });
  if (await card.isVisible()) await card.getByRole("button", { name: /Close|Not now|Dismiss|Done/ }).first().click();
  // Nobody verified this publisher. The person approved a key, and that is what it says.
  const installed = market.locator(".store-row[data-app^='installed:']", { hasText: "Notes Demo" }).first();
  assert.equal(await installed.locator(".store-row-sub").innerText(), `Publisher you approved · ${key}`);
  await shot("3-installed");

  const useIt = async (words, pictures) => {
    step = `open it from Marketplace, to see: ${words}`;
    await installed.getByRole("button", { name: "Open" }).click();

    step = `answer its question in Inbox, to see: ${words}`;
    // Home says that the app asks something, and its button leads to the question.
    const toast = shell.locator("#home-notification-toast");
    await toast.waitFor({ state: "visible", timeout: 60000 });
    await shot(pictures[0]);
    const inbox = await open("inbox", toast.getByRole("button", { name: "Review" }));
    await inbox.getByText(/note\.txt/).first().waitFor({ timeout: 25000 });
    await inbox.getByRole("button", { name: "Allow", exact: true }).first().click();
    await page.locator("#home-v2-frame", { hasText: words }).waitFor({ state: "attached", timeout: 30000 });
    await toast.waitFor({ state: "hidden", timeout: 15000 });
    assert.equal(await page.locator("#home-v2-frame [data-frame-part=heading]").innerText(), "Notes Demo");
    await shot(pictures[1]);
    await page.locator("#home-v2-frame").getByRole("button", { name: "Close" }).click();
    await shell.getByRole("button", { name: "Close inbox" }).click();
  };
  await useIt(shown, ["4-asks", "5-running"]);

  if (update) {
    step = "see that the publisher has a newer version";
    assert.equal(await row.count(), 0, "Marketplace offers the version that is installed");
    writeFileSync(update.waits, "");
    const press = row.getByRole("button", { name: "Update", exact: true });
    await press.waitFor({ timeout: 120000 });
    await shot("5-update");
    step = "press Update";
    await press.click();
    // The new version is the one that is installed, so nobody offers it any more.
    await row.waitFor({ state: "detached", timeout: 60000 });
    await useIt(update.shown, ["5-asks-again", "5-updated"]);
  }

  step = "remove it in Marketplace";
  await installed.locator(".store-row-title").click();
  const mine = market.locator("#detail-content");
  await mine.getByRole("button", { name: "Remove" }).click();
  await page.waitForTimeout(500); // a double-click is no answer to the question
  await mine.getByRole("button", { name: "Remove this app?" }).click();
  await market.getByText("The app is removed. Your saved data stays on this computer.").waitFor({ timeout: 60000 });
  await shot("6-removed");
  console.log("finds the app, reads what it asks for, approves its publisher with a passkey, opens it, "
    + `allows its note in Inbox${update ? ", presses Update when a newer version appears, finds the note in it" : ""} and removes it`);
} catch (error) {
  await shot("stopped").catch(() => {});
  // What Home tells the person on its sign-in card is in no console message.
  const card = await page.locator("#home-unlock-status").textContent({ timeout: 5000 }).catch(() => "not readable");
  console.error(`at "${step}": ${error.stack || error}\nHome's sign-in card says: ${card || "nothing"}\n${told.slice(-12).join("\n")}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
