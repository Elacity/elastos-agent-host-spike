// What people do in a real browser on their installed Homes, for the journeys of scripts/v3-acceptance (paths 10 and 21 to 24).
// Every step says how it ended on standard output, one line of JSON. ask() hands a question to the path file, which sees
// the computer and not only the page, and waits for its answer on standard input.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { installedHomePassphrase, openInstalledHomeKeys } from "../ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";
import {
  DESKTOP_VIEWPORT, PHONE_VIEWPORT, assertPlainUserSurface, attachVirtualPasskey, captureView, pressPhoneIcon,
} from "./e2e-journey-common.mjs";
import { pressTopPageControl } from "./home-top-page-press.mjs";
import { CONTENT, contentOf, desktopOf, isDrawn, isSealedDesktop, isSettings, isShown, pressIcon, screensOf, shown as drawn, systemInFront } from "./home-place.mjs";

export const WAIT = { timeout: 60000 };
const SIZES = { desk: DESKTOP_VIEWPORT, phone: PHONE_VIEWPORT };
let answers;
const say = (line) => console.log(JSON.stringify(line));

// The installed program does not offer this yet. The journey goes on without it.
export class NotConnected extends Error {}

export async function ask(question, about = {}) {
  answers ??= createInterface({ input: process.stdin })[Symbol.asyncIterator]();
  say({ ask: question, about });
  const { value, done } = await answers.next();
  assert(!done, `nobody answered ${question}`);
  const reply = JSON.parse(value);
  assert(!reply.error, reply.error);
  return reply;
}

// Asks until there is an answer, as a person who looks again does.
export async function until(what, question, seconds = 120) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    try {
      const answer = await question();
      if (answer) return answer;
    } catch (error) {
      last = error;
    }
    await new Promise((done) => setTimeout(done, 300));
  }
  throw new Error(`${what}: not within ${seconds} seconds${last ? ` (${last.message})` : ""}`);
}

// How one sees that an app can be used. Its page has words before its scripts have done anything, so words alone show
// nothing. An app without a line here counts when nothing on its page says any more that it still loads.
const USABLE = {
  assistant: '#agent-harness.is-visible[aria-hidden="false"]',
  browser: "#browser-internet-request:not([hidden])",
  "chat-room": "[data-conversation-choice]",
  "gba-emulator": '#screen [role="row"], #screen [role="option"], #screen button',
  inbox: "#empty-state:not(.hidden), #entry-rows > *",
  library: "#content .item, #content [data-empty-action]",
  marketplace: ".store-row",
  wallet: "#wallet-receive:enabled",
};
const LOADS = /\b(Loading|Starting|Opening|is checking)\b/;
const PEOPLE = /^(Contacts \(|Invite someone you know)/m;

// What an app's page says of itself: { refused } with its reason, { usable }, or nothing yet.
async function howItIs(target, page) {
  const visible = (selector) => page.locator(selector).filter({ visible: true });
  if (target.startsWith("gba-") && !USABLE[target]) {
    // The game has drawn, on the larger screen of an app: its picture has more than one colour.
    const canvas = page.locator("canvas").first();
    if (!await canvas.count()) return { usable: false };
    return { usable: await canvas.evaluate((game) => new Promise((done) => {
      if (!game.width || !game.height) return done(false);
      return requestAnimationFrame(() => {
        const copy = Object.assign(document.createElement("canvas"), { width: 60, height: 40 }).getContext("2d");
        copy.drawImage(game, 0, 0, 60, 40);
        done(new Set(new Uint32Array(copy.getImageData(0, 0, 60, 40).data.buffer)).size > 1);
      });
    })) };
  }
  // An app of its own: Home draws its screen, and says so when the app has given it one.
  if (isDrawn(page)) {
    const text = await page.locator("body").innerText();
    return { usable: await isShown(page) && Boolean(text.trim()) && !LOADS.test(text) };
  }
  // Allowed to open websites, Browser starts its engine and then says that one can type, or what is wrong.
  if (target === "browser" && !await visible(USABLE.browser).count()) {
    const said = visible(".browser-status-message");
    if (!await said.count() || await page.evaluate(() => document.body.dataset.loading === "true")) return null;
    const words = await said.innerText();
    return words.startsWith("Type a website address") ? { usable: true } : { refused: words };
  }
  if (USABLE[target]) return { usable: await visible(USABLE[target]).count() > 0 };
  const text = await page.locator("body").innerText();
  const drawn = text.trim() || await visible("canvas, img, video").count();
  return { usable: Boolean(drawn) && !LOADS.test(text) && await page.evaluate(() => document.readyState === "complete") };
}

/** What an app that Home draws has on its screen, by the name of each part. It is read from Home and not from the page
    that draws it. */
export async function savedScreen(page, content) {
  const route = new URL(content.url());
  const reply = await page.evaluate(async ([app, run, token]) => {
    const answer = await fetch(`/api/apps/${app}/screen/view?run=${encodeURIComponent(run)}&after=0&now=true`,
      { headers: { "x-elastos-home-token": token }, cache: "no-store", credentials: "omit" });
    return answer.ok ? answer.json() : { refused: answer.status };
  }, [route.searchParams.get("app"), route.searchParams.get("run"), new URLSearchParams(route.hash.slice(1)).get("home_token")]);
  assert(!reply.refused, `Home does not say what is on the screen: ${reply.refused}`);
  return Object.fromEntries(reply.windows.find((window) => window.id === 0).elements.map(({ id, body }) => [id, body]));
}

const clipboard = (page) => page.evaluate(() => navigator.clipboard.readText());

/** Presses a button that copies, and waits for this text on the clipboard. */
export async function copies(page, button, text) {
  await page.evaluate(() => navigator.clipboard.writeText(""));
  await button.click(WAIT);
  await until(`${text.slice(0, 40)} on the clipboard`, async () => await clipboard(page) === text, 20);
}

/** The person's own ID, by the button under their Profile. */
export async function copyProfileId(page, people, beforeCopy) {
  await people.getByRole("tab", { name: /^Profile/ }).click(WAIT);
  const copy = people.getByRole("button", { name: "Copy ID", exact: true });
  await copy.waitFor({ state: "visible", ...WAIT });
  const id = (await savedScreen(page, people))["me.id.copy"].button.copies;
  assert(/^did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}$/.test(id), "the saved Profile has no valid ID");
  const visible = await people.innerText();
  assert(!visible.includes(id), "the Profile ID is already visible");
  assertPlainUserSurface(visible);
  await beforeCopy();
  await copies(page, copy, id);
  return id;
}

/** One section of sealed System. A phone shows the sections alone, or one of them with a way back to all. */
export async function openSection(app, name, wait = WAIT) {
  const [part, back] = [app.getByRole("option", { name: new RegExp(`^${name}`) }), app.getByRole("button", { name: "Sections" })];
  await part.or(back).first().waitFor({ state: "visible", ...wait });
  if (!await part.isVisible()) await back.click(wait);
  await part.click(wait);
  await app.getByRole("heading", { name, exact: true, level: 1 }).waitFor({ state: "visible", ...wait });
}

// A published release opens the settings page directly. Sealed System opens it in place of the app.
export async function systemPage(desktop, app, section, wait = WAIT) {
  if (isSettings(app)) {
    assert(section !== "updates", "the offer did not open in sealed System");
    return app;
  }
  const [name, button] = {
    account: ["Accounts", /passkeys/i], security: ["Recovery and backup", /Recovery Kit/], models: ["Models", "Manage models"],
    agents: ["Agents", /^(Allow agents on this Home|Manage agents)$/], about: ["About this Home", /connection/i],
    updates: ["Updates", /^Update Home$/],
  }[section];
  await openSection(app, name, wait);
  await app.getByRole("button", { name: button }).first().click(wait);
  const found = desktop.locator(`section.window.window-active[data-target="system"]:visible ${CONTENT}[data-route*="/apps/system/"]:visible`);
  await found.waitFor({ state: "visible", ...wait });
  if (section === "updates") {
    const route = new URL(await found.getAttribute("data-route"), "http://home");
    assert.equal(route.searchParams.get("focus"), "update", "Update Home did not open the update card");
  }
  return contentOf(found, wait);
}

export class Person {
  constructor(name, base, size, context, page, screens) {
    Object.assign(this, { name, base, size, context, page, screens, told: [], outside: [] });
    // Everything this person's browser asks goes to their own Home.
    context.on("request", (request) => {
      const { protocol, origin } = new URL(request.url());
      if (protocol.startsWith("http") && origin !== base) this.outside.push(origin);
    });
    page.on("console", (message) => this.told.push(`${name}, ${message.type()}: ${message.text()}`));
    page.on("response", (answer) => {
      if (answer.status() < 400) return;
      const row = this.told.push(`${name}, ${answer.status()} ${new URL(answer.url()).pathname}`) - 1;
      // Why, when the page is still there to ask. Only the private log has it.
      answer.text().then((why) => { this.told[row] += ` ${why.slice(0, 300)}`; }, () => {});
    });
  }

  async arrive() {
    assert((await this.page.goto(`${this.base}/home/`)).ok(), "Home answers");
    await this.page.locator("#home-unlock-name").waitFor({ state: "visible", ...WAIT });
  }

  async signUp() {
    await this.page.locator("#home-unlock-name").fill(this.name, WAIT);
    await this.page.locator("#home-unlock-primary").click();
    await openInstalledHomeKeys(this.page);
    return this.desktop();
  }

  // The desktop, wherever this Home draws it.
  async desktop() {
    await this.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
      && document.body.dataset.homeAuthority === "signed", null, WAIT);
    const frame = await desktopOf(this.page, WAIT);
    this.newDesk = isSealedDesktop(frame);
    await frame.locator('body[data-home-status="ready"][data-home-authority="signed"]:not([data-stage-reset])')
      .waitFor({ state: "attached", ...WAIT });
    await frame.locator("#desktop").waitFor({ state: "attached", ...WAIT });
    return frame;
  }

  async signOut() {
    const desktop = await this.desktop();
    // Home loads its page again after a sign-out. What is pressed before that is lost.
    const again = this.page.waitForEvent("load", WAIT);
    again.catch(() => {});
    await desktop.locator(this.newDesk ? '[data-id="bar.home"]' : "#toolbar-home").click(WAIT);
    await desktop.locator(this.newDesk ? '[data-id="home.leave"]' : "#identity-menu-sign-out").click(WAIT);
    // Home asks when an app is open.
    const sure = this.page.getByRole("dialog", { name: "Sign Out?" }).getByRole("button", { name: "Sign Out" });
    await Promise.race([again, sure.click(WAIT).catch(() => {})]);
    await again;
    await this.page.waitForFunction(() => document.body && document.body.dataset.homeAuthority !== "signed", null, WAIT);
  }

  // Types the passphrase, as after each start of Home and after the last person signed out.
  async unlock() {
    await openInstalledHomeKeys(this.page, "Unlock Home");
    return this.desktop();
  }

  // Presses "Just look around" on the welcome sheet when the desktop has its first answer. The sheet goes at once. Home
  // has the answer a moment later, and a browser that is ended before that takes it along: then Home asks once more.
  async later() {
    const desktop = await this.desktop();
    if (this.newDesk) {
      const later = desktop.locator('[data-id="wish.around"]');
      const kept = this.page.waitForResponse((answer) => answer.url().endsWith("/api/apps/home/state")
        && answer.request().method() === "POST" && answer.request().postDataJSON().layout?.firstWishDue === false, WAIT);
      kept.catch(() => {});
      await later.click(WAIT);
      await later.waitFor({ state: "hidden", ...WAIT });
      const answer = await kept;
      assert(answer.ok(), `Home did not keep the answer to its first question: ${answer.status()}`);
      return desktop;
    }
    const sheet = desktop.locator("#setup-sheet");
    await sheet.waitFor({ state: "visible", timeout: 10000 }).catch(() => {});
    if (await sheet.isVisible()) await desktop.locator("#setup-sheet-close").click();
    await sheet.waitFor({ state: "hidden", ...WAIT });
    return desktop;
  }

  // The page of an app's newest window.
  async window(target, { screen = false } = {}) {
    const desktop = await this.desktop();
    const found = desktop.locator(`section.window[data-target="${target}"] ${CONTENT}`).last();
    await found.waitFor({ state: "visible", ...WAIT });
    const frame = await contentOf(found, WAIT);
    if (screen) await this.screen(frame, target);
    // It opens slowly. An animation without an end belongs to a page that still loads.
    await this.still(desktop.locator(`section.window[data-target="${target}"]`).last());
    return frame;
  }

  async screen(frame, target) {
    assert(isDrawn(frame), `Home does not draw ${target} itself`);
    await drawn(frame, WAIT);
  }

  // Opens an app with its icon.
  async open(target, options) {
    const desktop = await this.desktop();
    // The icon of the app in front puts its window away.
    const front = desktop.locator(`section.window.window-active[data-target="${target}"]`);
    if (!await front.isVisible()) await this.press(target);
    return this.window(target, options);
  }

  // Presses an app's icon: in the Dock when it is there, else on a phone's screen or among a desktop's apps.
  async press(target) {
    const desktop = await this.desktop();
    if (this.newDesk) return pressIcon(desktop, target, WAIT);
    const dock = desktop.locator(`#taskbar-targets .taskbar-item[data-target="${target}"]`).first();
    // The Dock is away while the Assistant's room goes. What stands in it comes back, and the press waits for that.
    if (await dock.count()) {
      await dock.click(WAIT);
    } else if (this.size === "phone") {
      await pressPhoneIcon(desktop, target, WAIT);
    } else {
      await desktop.locator("#launcher-toggle").click(WAIT);
      await desktop.locator(`#launcher-grid .launcher-card[data-target="${target}"]`).first().click(WAIT);
    }
  }

  // The apps, games and files that this person's screen offers: in the Dock, and on a phone's screen or among a desktop's
  // apps. It is read from the page, so that nobody has to add a new app here.
  async icons() {
    const desktop = await this.desktop();
    if (this.newDesk) {
      const names = (prefix) => desktop.locator(`[data-id^="${prefix}"]`).evaluateAll(
        (nodes, start) => nodes.map(node => node.dataset.id.slice(start.length)), prefix);
      const dock = await names("dock.app.");
      if (await desktop.locator('[data-id="dock.assistant"]').isVisible()) dock.push("assistant");
      if (this.size === "phone") return [...new Set([...dock, ...await names("tile.")])];
      await desktop.locator('[data-id="dock.apps"]').click(WAIT);
      const list = desktop.locator('[data-panel="apps"]');
      await list.waitFor(WAIT);
      await this.still(list);
      const all = await names("app.");
      await this.page.screenshot({ path: `${this.screens}/apps-${this.size}.png` });
      await this.page.keyboard.press("Escape");
      await list.waitFor({ state: "hidden", ...WAIT });
      return [...new Set([...dock, ...all])];
    }
    const targets = (found) => found.evaluateAll((all) => all.map((one) => one.dataset.target));
    const dock = await targets(desktop.locator("#taskbar-targets .taskbar-item[data-target]"));
    if (this.size === "phone") {
      const screen = desktop.locator("#phone-home .phone-home-app[data-target]");
      await screen.first().waitFor({ state: "attached", ...WAIT });
      return [...new Set([...dock, ...await targets(screen)])];
    }
    await desktop.locator("#launcher-toggle").click(WAIT);
    const cards = desktop.locator("#launcher-grid .launcher-card[data-target]");
    await cards.first().waitFor({ state: "visible", ...WAIT });
    const all = await targets(cards);
    await this.still(desktop.locator("#launcher"));
    await this.page.screenshot({ path: `${this.screens}/apps-${this.size}.png` });
    await desktop.locator("#launcher-toggle").click(WAIT);
    await desktop.locator('#launcher[data-open="false"]').waitFor({ state: "attached", ...WAIT });
    return [...new Set([...dock, ...all])];
  }

  // What moves in to its place has arrived.
  async still(shown) {
    await shown.evaluate((node) => Promise.all(node.getAnimations({ subtree: true })
      .filter((one) => one.effect.getComputedTiming().endTime !== Infinity).map((one) => one.finished.catch(() => {}))));
  }

  // What the menu behind the logo offers this person.
  async menu() {
    const desktop = await this.desktop();
    const list = desktop.locator(this.newDesk ? '[data-panel="home-menu"]' : "#toolbar-identity-menu");
    const button = desktop.locator(this.newDesk ? '[data-id="bar.home"]' : "#toolbar-home");
    await button.click(WAIT);
    await list.waitFor({ state: "visible", ...WAIT });
    await this.still(list);
    await this.page.screenshot({ path: `${this.screens}/menu-${this.size}.png` });
    const names = await (this.newDesk ? list.locator("button .desk-cell-label") : list.getByRole("menuitem")).allInnerTexts();
    await button.click(WAIT);
    await list.waitFor({ state: "hidden", ...WAIT });
    return names.map((name) => name.trim());
  }

  async smallScreen(target) {
    return this.newDesk ? (await this.desktop()).locator(`section.window[data-target="${target}"] .desk-screen`).last()
      : this.page.locator(`#home-v2-frame[data-app="${target}"]`);
  }

  room(desktop) {
    return desktop.locator(this.newDesk ? `[data-rail="room"][data-shown="true"] ${CONTENT}`
      : '#assistant-space-frame, iframe[data-route*="/screen.html?app=assistant"]').first();
  }

  // Out of Assistant's room, as its person goes: by its icon in the Dock, which a phone tucks away behind a handle, and
  // out of the page of before by its own button.
  async leaveRoom() {
    const desktop = await this.desktop();
    const room = this.room(desktop);
    const page = await contentOf(room, WAIT);
    if (this.newDesk) {
      const handle = desktop.locator('[data-id="dock.handle"]');
      if (await handle.isVisible()) await handle.click(WAIT);
      await desktop.locator('[data-id="dock.assistant"]').click(WAIT);
    } else await (isDrawn(page) ? desktop.locator("#assistant-toggle") : page.locator("#agent-shelf-flip-back")).click(WAIT);
    await (this.newDesk ? room : desktop.locator("#assistant-space")).waitFor({ state: "hidden", ...WAIT });
  }

  // Presses the icon of an app, waits for what comes, and puts it away. What Home or the app says when it does not
  // open, else nothing.
  async tryIcon(target) {
    const desktop = await this.desktop();
    const side = desktop.locator('.desk-rail[data-rail="room"][data-shown="true"]'); // the room, also without its app
    const rail = target === "assistant" ? "room" : target;
    const error = desktop.locator(this.newDesk
      ? `section.window[data-target="${target}"] .desk-note, .desk-rail[data-rail="${rail}"][data-shown="true"] .desk-note`
      : "section.window .window-error").filter({ visible: true });
    const drawn = await this.smallScreen(target);
    const room = this.room(desktop); // Assistant has a room and no window
    const shown = target === "assistant" ? room
      : desktop.locator(`section.window[data-target="${target}"] ${CONTENT}`).last();
    const now = async () => {
      if (await error.count()) return { refused: await error.first().innerText() };
      if (await drawn.isVisible()) {
        const text = await drawn.innerText();
        return { text, usable: target === "people" ? PEOPLE.test(text) : text.trim() && !LOADS.test(text) };
      }
      if (!await shown.isVisible()) return null;
      // Browser goes on when the person has answered what Home asks over it.
      const asks = desktop.frameLocator(`section.window[data-target="${target}"] .window-question iframe`).locator(".question-actions button");
      if (await asks.filter({ visible: true }).count()) return { usable: true, text: "" };
      const page = await contentOf(shown, WAIT);
      return page && { ...await howItIs(target, page), text: await page.locator("body").innerText() };
    };
    await this.press(target);
    let seen;
    try {
      seen = await until(`the page of ${target}`, async () => {
        const one = await now();
        return (one?.refused || one?.usable) && one;
      }, 60);
    } catch (late) {
      seen = { refused: late.message };
    }
    await this.page.screenshot({ path: `${this.screens}/icon-${target}-${this.size}.png` });
    const refused = seen.refused ?? seen.text.match(/[^\n]*(could not (be )?open|did not start)[^\n]*/i)?.[0];
    if (!this.newDesk && await drawn.isVisible()) {
      await pressTopPageControl(drawn.getByRole("button", { name: "Close", exact: true }), WAIT);
      await drawn.waitFor({ state: "hidden", ...WAIT });
    }
    if (target === "assistant" && await room.isVisible()) await this.leaveRoom();
    else if (target === "assistant" && await side.isVisible()) {
      await this.press(target); // its icon leads out again
      await side.waitFor({ state: "hidden", ...WAIT });
    }
    const windows = desktop.locator("section.window").filter({ visible: true });
    // An app may bring another one along, as Browser does with its question in Inbox. All of them go, and stay away.
    let empty = 0;
    await until(`the windows of ${target} close`, async () => {
      if (!await windows.count()) return (empty += 1) > 2;
      empty = 0;
      await windows.last().locator('[data-action="close"]').click({ timeout: 5000 });
      return false;
    });
    return refused?.replace(/\s+/g, " ").trim();
  }

  // People, at the list of contacts, wherever its person was last. A release of before the update shows it in a panel of
  // Home's own page or as an app of the first contract, with other words.
  async people() {
    const desktop = await this.desktop();
    const former = await this.smallScreen("people"), holder = screensOf(desktop, "people").last();
    const open = async () => (await former.isVisible() ? "former" : await holder.isVisible() && "now");
    if (!await open()) await this.press("people");
    if (await until("People opens", open) === "former") {
      const [contacts, back] = [former.getByText(/^Contacts \(/), former.getByRole("button", { name: /^(Back to your|Your) contacts$/ })];
      await contacts.or(back).first().waitFor(WAIT);
      if (await back.isVisible()) {
        const [answer] = await Promise.all([
          this.page.waitForResponse((one) => new URL(one.url()).pathname === "/api/apps/home/press", WAIT), back.click(WAIT)]);
        if (!answer.ok()) throw new Error(`Home did not take ${this.name}'s press in People: ${answer.status()}, ${await answer.text()}`);
      }
      await contacts.waitFor(WAIT);
      return former;
    }
    const people = await this.window("people", { screen: true });
    const tab = people.getByRole("tab", { name: /^People/ });
    if (await tab.getAttribute("aria-selected", WAIT) !== "true") await tab.click(WAIT);
    // On a phone one contact has the whole window.
    const [contacts, back] = [people.getByRole("heading", { name: /^Contacts \(/ }), people.getByRole("button", { name: "Contacts", exact: true })];
    await contacts.or(back).first().waitFor(WAIT);
    if (await back.isVisible()) await back.click(WAIT);
    await contacts.waitFor(WAIT);
    return people;
  }

  async closePeople() {
    const former = this.newDesk ? null : await this.smallScreen("people");
    if (!former || !await former.isVisible()) return this.close("people");
    await former.getByRole("button", { name: "Close", exact: true }).click(WAIT);
    await former.waitFor({ state: "hidden", ...WAIT });
  }

  // Assistant has a room of its own, behind the button at the start of the Dock.
  async assistant() {
    const desktop = await this.desktop();
    await desktop.locator(this.newDesk ? '[data-id="dock.assistant"]' : "#assistant-toggle").click(WAIT);
    const room = this.room(desktop);
    await room.waitFor({ state: "visible", ...WAIT });
    const page = await contentOf(room, WAIT);
    if (isDrawn(page)) await drawn(page, WAIT);
    else await page.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "visible", ...WAIT });
    return page;
  }

  // System, at one section of Home's own page. Since the sealed System it opens as an app, and the app leads there for
  // whatever Home does itself: keys, kits, accounts, agents and models. The System of an older release is that page.
  async system(section) {
    // Home keeps its settings page in front until closed. An offer must start in the app.
    if (section === "updates") await this.close("system");
    const desktop = await this.desktop();
    await desktop.locator(this.newDesk ? '[data-id="bar.home"]' : "#toolbar-home").click(WAIT);
    await desktop.locator(this.newDesk ? '[data-id="home.settings"]' : "#identity-menu-system").click(WAIT);
    const system = await systemPage(desktop, await systemInFront(desktop), section);
    await this.still(desktop.locator('section.window.window-active[data-target="system"]').first());
    if (section === "updates") return system;
    // On a phone its sections are behind a button.
    if (this.size === "phone") {
      await system.locator('#system-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached", ...WAIT });
      await system.locator('[data-el-drawer-toggle="system-sidebar"]').click(WAIT);
    }
    await system.locator(`.settings-sidebar-item[data-settings="${section}"]`).click(WAIT);
    return system;
  }

  // Inbox, in the panel behind the bell.
  async inbox() {
    const desktop = await this.desktop();
    const shown = '[data-rail="inbox"][data-shown="true"]';
    if (this.newDesk) {
      if (!await desktop.locator(shown).isVisible()) await desktop.locator('[data-id="bar.inbox"]').click(WAIT);
    } else {
      const bell = desktop.locator("#toolbar-inbox");
      if (await bell.getAttribute("aria-expanded") !== "true") await bell.click(WAIT);
    }
    const rail = desktop.locator(this.newDesk ? `${shown} ${CONTENT}` : "#inbox-rail-frame");
    await rail.waitFor({ state: "visible", ...WAIT });
    return contentOf(rail, WAIT);
  }

  // Closes that panel again.
  async closeInbox() {
    const desktop = await this.desktop();
    await desktop.locator(this.newDesk ? '[data-id="rail.inbox.close"]' : "#inbox-rail-close").click(WAIT);
    await desktop.locator(this.newDesk ? '[data-rail="inbox"][data-shown="true"]' : "#inbox-rail").waitFor({ state: "hidden", ...WAIT });
  }

  // The pointer of a hand that goes on. At the edge of the desk it opens the switch of the spaces, which lies over the
  // Close button of a window there. The switch comes 160 ms after the pointer, also when the pointer has gone on by then,
  // and goes when the desk sees the pointer elsewhere. Over an app with a page of its own the desk does not see it. So the
  // hand moves along the bar until the switch is not there and does not come either, and then goes to the middle.
  async handAway() {
    const desktop = await this.desktop();
    if (this.newDesk) return;
    const { width, height } = this.page.viewportSize();
    const open = desktop.locator(".space-edge-sensor-left-keep");
    const until = Date.now() + WAIT.timeout;
    for (let step = 0; step < 2 || await open.count(); step += 1) {
      assert(Date.now() < until, "the switch of the spaces stays open");
      await this.page.mouse.move(width * 0.6 + step % 2, 20);
      await new Promise((done) => setTimeout(done, 200));
    }
    await this.page.mouse.move(width / 2, height / 2);
  }

  // Closes each window of this app, the one in front first: it can lie over the button of another one.
  async close(target) {
    const desktop = await this.desktop();
    const shown = desktop.locator(`section.window[data-target="${target}"]`);
    const front = desktop.locator(`section.window.window-active[data-target="${target}"]`);
    for (let left = await shown.count(); left > 0; left -= 1) {
      await this.handAway();
      const window = await front.first().isVisible() ? front.first() : shown.last();
      // On today's desk a window that has just come takes no press for a moment: it could be meant for what stood there before.
      if (this.newDesk) await until(`the window of ${target} takes a press`, () => window.evaluate((node) => !(Number(node.dataset.settles) > performance.now())));
      await window.locator('[data-action="close"]').click(WAIT);
      await until(`one window of ${target} less`, async () => await shown.count() < left);
    }
  }

  // One screen as this person sees it: plain words, nothing cut off, and a picture of it.
  // `whole` is the one long address that an app shows on purpose, in one place, for its person to compare. `walletAddress`
  // is that of a wallet which this person linked: its card names it. `written` is what an AI model wrote there: nobody
  // knows its words before, and only the words of Home have to be plain.
  async look(label, view, { controls = [], whole = "", walletAddress, transaction = {}, written = "" } = {}) {
    view ||= this.newDesk ? await this.desktop() : this.page; // the New Desktop draws the small apps too
    const text = await view.locator("body").innerText();
    try {
      if (whole) assert.equal(text.split(whole).length, 2, `${whole} stands there ${text.split(whole).length - 1} times`);
      let rest = whole ? text.replace(whole, "") : text;
      rest = rest.replace(written.trim(), "");  // once, where it stands
      // Wallet's review names each participant in full. Check each row once,
      // then check all remaining text, including any other copy of an address.
      for (const [field, address] of Object.entries(transaction)) {
        assert.match(address, /^0x[0-9a-f]{40}$/i);
        const row = `${field}: ${address}`;
        assert.equal(rest.split("\n").filter(line => line.trim() === row).length, 1, field);
        rest = rest.replace(row, `${field}: `);
      }
      assertPlainUserSurface(rest, { walletAddress });
    } catch (error) {
      throw new assert.AssertionError({ message: `${label}: ${error.message}: ${text.slice(0, 1500)}` });
    }
    // A person scrolls to a control that is further down.
    for (const control of controls) await view.locator(control).scrollIntoViewIfNeeded(WAIT);
    await captureView(this.page, view, `${this.screens}/${label}-${this.size}.png`, controls);
    return text;
  }
}

// A journey: `steps` gets { person, step }. person(name, address, size) is somebody at a desk or with a phone, with a
// browser and a passkey of their own.
export async function journey(screens, steps) {
  const { chromium } = requireProductSmokePlaywright();
  let browser, current = "";
  try {
    browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  } catch (error) {
    console.error(`BROWSER DID NOT START: ${error.message}`);
    process.exit(3);
  }
  const people = [];
  const person = async (name, base, size) => {
    const context = await browser.newContext({ viewport: SIZES[size], acceptDownloads: true, hasTouch: size === "phone" });
    const page = await context.newPage();
    await attachVirtualPasskey(context, page);
    people.push(new Person(name, base, size, context, page, screens));
    return people.at(-1);
  };
  const step = async (name, work) => {
    current = name;
    try {
      const why = await work();
      say({ step: name, state: "PASS", why: String(why || "as it should") });
    } catch (error) {
      if (!(error instanceof NotConnected)) throw error;
      say({ step: name, state: "NOT CONNECTED", why: error.message });
    }
  };
  try {
    await steps({ person, step });
    for (const one of people) assert.deepEqual(one.outside, [], `${one.name}'s browser asked somebody else than their Home`);
  } catch (error) {
    say({ step: current, state: "FAIL", why: error.message });
    for (const [number, one] of people.entries()) {
      await one.page.screenshot({ path: `${screens}/stopped-${one.name}-${one.size}-${number}.png` }).catch(() => {});
    }
    console.error(`at "${current}": ${error.stack || error}`);
    console.error(people.flatMap((one) => one.told.slice(-15)).join("\n"));
    process.exitCode = 1;
  } finally {
    await browser.close();
    process.stdin.destroy();
  }
}

export { assert, installedHomePassphrase };

/** What Assistant says before the first model. `here`: the release of this Home has models that run on it. */
export const firstModel = (here) =>
  `Get a model to start. ${here ? "Models run on this Home." : "Online models work with a key of your own."}`;
