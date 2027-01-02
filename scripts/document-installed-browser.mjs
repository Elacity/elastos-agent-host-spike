#!/usr/bin/env node
// A person opens a document and a PDF from Library in Home's own page, in a real browser at desktop and phone size.
// scripts/v3-acceptance/path-16-documents-and-archives.py starts the installed Home, puts the files there, and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { tabOfHome } from "./lib/tab-of-home.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { fileIn, openFolder, readyDesktop, smallScreen } from "./lib/home-place.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: document-installed-browser.mjs <Home address>");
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
  return { page, shell: await readyDesktop(page, wait) };
}

// Library's double-click brings the app's window. Home draws in it, and it fits.
async function open(page, shell, folder, file, app) {
  const library = await openFolder(page, shell, folder, wait);
  await fileIn(library, file).dblclick(wait);
  const screen = smallScreen(shell, app);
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

async function readDocument(page, shell, size) {
  const screen = await open(page, shell, "Documents", "plan.md", "documents");
  await screen.getByRole("heading", { name: `The plan of ${name}` }).waitFor({ state: "visible", ...wait });
  await fits(page, screen, size, "Documents");
  await shell.locator('section.window[data-target="documents"] [data-action="close"]').last().click(wait);
  await screen.waitFor({ state: "hidden", ...wait });
  console.log(`PASS a document at ${size.width}x${size.height}`);
}

// Viewer has a browser tab of its own, and in that the frame that reads the file.
async function readPdf(page, shell, size) {
  const library = await openFolder(page, shell, "Documents", wait);
  const viewer = await tabOfHome(page, () => fileIn(library, "Rent.pdf").dblclick(wait), wait.timeout);
  assert.match(viewer.url(), /\/apps\/file-viewer\/#opening=[\w-]+$/, "its address names no file");
  assert(!page.frames().some((one) => one.url().includes("/apps/file-viewer/")), "Viewer stands in no window");
  const deadline = Date.now() + wait.timeout;
  let reading;
  while (!(reading = viewer.frames().find((one) => one.url().includes("/apps/file-viewer/reading/")))) {
    assert(Date.now() < deadline, "Viewer's reading frame does not come");
    await viewer.waitForTimeout(100);
  }
  await reading.locator(".textLayer span", { hasText: `Rent contract of ${name}` }).waitFor({ state: "visible", ...wait });
  const dark = await reading.locator(".page canvas").evaluate((sheet) => {
    const { data } = sheet.getContext("2d").getImageData(0, 0, sheet.width, sheet.height);
    return data.filter((value, at) => at % 4 === 0 && value < 120).length;
  });
  assert(dark > 100, `the page is drawn, not blank: ${dark}`);
  const across = await viewer.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert(across <= 0, `Viewer does not scroll sideways: ${across}`);
  // The second way: Home itself asks, and Cancel ends it. Viewer stays.
  await viewer.getByRole("button", { name: /^Open in another (program|app)$/ }).click();
  await viewer.locator("#handoff[open]").waitFor(wait);
  await page.bringToFront();
  const question = page.locator("dialog.home-outside-copy");
  await question.getByRole("heading", { name: /^Open Rent\.pdf in another/ }).waitFor({ state: "visible", ...wait });
  await question.getByRole("button", { name: "Cancel", exact: true }).click();
  await question.waitFor({ state: "detached", ...wait });
  await viewer.close();
  console.log(`PASS a PDF at ${size.width}x${size.height}`);
}

let page, shell;
try {
  for (const [at, size] of Object.values(sizes).entries()) {
    ({ page, shell } = await signIn(size, count + at * 100));
    await readDocument(page, shell, size);
    await readPdf(page, shell, size);
    await page.context().close();
  }
} catch (error) {
  const shown = await shell?.locator("#home-desktop").innerText({ timeout: 5000 }).catch(() => "nothing");
  const inTheWay = String(error.message).match(/<[^\n]+intercepts pointer events/)?.[0] ?? "";
  console.error(`Home's page showed at ${page?.viewportSize()?.width}: ${shown ?? "no sign-in"} ${inTheWay}`);
  throw error;
} finally {
  await browser.close();
}
