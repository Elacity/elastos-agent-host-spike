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
  "gba-emulator": "#rom-library-list > *",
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
    const wrong = visible("#status.error");
    if (await wrong.count()) return { refused: await wrong.innerText() };
    // The game has drawn: its picture has more than one colour.
    return { usable: await page.evaluate(() => new Promise((done) => {
      const game = document.querySelector("#canvas");
      if (!game || document.querySelector("#power-led")?.classList.contains("off") !== false) return done(false);
      return requestAnimationFrame(() => {
        const copy = Object.assign(document.createElement("canvas"), { width: 60, height: 40 }).getContext("2d");
        copy.drawImage(game, 0, 0, 60, 40);
        done(new Set(new Uint32Array(copy.getImageData(0, 0, 60, 40).data.buffer)).size > 1);
      });
    })) };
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
      if (answer.status() >= 400) this.told.push(`${name}, ${answer.status()} ${new URL(answer.url()).pathname}`);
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

  // The desktop, in the frame that Home shows it in.
  async desktop() {
    await this.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
      && document.body.dataset.homeAuthority === "signed", null, WAIT);
    const frame = await (await this.page.locator("#active-shell-frame").elementHandle(WAIT)).contentFrame();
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
    await desktop.locator("#toolbar-home").click(WAIT);
    await desktop.locator("#identity-menu-sign-out").click(WAIT);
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

  // Puts the welcome sheet away, as its Later button does. It comes by itself when the desktop has its first answer.
  async later() {
    const desktop = await this.desktop();
    const sheet = desktop.locator("#setup-sheet");
    await sheet.waitFor({ state: "visible", timeout: 10000 }).catch(() => {});
    if (await sheet.isVisible()) await desktop.locator("#setup-sheet-close").click();
    await sheet.waitFor({ state: "hidden", ...WAIT });
    return desktop;
  }

  // The page of an app's newest window.
  async window(target) {
    const desktop = await this.desktop();
    const found = desktop.locator(`section.window[data-target="${target}"] iframe.window-frame`).last();
    await found.waitFor({ state: "visible", ...WAIT });
    const frame = await (await found.elementHandle()).contentFrame();
    await frame.waitForURL((url) => url.pathname.startsWith(`/apps/${target}/`), WAIT);
    // It opens slowly. An animation without an end belongs to a page that still loads.
    await this.still(desktop.locator(`section.window[data-target="${target}"]`).last());
    return frame;
  }

  // Opens an app with its icon.
  async open(target) {
    const desktop = await this.desktop();
    // The icon of the app in front puts its window away.
    const front = desktop.locator(`section.window.window-active[data-target="${target}"]`);
    if (!await front.isVisible()) await this.press(target);
    return this.window(target);
  }

  // Presses an app's icon: in the Dock when it is there, else on a phone's screen or among a desktop's apps.
  async press(target) {
    const desktop = await this.desktop();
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
    const list = desktop.locator("#toolbar-identity-menu");
    await desktop.locator("#toolbar-home").click(WAIT);
    await list.waitFor({ state: "visible", ...WAIT });
    await this.still(list);
    await this.page.screenshot({ path: `${this.screens}/menu-${this.size}.png` });
    const names = await list.getByRole("menuitem").allInnerTexts();
    await desktop.locator("#toolbar-home").click(WAIT);
    await list.waitFor({ state: "hidden", ...WAIT });
    return names.map((name) => name.trim());
  }

  // Presses the icon of an app, waits for what comes, and puts it away. What Home or the app says when it does not
  // open, else nothing.
  async tryIcon(target) {
    const desktop = await this.desktop();
    const error = desktop.locator("section.window .window-error").filter({ visible: true });
    const drawn = this.page.locator(`#home-v2-frame[data-app="${target}"]`);
    const room = desktop.locator("#assistant-space-frame"); // Assistant has a room and no window
    const shown = target === "assistant" ? room
      : desktop.locator(`section.window[data-target="${target}"] iframe.window-frame`).last();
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
      const page = await (await shown.elementHandle()).contentFrame();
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
    if (await drawn.isVisible()) {
      await pressTopPageControl(drawn.getByRole("button", { name: "Close", exact: true }), WAIT);
      await drawn.waitFor({ state: "hidden", ...WAIT });
    }
    if (target === "assistant" && await room.isVisible()) {
      const page = await (await room.elementHandle()).contentFrame();
      await page.locator("#agent-shelf-flip-back").click(WAIT);
      await desktop.locator("#assistant-space").waitFor({ state: "hidden", ...WAIT });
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

  // People, which Home draws in a panel of its own page. It runs on when the panel is closed, so it can still show
  // where the person was last: back to the contacts first.
  async people() {
    const panel = this.page.locator('#home-v2-frame[data-app="people"]');
    if (!await panel.isVisible()) await this.press("people");
    const [contacts, back] = [panel.getByText(/^Contacts \(/), panel.getByRole("button", { name: /^(Back to your|Your) contacts$/ })];
    await contacts.or(back).first().waitFor(WAIT);
    if (await back.isVisible()) await this.pressInPeople(back);
    await contacts.waitFor(WAIT);
    return panel;
  }

  // One of People's own buttons. Home takes no press for a screen that People has just replaced, and a closed People
  // draws what is new only when it is opened again. So whoever presses here waits first for what is still to change.
  async pressInPeople(button) {
    const [answer] = await Promise.all([
      this.page.waitForResponse((one) => new URL(one.url()).pathname === "/api/apps/home/press", WAIT), button.click(WAIT)]);
    if (!answer.ok()) throw new Error(`Home did not take ${this.name}'s press in People: ${answer.status()}, ${await answer.text()}`);
  }

  async closePeople() {
    const panel = this.page.locator('#home-v2-frame[data-app="people"]');
    await panel.getByRole("button", { name: "Close", exact: true }).click(WAIT);
    await panel.waitFor({ state: "hidden", ...WAIT });
  }

  // Assistant has a room of its own, behind the button at the start of the Dock.
  async assistant() {
    const desktop = await this.desktop();
    await desktop.locator("#assistant-toggle").click(WAIT);
    const room = desktop.locator("#assistant-space-frame");
    await room.waitFor({ state: "visible", ...WAIT });
    const page = await (await room.elementHandle()).contentFrame();
    await page.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "visible", ...WAIT });
    return page;
  }

  // System has no icon. It is in the menu behind the logo.
  async system(section) {
    const desktop = await this.desktop();
    await desktop.locator("#toolbar-home").click(WAIT);
    await desktop.locator("#identity-menu-system").click(WAIT);
    const system = await this.window("system");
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
    const bell = desktop.locator("#toolbar-inbox");
    if (await bell.getAttribute("aria-expanded") !== "true") await bell.click(WAIT);
    const rail = desktop.locator("#inbox-rail-frame");
    await rail.waitFor({ state: "visible", ...WAIT });
    return (await rail.elementHandle()).contentFrame();
  }

  async close(target) {
    const desktop = await this.desktop();
    const shown = desktop.locator(`section.window[data-target="${target}"]`).last();
    // Another app's window can lie over its button. Its icon brings it to the front.
    const others = desktop.locator(`section.window.window-active:not([data-target="${target}"])`);
    if (this.size !== "phone" && await others.first().isVisible()) await this.press(target);
    await shown.locator('[data-action="close"]').click(WAIT);
    await shown.waitFor({ state: "detached", ...WAIT });
    // A finger leaves the glass. A mouse would stay at the left edge, where Home then keeps its switch between spaces open.
    if (this.size === "phone") await this.page.mouse.move(this.page.viewportSize().width / 2, this.page.viewportSize().height / 2);
  }

  // One screen as this person sees it: plain words, nothing cut off, and a picture of it.
  async look(label, view = this.page, { ownId = false, controls = [] } = {}) {
    const text = await view.locator("body").innerText();
    try {
      assertPlainUserSurface(text, { allowCopyId: ownId });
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
      await one.page.screenshot({ path: `${screens}/stopped-${number}.png` }).catch(() => {});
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
