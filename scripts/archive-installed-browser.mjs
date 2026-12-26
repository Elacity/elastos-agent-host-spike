#!/usr/bin/env node
// A person opens files from Library in Home's own page, in a real browser at desktop and phone size: a document, and
// an archive that they look into and copy files out of. scripts/v3-acceptance/path-16-documents-and-archives.py starts
// the installed Home, puts the files there, and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: archive-installed-browser.mjs <Home address>");
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Each size is a browser of its own, as a phone is: Home puts back the windows of the one that had them.
async function signIn(size, signCount) {
  const context = await browser.newContext({ viewport: size });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  const signedIn = page.waitForResponse((r) => r.url().endsWith("/api/auth/passkey/authenticate/complete"), wait);
  await page.locator("#home-unlock-person").click();
  assert((await signedIn).ok(), `${name} can sign in`);
  await desktop(page);
  return page;
}

async function desktop(page) {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible", ...wait });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
}

// A new Library window that shows one folder of this person.
async function library(page, folder) {
  const known = new Set(page.frames());
  const root = (await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return fetchJson("/api/apps/home/summary");
  })).browser_state.localhost_root;
  assert(root, "Home says where this person's files are");
  await page.evaluate((uri) => window.postMessage({ type: "home:open-target", target: "library", query: { uri } }, location.origin),
    `${root}/${folder}`);
  const deadline = Date.now() + wait.timeout;
  while (Date.now() < deadline) {
    const frame = page.frames().find((one) => !known.has(one) && one.url().includes("/apps/library/"));
    if (frame) {
      await frame.locator("#content .item").first().waitFor({ state: "visible", ...wait });
      return frame;
    }
    await page.waitForTimeout(100);
  }
  throw new Error("Library's window does not come");
}

const item = (frame, file) => frame.locator("#content .item").filter({ has: frame.getByText(file, { exact: true }) }).first();

// Library's double-click brings the app's page, which is drawn by Home and fits the window.
async function open(page, folder, file, app) {
  const frame = await library(page, folder);
  await item(frame, file).dblclick();
  const screen = page.locator(`#home-v2-frame[data-app="${app}"]`);
  await screen.waitFor({ state: "visible", ...wait });
  return screen;
}

async function fits(page, screen, size, what) {
  const box = await screen.boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= size.width + 1, `${what} fits the window: ${JSON.stringify(box)}`);
  const across = await screen.evaluate((part) => part.scrollWidth - part.clientWidth);
  assert(across <= 1, `${what} does not scroll sideways: ${across}`);
  assert.equal(await page.locator('iframe[src*="/apps/archive-manager/"], iframe[src*="/apps/documents/"]').count(), 0,
    `${what} is no web page in a window`);
}

async function readDocument(page, size) {
  const screen = await open(page, "Documents", "plan.md", "documents");
  await screen.getByRole("heading", { name: `The plan of ${name}` }).waitFor({ state: "visible", ...wait });
  await fits(page, screen, size, "Documents");
  await screen.getByRole("button", { name: "Close", exact: true }).click();
  await screen.waitFor({ state: "hidden", ...wait });
  console.log(`PASS a document at ${size.width}x${size.height}`);
}

async function useArchive(page, size) {
  const screen = await open(page, "Downloads", "Trip.zip", "archive-manager");
  const sees = (words) => screen.getByText(words).first().waitFor({ state: "visible", ...wait });
  const button = (label) => screen.getByRole("button", { name: label, exact: true });
  await sees(/24 items in this archive/);
  await fits(page, screen, size, "Archive");
  await button("Next items").press("Enter");
  await sees(/You see 16 to 24/);
  // With the keyboard alone: find a file, look into it, choose it, and copy it out.
  await screen.getByLabel("Find items by name").fill("plan");
  await screen.getByLabel("Find items by name").press("Enter");
  await sees(/1 item of 24/);
  await screen.getByLabel("Open an item, to see it or to choose it").selectOption({ index: 1 }); // the only one found
  await sees(`${name} takes the train`);
  await fits(page, screen, size, "a file in the archive");
  await screen.getByLabel("Choose this item for Extract").press("Space");
  // The box can be used again when the app has answered. Before that, Home takes no other press for this page.
  await page.waitForFunction(() => {
    const box = document.querySelector('#home-v2-frame input[type="checkbox"]');
    return box?.checked && !box.disabled;
  }, null, wait);
  await button("Back to the list").press("Enter");
  await screen.getByLabel(/^Copy to:/).selectOption("pictures");
  await sees("Copy to: Pictures");
  const extract = button("Extract the 1 item you chose");
  // Called off, the question copies nothing.
  const dialog = screen.locator("dialog[open]");
  await extract.press("Enter");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).press("Enter");
  await dialog.waitFor({ state: "hidden", ...wait });
  assert.equal(await screen.getByText(/copied to/).count(), 0, "nothing is copied when the person says no");
  await extract.press("Enter");
  await dialog.getByText(/Copy the 1 item you chose from Trip\.zip to Pictures/).waitFor({ state: "visible", ...wait });
  await dialog.getByRole("button", { name: "Confirm", exact: true }).press("Enter");
  await sees("1 item copied to Pictures.");
  await page.keyboard.press("Escape");
  await screen.waitFor({ state: "hidden", ...wait });
  const copied = await library(page, "Pictures");
  await item(copied, "day one").waitFor({ state: "visible", ...wait });
  console.log(`PASS an archive at ${size.width}x${size.height}`);
}

let page;
try {
  for (const [at, size] of Object.values(sizes).entries()) {
    page = await signIn(size, count + at * 100);
    await readDocument(page, size);
    await useArchive(page, size);
    await page.context().close();
  }
} catch (error) {
  const shown = await page?.locator("#home-v2-frame").innerText({ timeout: 5000 }).catch(() => "nothing");
  const inTheWay = String(error.message).match(/<[^\n]+intercepts pointer events/)?.[0] ?? "";
  console.error(`Home's page showed at ${page?.viewportSize()?.width}: ${shown ?? "no sign-in"} ${inTheWay}`);
  throw error;
} finally {
  await browser.close();
}
