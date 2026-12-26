#!/usr/bin/env node
// A person uses People in Home's own page, in a real browser: from the icon to a contact request in Inbox, or from the
// icon to their own ID on the clipboard and to Chat with a contact.
// scripts/v3-acceptance/path-17-people.py starts the installed Homes and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pressPhoneIcon } from "./lib/e2e-journey-common.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, what, other] = process.argv.slice(2);
assert(base && ["accept", "write"].includes(what) && other, "usage: people-installed-browser.mjs <Home address> accept|write <the other person's name>");
const shots = process.env.SMOKE_SCREENSHOTS || "";
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const wait = { state: "visible", timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

let step = "sign in";
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
const screen = page.locator('#home-v2-frame[data-app="people"]');
const button = (label) => screen.getByRole("button", { name: label, exact: typeof label === "string" });

async function desktop() {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor(wait);
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  return shell;
}

async function openPeople(shell) {
  // The icon is in the Dock, else on a phone's first screen or among the desktop's apps behind the grid button.
  const dock = shell.locator('#taskbar-targets .taskbar-item[data-target="people"]').first();
  if (await dock.isVisible()) {
    await dock.click();
  } else if (page.viewportSize().width < 600) {
    await pressPhoneIcon(shell, "people", { timeout: 30000 });
  } else {
    await shell.locator("#launcher-toggle").click();
    await shell.locator('#launcher-grid [data-target="people"]').click();
  }
  // The app runs on, so it can still show where the person was last.
  const [contacts, back] = [screen.getByText(/^Contacts \(/), button(/^(Back to your|Your) contacts$/)];
  await contacts.or(back).first().waitFor(wait);
  if (await back.isVisible()) await back.click();
  await contacts.waitFor(wait);
  const wide = await screen.evaluate((frame) => frame.scrollWidth - frame.clientWidth);
  assert(wide <= 1, `the screen does not scroll sideways: ${wide}`);
}

// The other app's window is in front, and People is gone from the page.
async function windowOf(app) {
  await screen.waitFor({ state: "hidden", timeout: 60000 });
  for (let tries = 0; tries < 300; tries += 1) {
    const found = page.frames().filter((one) => one.url().includes(`/apps/${app}/`) && !one.isDetached()).at(-1);
    if (found) return found;
    await page.waitForTimeout(200);
  }
  throw new Error(`${app} never opened`);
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
  await page.locator("#home-unlock-person").waitFor(wait);
  await page.locator("#home-unlock-person").click();
  const shell = await desktop();

  step = "open People by its icon";
  await openPeople(shell);
  if (what === "accept") {
    step = "open Inbox from People";
    await screen.getByText("1 contact request waiting in Inbox.").waitFor(wait);
    await button("Open Inbox").click();
    const inbox = await windowOf("inbox");
    step = "accept the request in Inbox";
    const request = inbox.locator("#entry-rows > *", { hasText: other }).first();
    await request.waitFor(wait);
    const accept = inbox.getByRole("button", { name: /^Add( |$)/ });
    if (!await accept.first().isVisible()) await request.click();
    await accept.first().click();
    step = "see the new contact in People";
    await openPeople(shell);
    await button(new RegExp(`^${other}`)).waitFor(wait);
  } else {
    step = "copy the own ID";
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: base });
    await button("Your Profile").click();
    await screen.getByText("Your ID. Give it to somebody who wants to add you.").waitFor(wait);
    const shown = await screen.locator("code").textContent();
    assert.match(shown, /^did:key:z/);
    await button("Copy").click();
    await screen.getByText("Copied.").waitFor(wait);
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), shown, "the ID is on the clipboard");
    step = "use People on a phone";
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload();
    await openPeople(await desktop());
    await button(new RegExp(`^${other}`)).click();
    await button("Message").waitFor(wait);
    await button("Close").click();
    await screen.waitFor({ state: "hidden", timeout: 60000 });
    step = "write to a contact";
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await openPeople(await desktop());
    await button(new RegExp(`^${other}`)).click();
    await button("Message").click();
    const chat = await windowOf("chat-room");
    assert.match(new URL(chat.url()).search, /[?&]conversation_id=/, "Chat opens with this contact's conversation");
    await chat.getByText(other).first().waitFor(wait);
  }
  console.log(`PASS ${name} ${what}`);
} catch (error) {
  if (shots) await page.screenshot({ path: `${shots}/people-installed-${what}.png` }).catch(() => {});
  const seen = await page.evaluate(() => document.body.innerText.trim().slice(0, 600)).catch(() => "");
  console.error(`${step}: ${error.message}. The page shows: ${JSON.stringify(seen)}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
