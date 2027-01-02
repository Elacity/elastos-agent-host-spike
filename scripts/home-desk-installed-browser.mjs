#!/usr/bin/env node
// The owner uses the New Desktop in Home's own page, in a real browser at desktop and phone size.
// scripts/v3-acceptance/path-19-wallet-browser-games-and-views.py starts the installed Home, in which the New Desktop is
// already this person's view, and calls this.
import assert from "node:assert/strict";
import { libraryPlace, libraryRow } from "./lib/library-screen.mjs";
import { failed, NotConnected, tabLaunch, watchHome } from "./lib/app4-home.mjs";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: home-desk-installed-browser.mjs <Home address>");
const { name, id, key, count, passphrase } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

const context = await browser.newContext({ viewport: sizes.desktop });
const page = await context.newPage();
const cdp = await context.newCDPSession(page);
const watch = watchHome(page, base, cdp);
await cdp.send("Debugger.enable");
await cdp.send("WebAuthn.enable");
const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
  protocol: "ctap2", transport: "internal", hasResidentKey: true,
  hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
} });
await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
  credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount: count,
  userHandle: Buffer.from(name).toString("base64"),
} });

const cell = (id) => page.locator(`[data-id="${id}"]`);
const app = (id) => page.locator(`.window[data-target="${id}"]`);
const button = (where, name) => where.getByRole("button", { name, exact: true });
const dock = (id) => cell(`dock.app.${id}`).click(wait);
const library = app("library");
const openings = new Set();
let step = "local desktop";
function passed(next) {
  watch.check();
  console.log(`PASS ${step}`);
  step = next;
}
let places = "";
const until = async (what, holds) => {
  const end = Date.now() + wait.timeout;
  while (!await Promise.resolve().then(holds).catch(() => false)) {
    assert(Date.now() < end, `not true in time: ${what} ${places}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
};
const systemWindow = page.locator('.window[data-target="system"]');
// Where it is when it has come to rest: a window that opens still moves a little.
const box = async (locator) => {
  await locator.evaluate((node) => Promise.all(node.getAnimations().map((move) => move.finished.catch(() => {}))));
  const { x, y, width, height } = await locator.boundingBox();
  return { x: Math.round(x), y: Math.round(y), w: Math.round(width), h: Math.round(height) };
};

async function answerFirstQuestion() {
  // The first desktop asks what the person would like to do first, once.
  const around = page.locator('[data-id="wish.around"]');
  await around.waitFor({ state: "visible", timeout: 5000 }).catch(() => {});
  if (await around.isVisible()) await around.click();
  await around.waitFor({ state: "detached", ...wait });
}

try {
  assert((await page.goto(`${base}/home/`)).ok());
  watch.check();
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  await page.locator(".taskbar .taskbar-item").first().waitFor({ state: "visible", ...wait });
  await cell("dock.apps").waitFor(wait);
  assert.equal(await page.locator("#shell-host-recovery").isVisible(), false, "Home reports no trouble");
  await answerFirstQuestion();
  passed("move System");

  await page.locator('[data-id="bar.home"]').click();
  await page.locator('[data-id="home.settings"]').click();
  await systemWindow.waitFor({ state: "visible", ...wait });
  await systemWindow.getByRole("option", { name: /^Home view/ }).waitFor(wait);
  const before = await box(systemWindow);
  await page.mouse.move(before.x + 150, before.y + 14);
  await page.mouse.down();
  await page.mouse.move(before.x + 190, before.y + 44, { steps: 6 });
  await page.mouse.up();
  await until("System's window stands where it was dropped", async () => {
    const now = await box(systemWindow);
    places = JSON.stringify({ before, now });
    return now.x === before.x + 40 && now.y === before.y + 30;
  });
  places = "";
  const placed = await box(systemWindow);
  passed("phone layout");

  await page.setViewportSize(sizes.phone);
  await until("the window has the whole phone", async () => (await box(systemWindow)).w === sizes.phone.width);
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert(wide <= 0, `the desktop is ${wide} pixels too wide`);
  await page.setViewportSize(sizes.desktop);
  await until("the window has its place again", async () => (await box(systemWindow)).w === placed.w);
  passed("view choice");

  await systemWindow.getByRole("option", { name: /^Home view/ }).click(wait);
  // The choices stand there at once. The mark comes with Home's word, and stands at one of them.
  await systemWindow.getByRole("button", { name: /^Desktop\s*Current$/ }).waitFor(wait);
  assert.equal(await systemWindow.getByRole("button", { name: /Current$/ }).count(), 1, "System must show exactly one selected view");
  assert.equal(await systemWindow.getByRole("button", { name: /^Desktop/ }).count(), 1, "System offers two desktops");
  await systemWindow.getByRole("button", { name: "Terminal", exact: true }).click(wait);
  // The way back leads from System in Terminal too.
  const terminal = page.locator("#home-view-frame");
  await terminal.getByLabel("Show").selectOption("system", wait);
  await terminal.getByRole("heading", { name: "System", exact: true }).waitFor(wait);
  await terminal.getByRole("button", { name: "Desktop", exact: true }).click(wait);
  await until("Desktop brings back System", async () => JSON.stringify(await box(systemWindow)) === JSON.stringify(placed));
  await systemWindow.getByRole("button", { name: /^Desktop\s*Current$/ }).waitFor(wait);
  passed("wallet");

  await apps();
  await workspace();
  await tabs();
  await lockAndReopen(placed);
  passed("finished");
  watch.check();
} catch (error) {
  failed(error, watch, step);
} finally {
  await browser.close();
}

async function apps() {
  await dock("wallet");
  const wallet = app("wallet");
  await wallet.getByText("ELA Wallet", { exact: true }).first().waitFor(wait);
  await button(wallet, "Hide balances").click();
  await button(wallet, "Show balances").click();
  await wallet.getByRole("tab", { name: "Wallets" }).click();
  passed("connect MetaMask in Wallet");

  for (const [method, next] of [["metamask", "connect UniSat in Wallet"], ["unisat", "wallet-walletconnect"]]) {
    const [asked] = await Promise.all([
      page.waitForResponse((r) => r.url() === base + "/api/apps/home/wallet-question", wait),
      wallet.locator(`[data-id="connect.${method}"]`).click(wait),
    ]);
    const question = (await asked.json()).wallet;
    assert.equal(question.connector, `wallet-${method}`);
    assert.equal(question.action.kind, "link");
    const dialog = page.locator("dialog.home-question");
    await button(dialog, "Connect").waitFor(wait);
    const [answered] = await Promise.all([
      page.waitForResponse((r) => r.url() === base + "/api/apps/home/wallet-question/answer", wait),
      button(dialog, "Cancel").click(),
    ]);
    assert(answered.ok() && answered.request().postDataJSON().yes === false);
    await dialog.waitFor({ state: "hidden", ...wait });
    passed(next);
  }

  await wallet.locator('[data-id="connect.walletconnect"]').click(wait);
  const phone = app("wallet-walletconnect");
  await phone.getByRole("heading", { name: "WalletConnect" }).waitFor(wait);
  // The press began it, and nobody has allowed it yet: Home asks, and after a no it stays off.
  const allows = page.locator("dialog.home-question");
  await allows.getByRole("heading", { name: "Allow WalletConnect to connect wallets?" }).waitFor(wait);
  await button(allows, "Cancel").click(wait);
  await allows.waitFor({ state: "hidden", ...wait });
  for (const press of ["", "Refresh connection"]) {
    if (press) await button(phone, press).click(wait);
    await phone.getByText("WalletConnect is off.", { exact: true }).waitFor(wait);
    assert.equal(await phone.locator('[data-id="square"]').count(), 0, "a no shows no code");
  }
  await phone.locator('[data-action="close"]').click(wait);
  await phone.waitFor({ state: "hidden", ...wait });
  passed("browser");

  await dock("browser");
  const web = app("browser");
  await web.getByRole("button", { name: "More" }).press("Enter");
  await web.getByRole("menuitem", { name: "Settings" }).press("Enter");
  await button(web, "Reset Browser").waitFor(wait);
  await page.keyboard.press("Escape");
  await web.locator("dialog[open]").waitFor({ state: "hidden", ...wait });
  passed("two editors");
}

async function workspace() {
  const address = app("browser").getByRole("textbox", { name: "Website address" });
  await address.fill("first.example");
  await dock("people");
  const people = app("people");
  await people.getByRole("tab", { name: /^Profile/ }).click(wait);
  const edit = people.getByRole("textbox", { name: /your name/i });
  await edit.fill("Second draft");
  assert.equal(await address.inputValue(), "first.example");
  assert.equal(await edit.inputValue(), "Second draft");
  passed("long list");

  await dock("library");
  await libraryPlace(library, "Documents", wait);
  const first = libraryRow(library, "Book.ddrm");
  // The keys belong to the list that has the keyboard, and that is still the list of places.
  await first.click(wait);
  await page.keyboard.press("End");
  await libraryRow(library, "Zebra.txt").waitFor(wait);
  await page.keyboard.press("Home");
  await first.waitFor(wait);
  passed("notifications");

  await cell("bar.clock").click();
  await page.locator(".desk-panel").getByRole("heading", { name: "Notifications", exact: true }).waitFor(wait);
  await page.keyboard.press("Escape");
  await page.locator(".desk-panel").waitFor({ state: "hidden", ...wait });
  passed("clipboard");

  await dock("people");
  assert.equal(await edit.inputValue(), "Second draft");
  // The window comes to the front first. A person copies what they see chosen.
  await box(people);
  await edit.click(wait);
  await edit.press("ControlOrMeta+a");
  await until("the whole draft is chosen", () => edit.evaluate((field) => field.matches(":focus")
    && field.selectionStart === 0 && field.selectionEnd === field.value.length));
  await edit.press("ControlOrMeta+c");
  await dock("browser");
  assert.equal(await address.inputValue(), "first.example");
  await address.press("ControlOrMeta+a");
  await address.press("ControlOrMeta+v");
  await until("the copied draft arrived", async () => await address.inputValue() === "Second draft");
  passed("phone keyboard");

  await page.setViewportSize(sizes.phone);
  await address.fill("");
  await page.keyboard.type("phone.example");
  assert.equal(await address.inputValue(), "phone.example");
  assert(await address.evaluate((field) => field.matches(":focus") && field.getBoundingClientRect().bottom <= innerHeight));
  await page.setViewportSize(sizes.desktop);
  passed("creator cancel");
}

// Opening a purchase reference here exercises the unavailable-item return.
// Playback of owned media is a separate required check on the same candidate.
async function tabState(opening) {
  const response = await context.request.post(base + "/api/apps/home/tab", {
    headers: { Origin: base, Referer: base + "/home/", "Sec-Fetch-Site": "same-origin" },
    data: { opening, action: "status" },
  });
  if (response.status() === 404) throw new NotConnected("Home has no tab status operation");
  assert(response.ok(), "Home did not report the opening");
  const state = await response.json();
  assert(state.opening === opening, "Home reported another opening");
  return state;
}

/** The person presses an app that has a tab of its own. */
async function press(id, file, slow) {
  const source = file ? libraryRow(library, file) : cell("dock.apps");
  if (!file) await source.click(wait);
  const target = file ? source : cell(`app.${id}`);
  await target.waitFor(wait);
  if (slow) await page.route("**/api/**", slow.route);
  try {
    const [launch, seen] = await Promise.all([
      page.waitForResponse((r) => r.url() === base + "/api/apps/home/launch"
        && r.request().postDataJSON()?.target === id, wait),
      slow ? null : context.waitForEvent("page", wait),
      slow ? slow.press(target, file ? 2 : 1) : file ? target.dblclick(wait) : target.click(wait),
    ]);
    assert(launch.ok(), `Home refused to launch ${id}`);
    const answer = await launch.json();
    tabLaunch(id, answer, openings);
    return { source, answer, seen, opening: answer.opening, url: base + "/apps/" + id + "/#opening=" + answer.opening,
      dialog: page.getByRole("dialog", { name: answer.title, exact: true }) };
  } finally {
    if (slow) await page.unroute("**/api/**", slow.route);
  }
}

/** A browser lets a press open a tab for five seconds. When Home answers later, it has a sheet with the link. */
async function sheet(id, title, file) {
  // Home hears nothing of this one press for nine seconds, and is quick again after that. Until the button is down it hears
  // everything: Library draws its rows with those answers, and a row that is covered takes no press.
  let answers = Promise.resolve();
  const slow = {
    async route(route) {
      await answers;
      await route.continue().catch(() => {});
    },
    async press(target, times) {
      await target.hover(wait);
      for (let count = 1; count <= times; count += 1) {
        await page.mouse.down({ clickCount: count });
        // The desk and Library act when the last press is let go.
        if (count === times) answers = new Promise((resolve) => setTimeout(resolve, 9000));
        await page.mouse.up({ clickCount: count });
      }
    },
  };
  const opened = await press(id, file, slow);
  const link = opened.dialog.getByRole("link", { name: /Open/ });
  await link.waitFor(wait);
  assert(await link.evaluate((node) => node.href) === opened.url, `wrong link for ${title}`);
  assert.equal(await link.getAttribute("target"), "_blank");
  const rel = (await link.getAttribute("rel")).split(/\s+/);
  assert(rel.includes("noopener") && rel.includes("noreferrer"));
  assert.equal((await tabState(opened.opening)).status, "pending");
  return opened;
}

async function tabs() {
  const tools = [
    // Nobody has allowed public metadata on this Home yet, so Creator leads to that question first.
    ["creator", "Creator", null, "#public-ipfs-gate-actions button"],
    ["custody", "Custody", null, "#pools"],
    ["elacity-player", "Player", "Film.ddrm", "#player-open-library"],
    ["elacity-reader", "Reader", "Book.ddrm", "#reader-library"],
    ["file-viewer", "Viewer", "Paper.pdf", null],
  ];
  for (const [index, [id, title, file, content]] of tools.entries()) {
    if (id === "elacity-player") await dock("library");
    const attempt = await sheet(id, title, file);
    await button(attempt.dialog, "Cancel").click(wait);
    await attempt.dialog.waitFor({ state: "hidden", ...wait });
    await attempt.source.waitFor(wait);
    await until(`${id} cancellation`, async () => (await tabState(attempt.opening)).status === "ended");
    assert.equal((await tabState(attempt.opening)).acknowledged, false);
    passed(`${id} open`);

    const { dialog, source, seen: tab, url, opening } = await press(id, file);
    watch.opened(id, tab);
    await tab.waitForURL((current) => current.href === url, wait);
    assert(await tab.evaluate(() => window.top === window && window.opener === null));
    if (content) await tab.locator(content).waitFor(wait);
    else await tab.frameLocator('iframe[src*="reading/"]').locator(".textLayer span", { hasText: "APP-4 paper" }).waitFor(wait);
    await dialog.waitFor({ state: "hidden", ...wait });
    const state = await tabState(opening);
    assert(state.status === "ready" && state.acknowledged === true, `${id} did not acknowledge its start`);
    assert.equal(await app(id).count(), 0);
    passed(`${id} return`);

    await Promise.all([tab.waitForEvent("close", wait), button(tab, "Back").click(wait)]);
    const returned = await tabState(opening);
    assert(returned.status === "ended" && returned.choice === "done", `${id} did not finish`);
    await page.bringToFront();
    await until(`${id} returns to its source`, () => source.evaluate((el, isFile) => {
      const active = el.getRootNode().activeElement;
      if (!isFile) return el.contains(active);
      return !!el.id && active?.contains(el) && active.getAttribute("aria-activedescendant") === el.id;
    }, Boolean(file)));
    if (file) assert.equal(await source.getAttribute("aria-selected"), "true");
    passed(tools[index + 1] ? `${tools[index + 1][0]} cancel` : "lock");
  }
}

async function lockAndReopen(placed) {
  await cell("bar.home").click(wait);
  await cell("home.lock").click(wait);
  await page.locator('#home-lock button[value="lock"]').click(wait);
  // Who has to sign in again stands before the clock first, with their own button.
  const phrase = page.locator("#keys-phrase"), person = page.locator("#home-unlock-person");
  await phrase.or(person).filter({ visible: true }).first().waitFor(wait);
  assert(await page.locator("#desktop").isHidden());
  assert.equal(context.pages().length, 1);
  passed("reopen");

  // Home closes its keys with the last person who leaves. While somebody else is
  // here, the passkey opens it again.
  watch.reload(true);
  if (await person.isVisible()) await person.click(wait);
  await phrase.or(cell("dock.apps")).filter({ visible: true }).first().waitFor(wait);
  if (await phrase.isVisible()) {
    await phrase.fill(passphrase);
    await button(page.locator("#home-keys"), "Unlock Home").click(wait);
  }
  await cell("dock.apps").waitFor(wait);
  assert.equal(await app("creator").count(), 0);
  assert.equal(context.pages().length, 1);
  const restored = async () => JSON.stringify(await box(systemWindow)) === JSON.stringify(placed);
  await until("unlock restores System in its place", restored);
  passed("saved layout");

  // Keep the first Home document intact all the way to lock. Exercise the
  // separate reload check only after the owner has reopened the desktop.
  watch.reload();
  assert((await page.reload()).ok());
  await systemWindow.waitFor({ state: "visible", ...wait });
  await until("reload restores System in its place", restored);
  passed("close pending open");

  const { opening } = await sheet("creator", "Creator");
  await page.close();
  await until("Home retires the pending opening", async () => (await tabState(opening)).status === "ended");
  assert.equal((await tabState(opening)).acknowledged, false);
  assert.equal(context.pages().length, 0);
  passed("Home documents");
}
