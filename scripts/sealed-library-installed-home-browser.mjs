#!/usr/bin/env node
// The owner of an installed Home uses the sealed Library in a real browser, at desktop and at phone size. Every step is
// a click, a key or a file from the device, on what the person reads. Path 29 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { libraryPlace, libraryRow as row } from "./lib/library-screen.mjs";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { stoppedAt } from "./lib/installed-home-browser.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { openScreen, readyDesktop } from "./lib/home-place.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: sealed-library-installed-home-browser.mjs <Home address>");
const { owner } = JSON.parse(readFileSync(0, "utf8"));
const shots = process.env.SMOKE_SCREENSHOTS || "";
const wait = { timeout: 120_000 };
const DESK = { width: 1440, height: 900 }, PHONE = { width: 390, height: 844 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

let step = "start";
const page = await (await browser.newContext({ viewport: DESK, acceptDownloads: true })).newPage();
const told = [];
page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
const shot = async (label) => {
  if (shots) await page.screenshot({ path: join(shots, `sealed-library-${label}.png`) });
};

async function signIn() {
  step = "sign in";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: owner.id, isResidentCredential: true, rpId: "localhost", privateKey: owner.key, signCount: owner.count,
    userHandle: Buffer.from(owner.name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  if (await page.locator("#home-keys").isVisible().catch(() => false)) await openInstalledHomeKeys(page);
  const shell = await readyDesktop(page, wait);
  return shell;
}

// Library's screen, which Home draws in the app's window from what the app says.
async function library(shell) {
  step = "open Library";
  const screen = await openScreen(shell, "library", { wait });
  await screen.getByRole("toolbar", { name: "Folder tools" }).waitFor({ state: "attached", ...wait });
  return screen;
}

const button = (screen, name) => screen.getByRole("button", { name, exact: true });
const says = (screen, text) => screen.getByText(text, { exact: false }).first().waitFor({ state: "visible", ...wait });
const place = (screen, name) => libraryPlace(screen, name, wait);

/** Files of this device: the button, Home's own sheet, and the browser's choice. */
async function add(screen, files, name = "Add") {
  await button(screen, name).click();
  const [choice] = await Promise.all([page.waitForEvent("filechooser"), button(screen, "From this device…").click()]);
  await choice.setFiles(files.map(([file, text]) => ({ name: file, mimeType: "text/plain", buffer: Buffer.from(text) })));
}

async function itemOf(screen, name, item) {
  await row(screen, name).click({ button: "right" });
  await screen.getByRole("menuitem", { name: item, exact: true }).click();
}

async function onTheDesk(screen) {
  step = "a folder of one's own";
  await place(screen, "Documents");
  await button(screen, "New").click();
  await screen.getByRole("menuitem", { name: "Folder", exact: true }).click();
  await screen.getByRole("textbox", { name: "Name" }).fill("Browser");
  await page.keyboard.press("Enter");
  await says(screen, 'Made "Browser".');
  await row(screen, "Browser").dblclick();
  await button(screen, "Add photos and files").waitFor({ state: "visible", ...wait });
  await shot("empty-folder");

  step = "files from this device";
  await add(screen, [["plan.txt", "first"], ["list.txt", "milk"]], "Add photos and files");
  await says(screen, "Uploaded 2 files.");
  await row(screen, "plan.txt").waitFor({ state: "visible", ...wait });

  step = "replace a file";
  await add(screen, [["plan.txt", "second"]]);
  await says(screen, "Replace moves the old file to Trash.");
  await shot("replace");
  await button(screen, "Replace").click();
  await says(screen, 'Uploaded "plan.txt".');

  step = "one chosen file";
  await row(screen, "plan.txt").click();
  await button(screen, "Share with contacts").waitFor({ state: "visible", ...wait });
  await shot("chosen");
  await button(screen, "Open").click();
  const text = screen.getByRole("textbox", { name: "The text of plan.txt" });
  await text.waitFor({ state: "visible", ...wait });
  // The window comes at once, and says so while the text is on its way.
  await screen.getByText("Loading the text…", { exact: true }).waitFor({ state: "hidden", ...wait });
  assert.equal(await text.inputValue(), "second", "the new file stands in the place of the old one");
  await button(screen, "Properties").click();
  await button(screen, "Details").click();
  await says(screen, "localhost://");
  await shot("details");
  await button(screen, "Close").click();

  step = "a new name";
  await itemOf(screen, "plan.txt", "Rename");
  const field = screen.getByRole("textbox", { name: "Name" });
  await field.waitFor({ state: "visible", ...wait });
  await field.fill("holiday");
  await page.keyboard.press("Enter");
  await says(screen, 'Renamed "plan.txt" to "holiday.txt".');

  step = "cut and paste";
  await itemOf(screen, "list.txt", "Cut");
  await says(screen, "Cut 1 item.");
  await place(screen, "Pictures");
  await button(screen, "More").click();
  await screen.getByRole("menuitem", { name: "Paste", exact: true }).click();
  await says(screen, 'Moved "list.txt" to Pictures.');

  step = "search in all places";
  await button(screen, "Search").click();
  await screen.getByRole("searchbox", { name: "Search in all places" }).fill("holiday");
  await row(screen, "holiday.txt").waitFor({ state: "visible", ...wait });
  await says(screen, "in Documents / Browser");
  await shot("search");
  await itemOf(screen, "holiday.txt", "Delete");
  await says(screen, 'Moved "holiday.txt" to Trash.');
  await button(screen, "Hide search").click();

  step = "Trash";
  await place(screen, "Trash");
  // The old plan and the renamed new one.
  await row(screen, "plan.txt").waitFor({ state: "visible", ...wait });
  await row(screen, "holiday.txt").waitFor({ state: "visible", ...wait });
  await button(screen, "Empty Trash").click();
  const question = screen.getByRole("dialog", { name: "Empty Trash?" }).and(screen.locator(".s-home-sheet"));
  await question.waitFor({ state: "visible", ...wait });
  const asked = await question.innerText();
  assert(asked.includes("holiday.txt") && asked.includes("“Library” asked for this."), `the question does not name what goes: ${asked}`);
  await shot("empty-trash");
  await question.getByRole("button", { name: "Cancel" }).click();
  await says(screen, "Nothing was emptied.");
  await button(screen, "Empty Trash").click();
  await question.getByRole("button", { name: "Empty Trash" }).click();
  await says(screen, "Emptied Trash");
  await place(screen, "Documents");
}

async function onAPhone(screen) {
  step = "the same on a phone";
  await page.setViewportSize(PHONE);
  await button(screen, "Places").click();
  await screen.getByRole("option", { name: /^Pictures/ }).first().click();
  await row(screen, "list.txt").waitFor({ state: "visible", ...wait });
  await shot("phone");
  const words = (await screen.locator("body").innerText()).toLowerCase();
  for (const word of ["internet", "network", "carrier", "did:"]) assert(!words.includes(word), `it says ${word}`);
}

try {
  const shell = await signIn();
  const screen = await library(shell);
  await onTheDesk(screen);
  await onAPhone(screen);
  console.log("PASS every day");
} catch (error) {
  await shot("stopped").catch(() => {});
  console.error(await stoppedAt(page, step, error, told));
  process.exitCode = 1;
} finally {
  await browser.close();
}
