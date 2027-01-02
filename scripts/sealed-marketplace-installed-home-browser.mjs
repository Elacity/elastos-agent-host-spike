#!/usr/bin/env node
// The owner of an installed Home uses the sealed Marketplace in a real browser, at desktop and at phone size. Every step
// is a click on what the person reads. Path 25 of scripts/v3-acceptance runs this, one part at a time.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { stoppedAt } from "./lib/installed-home-browser.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { openScreen, readyDesktop, smallScreen } from "./lib/home-place.mjs";

const [base, part] = process.argv.slice(2);
const PARTS = ["look around", "say no", "install", "update", "withdrawn", "remove", "every place"];
assert(base && PARTS.includes(part), `usage: sealed-marketplace-installed-home-browser.mjs <Home address> <${PARTS.join("|")}>`);
const { owner, app, key, asks, version } = JSON.parse(readFileSync(0, "utf8"));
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
const page = await (await browser.newContext({ viewport: DESK })).newPage();
const told = [];
page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
const shot = async (label) => {
  if (shots) await page.screenshot({ path: join(shots, `sealed-marketplace-${part.replaceAll(" ", "-")}-${label}.png`) });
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

// The screen of Marketplace, which Home draws in the app's window from what the app says.
async function market(shell) {
  step = "open Marketplace";
  // Home brings back the windows that were open, so there may be one already.
  const screen = await openScreen(shell, "marketplace", { wait });
  await screen.getByRole("group", { name: "Installed", exact: true }).waitFor({ state: "attached", ...wait });
  // The app goes on where the person left it, perhaps with a sheet open.
  const sheet = screen.locator("dialog.s-dialog[open]");
  if (await sheet.count()) await sheet.getByRole("button", { name: "Close", exact: true }).click();
  await sheet.waitFor({ state: "detached", ...wait });
  return screen;
}

const shelf = (screen, name) => screen.getByRole("group", { name, exact: true });
// An offer has the name that its publisher gave, and an installed app the title that Home makes of it: "notes-demo" and
// "Notes Demo".
const NAME = app.replaceAll("-", "[- ]");
const tile = (screen, list) => shelf(screen, list).getByRole("option", { name: new RegExp(`^${NAME}, `, "i") }).first();

async function details(screen, list) {
  await tile(screen, list).waitFor({ state: "visible", ...wait });
  await tile(screen, list).click();
  const sheet = screen.getByRole("dialog", { name: new RegExp(`^${NAME}$`, "i") });
  await sheet.waitFor({ state: "visible", ...wait });
  const box = await sheet.boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= page.viewportSize().width + 1, `the sheet fits: ${JSON.stringify(box)}`);
  return sheet;
}

// Home's own question, never the app's: it says who asks, and for which app.
async function homeAsks(screen, title) {
  const question = screen.getByRole("dialog", { name: title }).and(screen.locator(".s-home-sheet"));
  await question.waitFor({ state: "visible", ...wait });
  const text = await question.innerText();
  assert(text.includes("Home asks") && text.includes("“Marketplace” asked for this."), `the question does not say whose it is: ${text}`);
  return question;
}

async function lookAround(shell) {
  for (const [size, viewport] of [["desktop", DESK], ["phone", PHONE]]) {
    await page.setViewportSize(viewport);
    const window = await market(shell);
    step = `look around at ${size} size`;
    for (const list of ["Installed", "Published by other people", "Apps"]) {
      await shelf(window, list).waitFor({ state: "visible", ...wait });
    }
    const sheet = await details(window, "Published by other people");
    const text = await sheet.innerText();
    for (const said of [`Publisher key ${key}`, "New publisher", "What it asks for", asks]) {
      assert(text.includes(said), `the sheet does not say ${said}: ${text}`);
    }
    await shot(`${size}-asks`);
    await sheet.getByRole("button", { name: "Close" }).click();
    if (size === "phone") await window.getByRole("button", { name: /^Marketplace$/ }).first().click();
    await window.getByRole("option", { name: /^Viewers/ }).click();
    await window.getByRole("heading", { name: "Viewers" }).first().waitFor({ state: "visible", ...wait });
    if (size === "phone") await window.getByRole("button", { name: /^Marketplace$/ }).first().click();
    const search = window.getByRole("searchbox", { name: "Search" });
    await search.fill("nothing is called so");
    if (size === "phone") await window.getByRole("option", { name: /^Discover/ }).click();
    await window.getByText("No results. Try a different search.").waitFor({ state: "visible", ...wait });
    if (size === "phone") await window.getByRole("button", { name: /^Marketplace$/ }).first().click();
    await search.fill("");
    await window.getByRole("option", { name: /^Discover/ }).click();
    // The app goes on where the person leaves it, so they stay until it has heard that nothing is looked for any more.
    await shelf(window, "Installed").waitFor({ state: "visible", ...wait });
    const said = (await window.locator("body").innerText()).toLowerCase();
    for (const word of ["internet", "network", "carrier", "did:"]) assert(!said.includes(word), `it says ${word}`);
    await shot(size);
  }
}

async function install(shell, verb, answer) {
  const window = await market(shell);
  const sheet = await details(window, "Published by other people");
  step = `${verb} and say ${answer}`;
  await sheet.getByRole("button", { name: verb, exact: true }).click();
  const question = await homeAsks(window, new RegExp(`^${verb} “${app}” `));
  const asked = await question.innerText();
  assert(asked.includes(asks) && asked.includes(key), `Home's question does not say what the app asks for: ${asked}`);
  await shot("question");
  if (answer === "no") {
    await question.getByRole("button", { name: "Cancel" }).click();
    await window.getByText("You said no. Nothing was installed.").waitFor({ state: "visible", ...wait });
    return;
  }
  await question.getByRole("button", { name: verb, exact: true }).click();
  if (verb === "Install") {
    const card = page.locator("#home-publisher-trust-prompt");
    await card.waitFor({ state: "visible", ...wait });
    assert((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
    await card.getByRole("button", { name: "Trust publisher" }).click();
    await card.getByText("Publisher approved.").waitFor({ state: "visible", ...wait });
    await card.getByRole("button", { name: "Close" }).click();
  }
  await window.getByText(`${app} is installed.`).waitFor({ state: "visible", ...wait });
  await tile(window, "Installed").waitFor({ state: "visible", ...wait });
  await shot("installed");
}

async function open(shell) {
  const window = await market(shell);
  step = "open the app from Marketplace";
  const row = tile(window, "Installed");
  assert((await row.innerText()).includes(`Publisher you approved · ${key}`));
  await row.getByRole("button", { name: "Open", includeHidden: true }).click();
  const opened = smallScreen(shell, app);
  await opened.waitFor({ state: "attached", ...wait });
  // It asks for its folder over its own screen, saves its note there, and the person closes it. While it stands in
  // front, Home tells Marketplace that nobody looks at it, and Marketplace looks for nothing new.
  const question = page.locator("#home-app-question");
  await question.getByRole("button", { name: "Until the app ends", exact: true }).click(wait);
  await opened.getByText("Your note is saved.").waitFor({ state: "visible", ...wait });
  await shell.locator(`section.window[data-target="${app}"] [data-action="close"]`).click(wait);
  await opened.waitFor({ state: "hidden", ...wait });
  assert.equal(await question.isVisible(), false, "a closed app still asks");
}

async function withdrawn(shell) {
  await page.setViewportSize(PHONE);
  const window = await market(shell);
  const sheet = await details(window, "Installed");
  step = "read that it was withdrawn";
  const text = await sheet.innerText();
  assert(text.includes("Its publisher withdrew this app.") && text.includes("Your saved data stays"), text);
  assert.equal(await sheet.getByRole("button", { name: "Open", exact: true }).count(), 0, "a withdrawn app still opens");
  await shot("sheet");
}

async function remove(shell) {
  const window = await market(shell);
  const sheet = await details(window, "Installed");
  step = "remove it";
  await sheet.getByRole("button", { name: "Remove this app" }).click();
  const question = await homeAsks(window, /^Remove “/);
  await question.getByRole("button", { name: "Remove", exact: true }).click();
  await window.getByText(/Your saved data stays on this computer/).first().waitFor({ state: "visible", ...wait });
  await tile(window, "Installed").waitFor({ state: "hidden", ...wait });
}

// Everything that is there when the owner has protected content and numbered copies on. This Home knows no market and no
// chain, so each place has to say how it stands: never nothing, and never a wait without an end.
async function everyPlace(shell) {
  for (const [size, viewport] of [["desktop", DESK], ["phone", PHONE]]) {
    await page.setViewportSize(viewport);
    const window = await market(shell);
    const go = async (name) => {
      step = `${name} at ${size} size`;
      if (size === "phone") await window.getByRole("button", { name: /^Marketplace$/ }).first().click();
      await window.getByRole("option", { name: new RegExp(`^${name}`) }).click();
      await window.getByRole("heading", { name, exact: true }).first().waitFor({ state: "visible", ...wait });
    };
    const says = (text) => window.getByText(text).first().waitFor({ state: "visible", ...wait });
    const press = (name) => window.getByRole("button", { name, exact: true }).first().click();

    await go("Discover");
    await press("Refresh");
    await shelf(window, "Installed").getByRole("option", { name: /^Library, / }).first().click();
    const sheet = window.getByRole("dialog", { name: "Library", exact: true });
    await sheet.getByRole("heading", { name: "Technical details" }).waitFor({ state: "attached", ...wait });
    // On a phone Home's own button "Publisher approvals" lies over the buttons of this sheet, so the key closes it there.
    if (size === "phone") await page.keyboard.press("Escape");
    else await sheet.getByRole("button", { name: "Close", exact: true }).click();
    await sheet.waitFor({ state: "detached", ...wait });
    for (const name of ["Installed", "Apps", "Viewers", "Content"]) await go(name);
    await go("Models");
    await says(/Fits this Home|No models to show\.|Models are not available/);
    await shot(`${size}-models`);
    await go("Your copies");
    await says(/You have \d+ test coins?|profile in People/);
    await shot(`${size}-copies`);

    await go("Media");
    await says(/market could not be reached|need your approval|needs your permission|not shown yet/);
    const link = window.getByRole("textbox", { name: "Listing link" });
    await link.fill("https://example.com/x");
    await press("Add listing");
    await says("That does not look like a listing link.");
    // A page of the website names an item of the chain, which this Home cannot ask. What was typed stays.
    const site = `https://base.ela.city/asset/0x${"1".repeat(40)}/5`;
    await link.fill(site);
    await press("Add listing");
    await says(/could not be reached|could not be loaded|isn’t an item|doesn’t match/);
    assert.equal(await link.inputValue(), site, "the link that did not work is gone");
    await shot(`${size}-media`);
    await window.getByRole("tab", { name: "Shops" }).click();
    await says(/Channels need your approval|not shown yet|could not be reached/);
    await window.getByRole("tab", { name: "My listings" }).click();
    await says(/No protected items yet\.|Your items could not be loaded/);
    await shot(`${size}-mine`);
    const said = (await window.locator("body").innerText()).toLowerCase();
    for (const word of ["internet", "network", "carrier", "did:"]) assert(!said.includes(word), `it says ${word}`);
    await window.getByRole("tab", { name: "Explore" }).click();
    await go("Discover");
  }
}

try {
  const shell = await signIn();
  if (part === "look around") await lookAround(shell);
  if (part === "say no") await install(shell, "Install", "no");
  if (part === "install") { await install(shell, "Install", "yes"); await open(shell); }
  if (part === "update") {
    await install(shell, "Update", "yes");
    const sheet = await details(await market(shell), "Installed");
    assert((await sheet.innerText()).includes(`Version ${version}`), "the sheet names another version");
  }
  if (part === "withdrawn") await withdrawn(shell);
  if (part === "remove") await remove(shell);
  if (part === "every place") await everyPlace(shell);
  console.log(`PASS ${part}`);
} catch (error) {
  await shot("stopped").catch(() => {});
  console.error(await stoppedAt(page, step, error, told));
  process.exitCode = 1;
} finally {
  await browser.close();
}
