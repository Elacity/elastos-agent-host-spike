// What people do in a real browser on their installed Homes, for the journeys of scripts/v3-acceptance (paths 21 to 24).
// Every step says how it ended on standard output, one line of JSON. ask() hands a question to the path file, which sees
// the computer and not only the page, and waits for its answer on standard input.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { installedHomePassphrase, openInstalledHomeKeys } from "../ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";
import {
  DESKTOP_VIEWPORT, PHONE_VIEWPORT, assertPlainUserSurface, attachVirtualPasskey, captureView,
} from "./e2e-journey-common.mjs";

export const WAIT = { timeout: 60000 };
const SIZES = { desk: DESKTOP_VIEWPORT, phone: PHONE_VIEWPORT };
const answers = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const say = (line) => console.log(JSON.stringify(line));

// The installed program does not offer this yet. The journey goes on without it.
export class NotConnected extends Error {}

export async function ask(question, about = {}) {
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
    await desktop.locator("#toolbar-home").click(WAIT);
    await desktop.locator("#identity-menu-sign-out").click(WAIT);
    const sure = desktop.getByRole("button", { name: /^Sign out$/i }).last();
    if (await sure.isVisible().catch(() => false)) await sure.click();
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
    await found.evaluate((node) => Promise.all(node.closest(".window").getAnimations({ subtree: true })
      .filter((one) => one.effect.getComputedTiming().endTime !== Infinity).map((one) => one.finished.catch(() => {}))));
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
    const icon = desktop.locator(`#phone-home .phone-home-app[data-target="${target}"]`).first();
    if (await dock.isVisible()) {
      await dock.click(WAIT);
    } else if (this.size === "phone") {
      await icon.click(WAIT);
    } else {
      await desktop.locator("#launcher-toggle").click(WAIT);
      await desktop.locator(`#launcher-grid .launcher-card[data-target="${target}"]`).first().click(WAIT);
    }
  }

  // People, which Home draws in a panel of its own page. It runs on when the panel is closed, so it can still show
  // where the person was last: back to the contacts first.
  async people() {
    const panel = this.page.locator('#home-v2-frame[data-app="people"]');
    if (!await panel.isVisible()) await this.press("people");
    const [contacts, back] = [panel.getByText(/^Contacts \(/), panel.getByRole("button", { name: "Back to your contacts" })];
    await contacts.or(back).first().waitFor(WAIT);
    if (await back.isVisible()) await back.click(WAIT);
    await contacts.waitFor(WAIT);
    return panel;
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
    await shown.locator('[data-action="close"]').click(WAIT);
    await shown.waitFor({ state: "detached", ...WAIT });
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
