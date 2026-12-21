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

export async function waitForInstalledAssistant(page, remaining = launchBudget(60000)) {
  const iframe = page.frameLocator("#active-shell-frame").locator("#assistant-space-frame");
  await iframe.waitFor({ state: "visible", timeout: remaining() });
  const assistant = await (await iframe.elementHandle({ timeout: remaining() })).contentFrame();
  await assistant.waitForURL(url => url.pathname.startsWith("/apps/assistant/"), { timeout: remaining() });
  await assistant.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "visible", timeout: remaining() });
  return assistant;
}

export async function openInstalledApp(page, target, timeout = 60000) {
  assert(["marketplace", "assistant"].includes(target), "Unsupported installed Home app");
  const remaining = launchBudget(timeout);
  const shell = await readyInstalledDesktop(page, remaining);
  if (target === "assistant") {
    if (!await shell.locator("#assistant-space-frame").isVisible()) {
      await shell.locator("#assistant-toggle").click({ timeout: remaining() });
    }
    return waitForInstalledAssistant(page, remaining);
  }
  // The dock hides an active window and brings an inactive window forward.
  const active = 'section.window.window-active[data-target="marketplace"] iframe.window-frame';
  if (!await shell.locator(active).last().isVisible()) {
    await shell.locator('.taskbar-item[data-target="marketplace"]').click({ timeout: remaining() });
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
  assert((await page.goto(homeUrl, { waitUntil: "domcontentloaded", timeout })).ok(), "installed Home frontdoor responds successfully");
  await page.waitForFunction(() =>
    (document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed") ||
    document.querySelector("#home-unlock")?.hidden === false,
  null, { timeout });
  assert.equal(await page.locator("#home-unlock").isVisible(), false, "second Home requires a refreshed signed session");
  await page.waitForFunction(() =>
    document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed" &&
    document.querySelector("#home-unlock")?.hidden !== false,
  null, { timeout });
  return openInstalledApp(page, "assistant", timeout);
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
