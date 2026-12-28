import assert from "node:assert/strict";
import { join } from "node:path";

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

export async function readyInstalledDesktop(page, remaining = launchBudget(60000)) {
  const shell = page.frameLocator("#active-shell-frame");
  // #desktop exists before the signed summary sets up the sheet and restores windows.
  await shell.locator('body[data-home-status="ready"][data-home-authority="signed"]:not([data-stage-reset])')
    .waitFor({ state: "visible", timeout: remaining() });
  await shell.locator("#desktop").waitFor({ state: "visible", timeout: remaining() });
  const sheet = shell.locator("#setup-sheet");
  if (await sheet.isVisible()) {
    await shell.locator("#setup-sheet-close").click({ timeout: remaining() });
    await sheet.waitFor({ state: "hidden", timeout: remaining() });
  }
  return shell;
}

// A later signed summary can open setup during Playwright's actionability
// checks. Dismiss it once within half of the remaining 60 s launch budget
// (at most 5 s). Playwright waits for it to hide before sending the click.
async function clickLaunchControl(page, control, remaining) {
  const shell = page.frameLocator("#active-shell-frame");
  const sheet = shell.locator("#setup-sheet");
  let dismissalError;
  await page.addLocatorHandler(sheet, async () => {
    // Playwright invokes the handler as an event. Surface errors on the launch.
    try { await shell.locator("#setup-sheet-close").click({ timeout: Math.min(5000, remaining() / 2) }); }
    catch (error) { dismissalError = error; }
  }, { times: 1 });
  try {
    await control.click({ timeout: remaining() });
  } finally {
    await page.removeLocatorHandler(sheet);
    if (dismissalError) throw dismissalError;
  }
}

async function waitForInstalledAssistant(page, remaining) {
  const iframe = page.frameLocator("#active-shell-frame").locator("#assistant-space-frame");
  await iframe.waitFor({ state: "visible", timeout: remaining() });
  const assistant = await (await iframe.elementHandle({ timeout: remaining() })).contentFrame();
  await assistant.waitForURL(url => url.pathname.startsWith("/apps/assistant/"), { timeout: remaining() });
  await assistant.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "visible", timeout: remaining() });
  return assistant;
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
    if (!await shell.locator("#assistant-space-frame").isVisible()) {
      await clickLaunchControl(page, shell.locator("#assistant-toggle"), remaining);
    }
    return waitForInstalledAssistant(page, remaining);
  }
  // The dock hides an active window and brings an inactive window forward.
  const active = 'section.window.window-active[data-target="marketplace"] iframe.window-frame';
  if (!await shell.locator(active).last().isVisible()) {
    await clickLaunchControl(page, shell.locator('.taskbar-item[data-target="marketplace"]'), remaining);
  }
  // The shell also reveals a slow frame on a timer. Only its load handler
  // reports "load" after applying the window layout (shell-windows.js).
  const iframe = shell.locator(active + '[data-frame-visible-cause="load"]').last();
  await iframe.waitFor({ state: "visible", timeout: remaining() });
  const frame = await (await iframe.elementHandle({ timeout: remaining() })).contentFrame();
  await frame.waitForURL(url => url.pathname.startsWith("/apps/marketplace/"), { timeout: remaining() });
  return frame;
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

// Crossing the phone boundary is one clean stage reset (shell-phone-stage.js):
// it closes every open layer, the Assistant room included, before new input.
// Resizes and waits until the reset has committed the new form factor.
export async function resizeInstalledHome(page, viewport, timeout = 30000) {
  await page.setViewportSize(viewport);
  const factor = viewport.width <= 640 ? "phone" : viewport.width <= 1100 ? "tablet" : "desktop";
  await page.frameLocator("#active-shell-frame")
    .locator(`body[data-form-factor="${factor}"]:not([data-stage-reset])`)
    .waitFor({ state: "attached", timeout });
}

// Reopens the Assistant room a stage reset closed; its frame and conversation
// stay mounted. On a phone the Dock tucks under an open window, so the room's
// own control is pressed directly.
export async function reopenInstalledAssistant(page, timeout = 30000) {
  const shell = page.frameLocator("#active-shell-frame");
  const iframe = shell.locator("#assistant-space-frame");
  if (!await iframe.isVisible()) {
    await shell.locator("#assistant-toggle").dispatchEvent("click");
  }
  await iframe.waitFor({ state: "visible", timeout });
  const assistant = await (await iframe.elementHandle()).contentFrame();
  await assistant.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "visible", timeout });
  return assistant;
}

export async function returnInstalledHome(page, assistant, evidence, timeout = 10000) {
  // Assistant owns the visible Home control while Home's dock is hidden.
  await assistant.locator("#agent-shelf-flip-back").click({ timeout });
  const shell = page.frameLocator("#active-shell-frame");
  await shell.locator("#assistant-space").waitFor({ state: "hidden", timeout });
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
  const fields = dialog.locator("input:enabled");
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
