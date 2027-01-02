#!/usr/bin/env node

import {
  assert,
  chromium,
  jsonResponse,
  makeAppearanceRecord,
  makeSystemSummary,
  startSystemFixtureServer,
} from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { assertPhoneDrawer } from "./lib/phone-drawer-assert.mjs";

function appearanceRecord() {
  return makeAppearanceRecord({
    revision: 11,
    theme: "light",
    accent: "custom",
    accent_custom: "#336699",
    dock_auto_hide: false,
    sounds: true,
  });
}

function systemSummary() {
  return makeSystemSummary(appearanceRecord(), {
    proofBindingId: "proof:passkey:system-layout",
    deviceDid: "did:key:z6MkSystemLayoutDeviceDid111111111111111111111",
  });
}

const LAYOUT_HOST_SCRIPT = `
      window.addEventListener("message", (event) => {
        const frame = document.getElementById("system-frame");
        if (!frame || event.source !== frame.contentWindow) {
          return;
        }
        const data = event.data;
        if (
          data &&
          typeof data === "object" &&
          !Array.isArray(data) &&
          data.type === "home:app-ready" &&
          data.homeToken === "system-token"
        ) {
          event.source.postMessage({
            type: "home:clipboard-ready",
            schema: "elastos.home.clipboard.ready/v1",
            targetId: "system",
            homeToken: "system-token",
            parentOrigin: window.location.origin,
            generation: "clipboard-generation-1",
          }, "*");
        }
      });
`;

async function startServer() {
  return startSystemFixtureServer({
    title: "System UIUX layout fixture",
    background: "#0f1217",
    hostScript: LAYOUT_HOST_SCRIPT,
    async onApiRequest({ response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        jsonResponse(response, systemSummary());
        return true;
      }
      return false;
    },
  });
}

async function waitForSystemFrame(page) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const frame = page.frames().find((candidate) =>
      candidate.url().includes("/apps/system/"),
    );
    if (frame) {
      await frame.waitForSelector("#settings-search", { state: "attached" });
      return frame;
    }
    await page.waitForTimeout(50);
  }
  throw new Error("System frame did not load");
}

async function ensureSidebarVisible(frame) {
  const sidebar = frame.locator(".settings-sidebar");
  if (await sidebar.isVisible()) {
    return;
  }
  await frame.click(".sidebar-toggle");
  await frame.waitForFunction(
    () =>
      document.querySelector(".settings-sidebar")?.classList.contains("active") ===
      true,
  );
}

async function activateTab(frame, tab) {
  const tabSelector = `.settings-sidebar-item[data-settings="${tab}"]`;
  const tabButton = frame.locator(tabSelector);
  if (!(await tabButton.isVisible())) {
    await frame.click(".sidebar-toggle");
    await frame.waitForFunction(
      () =>
        document.querySelector(".settings-sidebar")?.classList.contains("active") ===
        true,
    );
  }
  await frame.click(tabSelector);
  await frame.waitForFunction(
    (nextTab) =>
      document
        .querySelector(`.settings-content[data-settings="${nextTab}"]`)
        ?.classList.contains("active") === true,
    tab,
  );
}

async function readLayoutMetrics(frame) {
  return frame.evaluate(() => {
    const rect = (selector) => {
      const element = document.querySelector(selector);
      if (!(element instanceof HTMLElement)) {
        throw new Error(`missing ${selector}`);
      }
      const box = element.getBoundingClientRect();
      return {
        left: box.left,
        top: box.top,
        right: box.right,
        bottom: box.bottom,
        width: box.width,
        height: box.height,
      };
    };
    const contentElement = document.querySelector(".settings-content-container");
    if (!(contentElement instanceof HTMLElement)) {
      throw new Error("missing .settings-content-container");
    }
    const contentStyle = window.getComputedStyle(contentElement);
    const systemFrame = {
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      scrollWidth: document.scrollingElement?.scrollWidth ?? 0,
      scrollHeight: document.scrollingElement?.scrollHeight ?? 0,
      sidebar: rect(".settings-sidebar"),
      search: rect("#settings-search"),
      content: {
        ...rect(".settings-content-container"),
        clientWidth: contentElement.clientWidth,
        clientHeight: contentElement.clientHeight,
        scrollWidth: contentElement.scrollWidth,
        scrollHeight: contentElement.scrollHeight,
        scrollTop: contentElement.scrollTop,
        overflowY: contentStyle.overflowY,
      },
    };
    return systemFrame;
  });
}

function assertRectWithinViewport(name, rect, metrics) {
  assert(rect.left >= -0.5, `${name} escapes the left viewport edge`, metrics);
  assert(rect.top >= -0.5, `${name} escapes the top viewport edge`, metrics);
  assert(
    rect.right <= metrics.innerWidth + 0.5,
    `${name} escapes the right viewport edge`,
    metrics,
  );
  assert(
    rect.bottom <= metrics.innerHeight + 0.5,
    `${name} escapes the bottom viewport edge`,
    metrics,
  );
}

function assertRectWithinRect(name, rect, bounds, metrics) {
  assert(rect.left >= bounds.left - 0.5, `${name} escapes the left container edge`, metrics);
  assert(rect.top >= bounds.top - 0.5, `${name} escapes the top container edge`, metrics);
  assert(rect.right <= bounds.right + 0.5, `${name} escapes the right container edge`, metrics);
  assert(rect.bottom <= bounds.bottom + 0.5, `${name} escapes the bottom container edge`, metrics);
}

async function scrollControlIntoView(frame, selector) {
  await frame.evaluate((targetSelector) => {
    const content = document.querySelector(".settings-content-container");
    const target = document.querySelector(targetSelector);
    if (!(content instanceof HTMLElement)) {
      throw new Error("missing .settings-content-container");
    }
    if (!(target instanceof HTMLElement)) {
      throw new Error(`missing ${targetSelector}`);
    }
    target.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, selector);
}

async function readControlMetrics(frame, selector) {
  return frame.evaluate((targetSelector) => {
    const target = document.querySelector(targetSelector);
    const content = document.querySelector(".settings-content-container");
    if (!(target instanceof HTMLElement)) {
      throw new Error(`missing ${targetSelector}`);
    }
    if (!(content instanceof HTMLElement)) {
      throw new Error("missing .settings-content-container");
    }
    const targetBox = target.getBoundingClientRect();
    const contentBox = content.getBoundingClientRect();
    return {
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      content: {
        left: contentBox.left,
        top: contentBox.top,
        right: contentBox.right,
        bottom: contentBox.bottom,
        width: contentBox.width,
        height: contentBox.height,
      },
      target: {
        left: targetBox.left,
        top: targetBox.top,
        right: targetBox.right,
        bottom: targetBox.bottom,
        width: targetBox.width,
        height: targetBox.height,
      },
    };
  }, selector);
}

// The models view fetches /api/capsules/catalog and /api/capsules/interfaces
// together when it becomes visible, and aborts both when the tab changes
// (capsules/home/browser/settings/model-management.js load() and stopRead()). A tab
// change before they answer reports them as net::ERR_ABORTED request failures,
// so let the pair answer before the smoke activates the next tab.
const MODELS_REQUESTS = ["/api/capsules/catalog", "/api/capsules/interfaces"];
// This fixture answers /api/capsules/interfaces with an empty registry
// (scripts/system-uiux-fixture.mjs), while bindMethods() requires five methods
// for this capsule, so load() takes its catch path and renders this fixed
// message (capsules/home/browser/settings/model-management.js). Two 2xx answers plus
// this exact text is the settled state; any other text, or a missing or
// non-2xx answer, is a failure rather than a settled view.
// This wait only lets the layout check leave the Models tab after its two
// requests have finished. It does not prove the Models view works: any error
// on load()'s catch path shows this same text. Whether models load and bind
// is not this layout smoke's job.
const MODELS_SETTLED_TEXT =
  "Models are unavailable. Check your connection and trusted catalog, then retry.";
const MODELS_SETTLE_LIMIT_MS = 5_000;

// Register the listener before the models tab opens, because the view starts
// both requests as it becomes visible and their response events can arrive
// before the tab click settles.
function watchModelsResponses(page) {
  const answers = [];
  const listener = (response) => {
    const path = new URL(response.url()).pathname;
    if (MODELS_REQUESTS.includes(path)) {
      answers.push({ path, status: response.status() });
    }
  };
  page.on("response", listener);
  return { answers, stop: () => page.off("response", listener) };
}

function modelsStatusText(frame) {
  return frame.evaluate(() => {
    const status = document.querySelector(
      '[data-model-management] [role="status"]',
    );
    return status ? status.textContent : null;
  });
}

async function waitForModelsSettled(frame, answers) {
  const statusOf = (path) =>
    answers.filter((answer) => answer.path === path).at(-1)?.status ?? null;
  const succeeded = () =>
    MODELS_REQUESTS.every((path) => {
      const status = statusOf(path);
      return status !== null && status >= 200 && status < 300;
    });
  const deadline = Date.now() + MODELS_SETTLE_LIMIT_MS;
  let statusText = await modelsStatusText(frame);
  while (Date.now() < deadline) {
    if (statusText === MODELS_SETTLED_TEXT && succeeded()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
    statusText = await modelsStatusText(frame);
  }
  const seen = {
    statusText,
    responses: MODELS_REQUESTS.map((path) => ({
      path,
      status: statusOf(path),
    })),
  };
  assert(
    statusText === MODELS_SETTLED_TEXT,
    `Models view status text was ${JSON.stringify(statusText)} instead of ${JSON.stringify(MODELS_SETTLED_TEXT)}`,
    seen,
  );
  assert(
    succeeded(),
    "Models view requests were not both answered with a 2xx status",
    seen,
  );
}

async function assertScenario(page, width, height, screenshotPath) {
  await page.setViewportSize({ width, height });
  await page.goto(page.url(), { waitUntil: "networkidle" });
  const frame = await waitForSystemFrame(page);

  if (width <= 640) {
    await ensureSidebarVisible(frame);
  }

  const tabs = ["account", "personalization", "shell", "security", "permissions", "models", "storage", "sharing", "agents", "about"];
  const sidebarTabs = await frame.evaluate(() =>
    [...document.querySelectorAll(".settings-sidebar-item")].map((node) => node.dataset.settings));
  assert(sidebarTabs.join() === tabs.join(), "System sidebar tabs changed", { sidebarTabs });
  for (const tab of tabs) {
    if (tab !== "models") {
      await activateTab(frame, tab);
      continue;
    }
    // Watch the two response events before the tab opens the view.
    const models = watchModelsResponses(page);
    try {
      await activateTab(frame, "models");
      await waitForModelsSettled(frame, models.answers);
    } finally {
      models.stop();
    }
  }
  await ensureSidebarVisible(frame);
  await frame.fill("#settings-search", "dock");
  await frame.waitForFunction(
    () =>
      document
        .querySelector('.settings-sidebar-item[data-settings="personalization"]')
        ?.classList.contains("search-hidden") === false,
  );
  await activateTab(frame, "personalization");
  await ensureSidebarVisible(frame);
  await frame.fill("#settings-search", "");
  await frame.waitForFunction(
    () =>
      document.querySelector("#language-choice:enabled")?.value === "auto" &&
      document.querySelector("#open-appearance")?.disabled === false &&
      document.documentElement.dataset.elAccent === "custom" &&
      document.documentElement.style.getPropertyValue("--el-accent") === "#336699",
  );

  const metrics = await readLayoutMetrics(frame);
  assert(
    metrics.scrollWidth <= metrics.innerWidth,
    "System page scrolls sideways",
    metrics,
  );
  assert(
    metrics.content.scrollWidth <= metrics.content.clientWidth,
    "System content container scrolls sideways",
    metrics,
  );
  assertRectWithinViewport("System sidebar", metrics.sidebar, metrics);
  assertRectWithinViewport("System search", metrics.search, metrics);
  assertRectWithinViewport("System content", metrics.content, metrics);
  assert(
    metrics.search.bottom <= metrics.sidebar.bottom + 0.5,
    "System search clips outside the sidebar",
    metrics,
  );
  assert(
    metrics.content.overflowY === "auto" &&
      metrics.content.scrollHeight >= metrics.content.clientHeight,
    "System content container does not own vertical scrolling",
    metrics,
  );

  for (const [name, selector] of [
    ["System language choice", "#language-choice"],
    ["System language hint", "#language-hint"],
    ["System Appearance button", "#open-appearance"],
  ]) {
    await scrollControlIntoView(frame, selector);
    const controlMetrics = await readControlMetrics(frame, selector);
    assertRectWithinViewport(name, controlMetrics.target, controlMetrics);
    assertRectWithinRect(name, controlMetrics.target, controlMetrics.content, controlMetrics);
    assert(controlMetrics.target.height > 0, `${name} is not visible`, controlMetrics);
  }

  await activateTab(frame, "about");
  await scrollControlIntoView(frame, ".device-did-inline");
  const didMetrics = await readControlMetrics(frame, ".device-did-inline");
  assertRectWithinViewport("System device DID row", didMetrics.target, didMetrics);
  assertRectWithinRect(
    "System device DID row",
    didMetrics.target,
    didMetrics.content,
    didMetrics,
  );
  assert(
    didMetrics.target.height > 0,
    "System device DID row is not visible",
    didMetrics,
  );

  for (const selector of ["#connection-choice", "[data-connection=save]", "[data-connection=remove]", "[data-connection=problem]"]) {
    await frame.locator(`#connection ${selector}`).waitFor({ state: "visible" });
    await scrollControlIntoView(frame, `#connection ${selector}`);
    const metrics = await readControlMetrics(frame, `#connection ${selector}`);
    assertRectWithinViewport(`System connection ${selector}`, metrics.target, metrics);
    assertRectWithinRect(`System connection ${selector}`, metrics.target, metrics.content, metrics);
  }
  await frame.locator("#connection").screenshot({ path: screenshotPath.replace(/\.png$/, "-connection.png") });

  for (const part of ["own", "note", "give-back", "typed", "whose", "keeper"]) {
    const selector = `#number [data-number=${part}]`;
    await frame.locator(selector).waitFor({ state: "visible" });
    await scrollControlIntoView(frame, selector);
    const metrics = await readControlMetrics(frame, selector);
    assertRectWithinViewport(`System number ${part}`, metrics.target, metrics);
    assertRectWithinRect(`System number ${part}`, metrics.target, metrics.content, metrics);
  }
  await frame.locator("#number").screenshot({ path: screenshotPath.replace(/\.png$/, "-number.png") });

  await frame.evaluate(() => {
    const content = document.querySelector(".settings-content-container");
    if (content instanceof HTMLElement) {
      content.scrollTo({ top: 0, left: 0 });
    }
  });

  await frame.locator("body").screenshot({ path: screenshotPath });
}

async function assertFocusKeepsLayout(page, tab, selector, height) {
  await page.setViewportSize({ width: 1280, height });
  await page.goto(page.url(), { waitUntil: "networkidle" });
  const frame = await waitForSystemFrame(page);
  await activateTab(frame, tab);
  const shift = await frame.evaluate((selector) => {
    const container = document.querySelector(".settings-container");
    const content = document.querySelector(".settings-content-container");
    const sidebar = document.querySelector(".settings-sidebar");
    const input = document.querySelector(selector);
    if (
      !(container instanceof HTMLElement) ||
      !(content instanceof HTMLElement) ||
      !(sidebar instanceof HTMLElement) ||
      !(input instanceof HTMLElement)
    ) {
      throw new Error(`missing settings container, content, sidebar or ${selector}`);
    }
    content.scrollTo({ top: 0, left: 0 });
    // Closing the picker refocuses the hidden input even when its row is off screen.
    if (selector === "#recovery-import") {
      const row = input.closest(".recovery-actions");
      if (!(input instanceof HTMLInputElement) || input.type !== "file" ||
          !row || row.getBoundingClientRect().top < content.getBoundingClientRect().bottom) {
        throw new Error("Expected the Recovery Kit file input in a row below the fold");
      }
    }
    const before = {
      containerScrollTop: container.scrollTop,
      contentScrollTop: content.scrollTop,
      sidebarTop: sidebar.getBoundingClientRect().top,
    };
    input.focus();
    return {
      before,
      after: {
        containerScrollTop: container.scrollTop,
        contentScrollTop: content.scrollTop,
        sidebarTop: sidebar.getBoundingClientRect().top,
      },
      focused: document.activeElement === input,
      inputPosition: getComputedStyle(input).position,
    };
  }, selector);
  assert(shift.focused, `${selector} did not take focus`, shift);
  if (selector === "#recovery-import") {
    assert(shift.inputPosition === "fixed", "Recovery Kit file input must stay fixed", shift);
  }
  assert(
    shift.after.containerScrollTop === shift.before.containerScrollTop &&
      shift.after.contentScrollTop === shift.before.contentScrollTop &&
      Math.abs(shift.after.sidebarTop - shift.before.sidebarTop) < 0.5,
    `Focusing ${selector} scrolls the System content`,
    shift,
  );
}

// Phone stage: the menu button sits on the leading edge, on the same line as
// the page title, as a 44 px target.
async function assertPhoneTitleRow(page, screenshotPath) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(page.url(), { waitUntil: "networkidle" });
  const frame = await waitForSystemFrame(page);
  await frame.evaluate(() => document.documentElement.setAttribute("data-el-form-factor", "phone"));
  const row = await frame.evaluate(() => {
    const box = (selector) => document.querySelector(selector).getBoundingClientRect();
    const toggle = box(".sidebar-toggle");
    const title = box("#accounts-title");
    return {
      toggleLeft: Math.round(toggle.left),
      toggleWidth: Math.round(toggle.width),
      toggleHeight: Math.round(toggle.height),
      toggleCenter: Math.round(toggle.top + toggle.height / 2),
      titleCenter: Math.round(title.top + title.height / 2),
      titleLeft: Math.round(title.left),
      toggleRight: Math.round(toggle.right),
      sharedIcon: getComputedStyle(document.querySelector(".sidebar-toggle"), "::before").maskImage !== "none",
      hamburgerHidden: getComputedStyle(document.querySelector(".sidebar-toggle-button")).display === "none",
    };
  });
  await frame.locator("body").screenshot({ path: screenshotPath });
  assert(
    row.toggleLeft <= 8 && row.toggleWidth >= 44 && row.toggleHeight >= 44,
    "System phone menu button must be a 44 px target on the leading edge",
    row,
  );
  assert(
    Math.abs(row.toggleCenter - row.titleCenter) <= 2 && row.titleLeft >= row.toggleRight - 6,
    "System phone menu button must share the page title's line",
    row,
  );
  assert(
    row.sharedIcon && row.hamburgerHidden,
    "System phone menu button must draw the shared drawer icon, as the other capsules do",
    row,
  );
  await assertPhoneDrawer(page, frame, {
    label: "System",
    drawer: "#system-sidebar",
    room: ".settings-content-container",
    closeTarget: '.settings-sidebar-item[data-settings="personalization"]',
    screenshot: "/tmp/system-uiux-phone-drawer-390x844.png",
  });
  const activeTab = await frame.evaluate(() => document.querySelector(".settings-content.active")?.dataset.settings);
  assert(activeTab === "personalization", "System phone: picking a section in the drawer must open it", { activeTab });
}

async function main() {
  const server = await startServer();
  const pageErrors = [];
  const consoleErrors = [];
  const failedRequests = [];
  let browser;
  try {
    browser = await chromium.launch({
      headless: true,
      ...productSmokeLaunchOptions(),
    });
    const page = await browser.newPage({
      viewport: { width: 1280, height: 900 },
    });
    page.setDefaultNavigationTimeout(5_000);
    page.setDefaultTimeout(5_000);
    page.on("pageerror", (error) => {
      pageErrors.push(error.message);
    });
    page.on("console", (message) => {
      if (message.type() === "error") {
        consoleErrors.push(message.text());
      }
    });
    page.on("requestfailed", (request) => {
      failedRequests.push(
        `${request.url()} ${request.failure()?.errorText ?? "request failed"}`,
      );
    });

    await page.goto(`${server.baseUrl}/fixture`, { waitUntil: "networkidle" });
    const desktopScreenshot = "/tmp/system-uiux-desktop-1280x900.png";
    const narrowScreenshot = "/tmp/system-uiux-narrow-640x900.png";
    const phoneScreenshot = "/tmp/system-uiux-phone-390x844.png";
    await assertScenario(page, 1280, 900, desktopScreenshot);
    await assertScenario(page, 640, 900, narrowScreenshot);
    await assertPhoneTitleRow(page, phoneScreenshot);
    await assertFocusKeepsLayout(page, "personalization", "#open-appearance", 620);
    await assertFocusKeepsLayout(page, "security", "#recovery-import", 180);

    assert(
      server.requestFailures.length === 0,
      "System layout fixture returned 500 while serving static assets",
      server.requestFailures,
    );
    assert(
      pageErrors.length === 0,
      "System layout smoke hit page errors",
      pageErrors,
    );
    assert(
      consoleErrors.length === 0,
      "System layout smoke hit console errors",
      consoleErrors,
    );
    // Every failed request stays a failure here, including net::ERR_ABORTED.
    // The smoke never cancels catalogue or interface requests itself: it waits
    // for the models view to settle (waitForModelsSettled) before changing tabs
    // or navigating, so an abort means something outside this smoke aborted.
    assert(
      failedRequests.length === 0,
      "System layout smoke hit failed requests",
      failedRequests,
    );
    console.log(
      JSON.stringify(
        {
          screenshots: [desktopScreenshot, narrowScreenshot, phoneScreenshot],
        },
        null,
        2,
      ),
    );
  } finally {
    await browser?.close();
    await server.close();
  }
}

await main();
