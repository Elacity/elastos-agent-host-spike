import assert from "node:assert/strict";
import { join } from "node:path";
import { CONTENT, appIn, contentOf, desktopOf, isDrawn, shown } from "./lib/home-place.mjs";

// Home gives its launch request 30 s (home-gui-shell.js). Give the whole
// dock launch 60 s, including restoration, that request and the app handoff.
// Playwright treats zero as unlimited, so never pass it an expired budget.
function launchBudget(timeout) {
  const deadline = performance.now() + timeout;
  return () => {
    const remaining = Math.ceil(deadline - performance.now());
    if (!(remaining > 0 && Number.isFinite(remaining))) {
      throw Object.assign(new Error("Installed Home launch deadline expired"), { name: "TimeoutError" });
    }
    return remaining;
  };
}

// A new Home shows the New Desktop, a sealed app that Home draws. A Home that was updated can still show the earlier one.
// Both have the same frame, windows and body marks; a control has a name in each. "Later" lies on the welcome of either.
const either = (earlier, now) => `${earlier}, [data-id="${now}"]`;
export const HOME_MENU = either("#toolbar-home", "bar.home"), HOME_SETTINGS = either("#identity-menu-system", "home.settings");
export const STATUS_MENU = either("#toolbar-control-centre", "bar.status");
export const ICONS_SWITCH = either("#control-centre-desktop-icons", "status.icons");
const LATER = either("#setup-sheet-close", "wish.around"), MARK = either("#assistant-toggle", "dock.assistant");
const dockApp = target => either(`.taskbar-item[data-target="${target}"]`, `dock.app.${target}`);

/** The desktop once this person can use it. Home asks a person once what they would like to do first. In a new Home that
    question can come a moment after the desktop stands there, and then it lies over all of it: `isNew` waits for it. */
export async function readyInstalledDesktop(page, remaining = launchBudget(60000), { isNew = false } = {}) {
  const shell = await desktopOf(page, { timeout: remaining() });
  // #desktop exists before the signed summary sets up the sheet and restores windows.
  await shell.locator('body[data-home-status="ready"][data-home-authority="signed"]:not([data-stage-reset])')
    .waitFor({ state: "visible", timeout: remaining() });
  await shell.locator("#desktop").waitFor({ state: "visible", timeout: remaining() });
  const later = shell.locator(LATER);
  if (isNew) await later.waitFor({ state: "visible", timeout: remaining() });
  if (await later.isVisible()) {
    await later.click({ timeout: remaining() });
    await later.waitFor({ state: "hidden", timeout: remaining() });
  }
  return shell;
}

// A later signed summary can open setup during Playwright's actionability
// checks. Dismiss it once within half of the remaining 60 s launch budget
// (at most 5 s). Playwright waits for it to hide before sending the click.
async function clickLaunchControl(page, control, remaining) {
  // A handler belongs to the page, so an earlier Home's frame has to be named from there.
  const desktop = await desktopOf(page, { timeout: remaining() });
  const shell = desktop === page.mainFrame() ? desktop : page.frameLocator("#active-shell-frame");
  const later = shell.locator(LATER);
  let dismissalError;
  await page.addLocatorHandler(later, async () => {
    // Playwright invokes the handler as an event. Surface errors on the launch.
    try { await later.click({ timeout: Math.min(5000, remaining() / 2) }); }
    catch (error) { dismissalError = error; }
  }, { times: 1 });
  try {
    await control.click({ timeout: remaining() });
  } finally {
    await page.removeLocatorHandler(later);
    if (dismissalError) throw dismissalError;
  }
}

// Assistant and Marketplace are sealed apps, whose screens Home draws. An element keeps the name that the app gave it in
// data-id, and a row of a list in data-key.
const roomHolder = shell => shell.locator(`iframe[data-route*="/screen.html?app=assistant"], [data-rail="room"][data-shown="true"] ${CONTENT}`)
  .first();

export const inScreen = (screen, id) => screen.locator(`[data-id="${id}"]`);
export const questionField = room => room.getByRole("textbox", { name: /^Your (next )?question$/ });

async function shownScreen(holder, remaining) {
  await holder.waitFor({ state: "visible", timeout: remaining() });
  const screen = await contentOf(holder, { timeout: remaining() });
  assert(isDrawn(screen), "Home does not draw this app itself");
  return shown(screen, { timeout: remaining() });
}

async function waitForInstalledAssistant(page, remaining) {
  const room = await shownScreen(roomHolder(await desktopOf(page, { timeout: remaining() })), remaining);
  await questionField(room).waitFor({ state: "visible", timeout: remaining() });
  return room;
}

export async function openAssistantFromMarketplace(page, button, setCheck, timeout = 60000) {
  const remaining = launchBudget(timeout);
  setCheck("open_assistant");
  await clickLaunchControl(page, button, remaining);
  setCheck("room");
  const assistant = await waitForInstalledAssistant(page, remaining);
  setCheck(null);
  return assistant;
}

export async function openInstalledApp(page, target, timeout = 60000) {
  assert(["marketplace", "assistant"].includes(target), "Unsupported installed Home app");
  return launchInstalledApp(page, target, launchBudget(timeout));
}

async function launchInstalledApp(page, target, remaining) {
  const shell = await readyInstalledDesktop(page, remaining);
  if (target === "assistant") {
    if (!await roomHolder(shell).isVisible()) {
      await clickLaunchControl(page, shell.locator(MARK), remaining);
    }
    return waitForInstalledAssistant(page, remaining);
  }
  // The dock hides an active window and brings an inactive window forward.
  const active = `section.window.window-active[data-target="marketplace"] ${CONTENT}`;
  // After a sign-in Home brings back the windows of before. One that came while the Dock was pressed is hidden by that
  // press, and a person presses again.
  while (!await shell.locator(active).last().isVisible()) {
    await clickLaunchControl(page, shell.locator(dockApp("marketplace")), remaining);
    await shell.locator(active).last().waitFor({ state: "visible", timeout: Math.min(10000, remaining()) }).catch(() => {});
    remaining();
  }
  // The earlier shell also reveals a slow frame on a timer. Only its load handler
  // reports "load" after applying the window layout.
  const loaded = `section.window.window-active[data-target="marketplace"] [data-ready="true"] ${CONTENT}`;
  const market = await shownScreen(shell.locator(`${active}[data-frame-visible-cause="load"], ${loaded}`).last(), remaining);
  assert.equal(await appIn(market), "marketplace", "the window shows Marketplace");
  return market;
}

export async function openInstalledAssistant(page, homeUrl, timeout = 60000) {
  const remaining = launchBudget(timeout);
  assert((await page.goto(homeUrl, { waitUntil: "domcontentloaded", timeout: remaining() })).ok(), "installed Home frontdoor responds successfully");
  await page.waitForFunction(() =>
    (document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed") ||
    document.querySelector("#home-unlock")?.hidden === false,
  null, { timeout: remaining() });
  assert.equal(await page.locator("#home-unlock").isVisible(), false, "second Home requires a refreshed signed session");
  await page.waitForFunction(() =>
    document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed" &&
    document.querySelector("#home-unlock")?.hidden !== false,
  null, { timeout: remaining() });
  return launchInstalledApp(page, "assistant", remaining);
}

// A desktop that becomes a phone leaves the Assistant's room, in a scene that
// comes a moment after the new form factor. Resizes and waits for both, or the
// room is still seen, nobody opens it again, and then it is gone.
export async function resizeInstalledHome(page, viewport, timeout = 30000) {
  const body = (await desktopOf(page, { timeout })).locator("body");
  const factor = viewport.width <= 640 ? "phone" : viewport.width <= 1100 ? "tablet" : "desktop";
  const leaves = factor === "phone" && await body.getAttribute("data-form-factor", { timeout }) !== "phone";
  await page.setViewportSize(viewport);
  await (await desktopOf(page, { timeout }))
    .locator(`body[data-form-factor="${factor}"]${leaves ? ':not([data-space="room"])' : ""}`)
    .waitFor({ state: "attached", timeout });
}

// Reopens the Assistant room a stage reset closed; its conversation stays. On a
// phone the Dock tucks under an open window, so the room's own control is
// pressed directly.
export async function reopenInstalledAssistant(page, timeout = 30000) {
  const shell = await desktopOf(page, { timeout });
  if (!await roomHolder(shell).isVisible()) {
    await shell.locator(MARK).dispatchEvent("click");
  }
  return waitForInstalledAssistant(page, launchBudget(timeout));
}

export async function returnInstalledHome(page, evidence, timeout = 10000) {
  const shell = await desktopOf(page, { timeout });
  // The mark in the Dock leads into the room, and back.
  if (await roomHolder(shell).isVisible()) await shell.locator(MARK).click({ timeout });
  await roomHolder(shell).waitFor({ state: "hidden", timeout });
  await shell.locator("#desktop").waitFor({ state: "visible", timeout });
  assert.equal(await page.getAttribute("body", "data-home-status"), "ready");
  await page.screenshot({ path: join(evidence, "finite-home-recovery.png"), fullPage: true });
}

// Setup ends with the Home passphrase. A restarted Home asks for it again.
// Either way the page reloads once Home is open.
export const installedHomePassphrase = "installed Home passphrase";

export async function openInstalledHomeKeys(page, action = "Set passphrase", timeout = 60000, passphrase = installedHomePassphrase) {
  const dialog = page.locator("#home-keys");
  // A new Home saves its Recovery Kit with the same button.
  const button = dialog.getByRole("button", { name: action === "Set passphrase" ? /^(Set passphrase|Save the kit and open Home)$/ : action, exact: true });
  await button.waitFor({ state: "visible", timeout });
  // A new Home offers a passphrase. The journeys use one of their own.
  const own = dialog.getByRole("button", { name: "Write my own", exact: true });
  if (await own.isVisible()) await own.click();
  const fields = dialog.locator("input:enabled:not([type=checkbox])").locator("visible=true");
  for (let index = 0; index < await fields.count(); index += 1) {
    await fields.nth(index).fill(passphrase);
  }
  const reloaded = page.waitForEvent("domcontentloaded", { timeout });
  // A press that fails first is the one to report. This wait may not end the run by itself then.
  reloaded.catch(() => {});
  const kit = action === "Set passphrase" && await button.innerText() === "Save the kit and open Home";
  await button.click();
  // Home asks if the owner has the file that the browser saves.
  if (kit) await dialog.getByRole("button", { name: "I have the file", exact: true }).click({ timeout });
  await reloaded;
  // The page of a locked Home is ready and signed too, and shows its question again.
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed"
    && !document.querySelector("#home-keys")?.open, null, { timeout });
}
