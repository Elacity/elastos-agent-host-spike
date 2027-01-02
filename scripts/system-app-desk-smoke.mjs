// System in the real desktop with its two faces: the app, and Home's own page
// for the careful steps. Each of them stands open once at most. The app here is its screens
// from capsules/system/src/tests.rs, and Home's API is a small one of this file.
// The page is the one that ships (capsules/home/browser/settings), drawn in Home's own.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each step
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { createHome, serve, soon } from "./lib/app-screen-fixture.mjs";
import { glassKeyboard } from "./lib/glass-keyboard.mjs";
import { createDeskView } from "./lib/home-desk-view.mjs";
import { PLACES, smallTargets } from "./lib/page-checks.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { inertSystemApiResponse, makeAppearanceRecord, makeSystemSummary } from "./system-uiux-fixture.mjs";

const HOME = fileURLToPath(new URL("../capsules/home/browser/", import.meta.url));
const SCREENS = JSON.parse(await readFile(new URL("./lib/system-app-screens.json", import.meta.url), "utf8"));
const TYPES = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp", ".woff2": "font/woff2",
};
const PERSON = "did:elastos:fixture-system";

function createDesk(current) {
  const desk = { pages: new Set(), launches: [], steps: [], asked: [], refused: [], withSession: [], models: 0, agents: 0, session: null, token: 1, appStarts: true, deskStarts: true, view: createDeskView(), held: null, update: null, language: "auto" };
  const summary = () => ({
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: {
      device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
    },
    authority: { signed_in: true, principal_id: PERSON, session_id: "s", proof_binding_id: "p", wallet_connected: false },
    browser_state: {
      schema: "elastos.home.browser-state/v1", principal_id: PERSON, localhost_root: "localhost://fixture", layout: { firstWishDue: false },
      recent_targets: [], session: desk.session || { browser_context_id: null, root_shell: "home-gui", windows: [] },
    },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{
      name: "home-desk", title: "Desktop", description: "", route: "", role: "shell", trust_state: "trusted", launchable: true,
    }] },
    appearance: {
      schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff",
      dock_auto_hide: false, sounds: false, focus_mode: false, language: desk.language, background_image_url: null,
      background_overlay_enabled: true, background_overlay_opacity: 0.55,
    },
    runtime: { running: true, kind: "local", running_capsules: [] },
    room: { pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offers: [], remote_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], counts: {}, policy: {} },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: {}, policy: {} },
    targets: [{ target: "system", title: "System", description: "System", route: "", attach_kind: "screen", role: "app",
      target_kind: "app", icon: [], window_policy: "single" }],
  });
  // As gateway_home_page.rs decides it.
  const launch = ({ target, query = {} }) => {
    const answer = { target, title: "System", route: "", expires_at: Date.now() / 1000 + 3600 };
    if (target === "home-desk") {
      if (!desk.deskStarts) return { target, attach_kind: "component", launch_status: "failed", launch_detail: "Not in this test.", route: "" };
      desk.view.start();
      return { target, title: "Desktop", attach_kind: "component", role: "shell", launch_status: "launched", capsule_id: target, route: "" };
    }
    desk.launches.push(query);
    const token = `t${desk.token += 1}`;
    const careful = ["account", "security", "models", "agents"].includes(query.settings) || query.focus || query.recovery;
    const { view, run: old } = query;
    if (view === "page" || (view !== "app" && careful) || !desk.appStarts) {
      desk.pages.add(token);
      return { ...answer, attach_kind: "settings", launch_status: null, capsule_id: null, app: "system", window: 0, app_token: token, query };
    }
    const run = current.runs[old] ? old : `run-${desk.launches.length}`;
    if (!current.runs[run]) {
      const home = current.runs[run] = createHome();
      home.answersRows = false;
      home.tokens.clear();
      home.title = "System";
      const name = Object.keys(SCREENS).find((name) => name === { personalization: "Appearance" }[query.settings]) || "Accounts";
      home.present(SCREENS[name].elements);
      for (const [id, rows] of Object.entries(SCREENS[name].rows)) if (rows.length) home.put(id, rows.map((row, place) => [place, row]));
      desk.app = home;
    }
    current.runs[run].tokens.add(token);
    return { ...answer, attach_kind: "screen", launch_status: "launched", capsule_id: run, app: "system", run, window: 0, app_token: token };
  };
  desk.answer = async ({ request, response, url, send, bodyOf }) => {
    const path = url.pathname;
    const body = async () => JSON.parse((await bodyOf(request)).toString() || "null");
    // Home's own page for System has its launch and nothing else, whichever part of it asks.
    if (desk.pages.has(request.headers["x-elastos-home-token"]) && request.headers.cookie) desk.withSession.push(path);
    if (path === "/api/capsules/catalog") desk.models += 1;
    if (path.startsWith("/apps/home/")) {
      const file = join(HOME, normalize(path.slice("/apps/home/".length) || "index.html"));
      if (file.endsWith("/settings/here.js")) await desk.lateCode;
      if (!file.startsWith(HOME) || !existsSync(file) || (desk.noFile && file.endsWith(desk.noFile))) send(404, "");
      else send(200, await readFile(file), TYPES[extname(file)] || "application/octet-stream");
    } else if (path === "/api/apps/home/desk") {
      const { status, headers = {}, body: scene = "" } = await desk.view.answer(request.method, url,
        async () => (await bodyOf(request)).toString());
      response.writeHead(status, headers).end(scene);
    } else if (path.startsWith("/apps/system/")) {
      desk.refused.push(path);
      send(404, "");
    } else if (path === "/api/apps/system/summary") {
      desk.asked.push([request.headers["x-elastos-home-token"], request.headers.cookie || ""]);
      await desk.held;
      send(200, { ...makeSystemSummary(makeAppearanceRecord({ accent: "blue", dock_auto_hide: false, language: desk.language })), ...(desk.update && { runtime_update: desk.update }) });
    } else if (path === "/api/apps/system/agents") {
      desk.agents += 1;
      send(200, { agents: [{ agent_id: "agent:v2:" + "0a".repeat(16), display_name: "Ada", active: true, running: true }] });
    } else if (path === "/api/apps/system/ai-provider" && desk.noProvider) {
      desk.noProvider -= 1;
      send(503, { error: "Home is busy." });
    } else if (path === "/api/apps/system/agents/document") {
      const { path: file, content } = await body();
      if (content !== undefined) desk.task = content;
      send(200, file === "Documents" ? { files: desk.task === undefined ? [] : ["task.txt"] } : { content: desk.task ?? "" });
    } else if (path === "/api/auth/passkeys") send(200, { passkeys: [] });
    else if (path === "/api/auth/sessions/refresh") send(200, { home_token: "home", principal_id: PERSON, session_id: "s", proof_binding_id: "p" });
    else if (path === "/api/apps/home/window-closed") send(200, []);
    else if (/^\/api\/auth\/(passkey-step-up|passkeys\/[a-z/-]+)\/?.*begin$/.test(path) || path.startsWith("/api/auth/passkey")) {
      desk.steps.push([path, await body()]);
      send(403, { error: "This test has no passkey." });
    } else if (path === "/api/auth/home/lock-status") send(200, { encrypted: false, locked: false });
    else if (path === "/api/apps/home/summary") send(200, summary());
    else if (path === "/api/apps/home/runtime/ensure") send(200, { ready: true });
    else if (path === "/api/apps/home/events") send(200, { schema: "elastos.home.events/v1", events: [], cursor: "" });
    else if (path === "/api/apps/home/events/stream") {
      response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      response.write(": open\n\n");
    } else if (path === "/api/apps/home/launch") send(200, launch(await body()));
    else if (path === "/api/apps/home/state") {
      const state = await body();
      if (state.session) desk.session = state.session;
      send(200, { saved: true });
    } else {
      const answer = inertSystemApiResponse(path.replace(/rights\/lasts$/, "rights"));
      if (answer === null) return false;
      if (desk.directions && path === "/api/apps/system/move") {
        answer.on = true;
        answer.leaving = { stage: "ready", code: "sample", files: 1, bytes: 2000 };
      }
      if (desk.directions && path === "/api/apps/system/number") answer.offered_to = { name: "Alice" };
      send(200, answer);
    }
    return true;
  };
  return desk;
}

async function onTheDesk(engine, { current, origin, desk }, size, asks = "") {
  current.runs = {};
  const context = await engine.newContext({ ...size, reducedMotion: "reduce" });
  context.setDefaultTimeout(8_000);
  await context.addCookies([{ name: "home-session", value: "of-this-person", url: origin }]);
  if (engine.browserType().name() === "chromium") await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const page = await context.newPage();
  const errors = [];
  // What Safari says of a question whose page was loaded again.
  const left = /access control checks/;
  page.on("pageerror", (error) => { if (!left.test(error.message)) errors.push(String(error.stack || error)); });
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource|interactive-widget|access control checks/.test(message.text())) errors.push(message.text()); });
  page.on("response", (response) => { if (response.status() >= 400 && !/\/waiting$|\/passkey-step-up\/begin$/.test(response.url())) errors.push(`${response.status()} ${response.url()}`); });
  page.on("framenavigated", (frame) => { if (frame.parentFrame() && frame.url() !== "about:blank") errors.push(`a page in Home: ${frame.url()}`); });
  const gui = page;
  const windows = gui.locator('.window[data-target="system"]');
  const app = windows.locator('[data-frame="screen"]');
  const own = windows.locator('[data-frame="settings"]');
  await page.goto(`${origin}/apps/home/${asks}`);
  const at = (place) => own.locator(`.settings-content.active[data-settings="${place}"]`).waitFor();
  return { context, page, gui, windows, app, own, at, errors, desk, phone: size.viewport.width < 600 };
}

// Home keeps the language of a person and says it with every look at Home: a page that changed alone would go back.
async function speaks({ page, desk }, language) {
  desk.language = language;
  await page.evaluate((chosen) => elastosWords.set(chosen), language);
}

async function frontName({ page, phone }, name) {
  const front = page.locator('.window.window-active[data-target="system"]');
  await soon(name + " is in front", async () => await front.count() === 1 && await front.getAttribute("aria-label") === name);
  const title = phone ? front.locator(".window-head-title") : page.locator(".toolbar-active-title");
  await title.waitFor();
  assert.equal(await title.innerText(), name);
  assert.ok(await title.evaluate(node => {
    const box = node.getBoundingClientRect();
    return box.left >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight
      && node.scrollWidth <= node.clientWidth && node.scrollHeight <= node.clientHeight;
  }), name + " fits in full");
}

async function openSystem({ gui, phone }) {
  const icon = phone ? gui.locator(".phone-home-app", { hasText: "System" }) : gui.locator('.taskbar-item[data-target="system"]:visible');
  if (await icon.first().waitFor({ timeout: 3_000 }).then(() => true, () => false)) return icon.first().click();
  await gui.locator('[data-id="dock.apps"]').click();
  return gui.locator('[data-id="app.system"]').first().click();
}

// A new window does not take a press on Close in its first moment.
const closeSystem = ({ windows }) => soon("every window of System closes", async () => {
  for (const close of await windows.locator("[data-action='close']").all()) await close.click({ timeout: 500 }).catch(() => {});
  return await windows.count() === 0;
});

const chooses = async ({ own, at, phone }, section) => {
  if (phone) {
    // Its lines are drawn: a button that nobody sees would take the press as well.
    await own.locator(".sidebar-toggle-button").waitFor();
    await own.getByRole("button", { name: "Toggle settings sections" }).click();
  }
  await own.locator(`.settings-sidebar-item[data-settings="${section}"]`).click();
  await at(section);
};

const STEPS = {
  async "System opens as the app"(place) {
    await openSystem(place);
    await place.app.getByRole("heading", { name: "Accounts" }).waitFor();
    assert.equal(await place.windows.count(), 1);
    assert.equal(place.desk.launches.length, 1);
    assert.deepEqual(Object.keys(place.desk.launches[0]), ["home_origin"]);
    await soon("one name", async () => (await place.windows.locator(".window-head-title").first().textContent()).trim() === "System");
    await frontName(place, "System");
    if (place.phone) return;
    const [head, shown] = await Promise.all([place.windows.locator(".window-head"), place.app].map((node) => node.boundingBox()));
    assert.ok(shown.y >= head.y + head.height - 1, "the buttons of the window stand above the app, not on it");
  },

  async "a careful step opens Home's own page beside the app"(place) {
    const { app, own, at, desk, windows } = place;
    await app.getByRole("button", { name: "Passkeys, wallets and accounts" }).click();
    await soon("the app hears the press", () => desk.app.of("pressed").includes("open.passkeys"));
    // What Home answers to `settings.open`, and what its page shows for it.
    desk.app.notice({ home_opens: { system: "passkeys" } });
    await at("account");
    await frontName(place, "This Home");
    await own.getByRole("main", { name: "This Home", exact: true }).waitFor();
    assert.deepEqual([desk.launches.at(-1).view, desk.launches.at(-1).settings], ["page", "account"]);
    await soon("each stands open once", async () => await windows.count() === 2 && await own.count() === 1 && await app.count() === 1);
    assert.deepEqual(desk.asked, [["t3", ""]], "the page asks with its own launch and with nothing else");
    assert.deepEqual(desk.refused, []);
  },

  async "Home's page stays for whatever is asked of System next"(place) {
    const { gui, own, at, desk, phone } = place;
    const field = own.locator("#recovery-password");
    await chooses(place, "security");
    await field.fill("half a name");
    const [left, right] = await field.evaluate((node) => { const box = node.getBoundingClientRect(); return [box.left, innerWidth - box.right]; });
    assert.ok(left >= 0 && right >= 0, `the page is beside the screen: ${left}, ${right}`);
    if (phone) return;
    await gui.locator('.taskbar-item[data-target="system"]:visible').first().click({ button: "right" });
    await gui.getByRole("menuitem", { name: "Passkeys and Recovery…" }).click();
    await at("account");
    assert.equal(await own.count(), 1);
    assert.equal(desk.launches.length, 2, "it is asked where to go, not opened again");
    assert.equal(await field.inputValue(), "half a name", "what stood there is still there");
  },

  async "Home's keys, words, copies and passkey reach the page, once each"(place) {
    const { page, own, desk, windows, phone } = place;
    await chooses(place, "permissions");
    const lasts = own.locator('[aria-labelledby="rights-lasts-title"] [role="radio"]');
    await lasts.and(own.locator('[aria-checked="true"]')).waitFor();
    await lasts.first().press("ArrowDown");
    await soon("the arrow goes on inside the page", () => lasts.nth(1).evaluate((node) => node.getRootNode().activeElement === node));
    await chooses(place, "about");
    await own.locator("#device-did-copy").click();
    // Where the browser does not say that a person has just pressed, Home asks.
    const copied = own.locator('#device-did-copy[data-copied="true"]');
    const asks = page.locator("#home-clipboard-allow");
    await copied.or(asks).first().waitFor();
    if (await asks.isVisible()) await asks.click();
    await copied.waitFor();
    // Opened more than once, a press still asks once.
    await chooses(place, "account");
    const before = desk.steps.length;
    await own.locator("#passkey-add, #account-add-passkey").first().click();
    await soon("Home asks for the passkey", () => desk.steps.length > before);
    await page.waitForTimeout(300);
    assert.equal(desk.steps.length, before + 1);
    await speaks(place, "de");
    await own.getByRole("heading", { name: "Konten", level: 1 }).waitFor();
    await frontName(place, "Dieses Home");
    await own.getByRole("main", { name: "Dieses Home", exact: true }).waitFor();
    await speaks(place, "en");
    await own.getByRole("heading", { name: "Accounts", level: 1 }).waitFor();
    await frontName(place, "This Home");
    if (phone) return;
    // A key of Home leads out of the page, and Tab does not end in it.
    await own.locator('.settings-sidebar-item[data-settings="account"]').focus();
    await page.keyboard.press("F6");
    await soon("the keyboard is at the next part of the desktop", () => page.evaluate(() => !document.activeElement?.matches("[data-frame]")));
    assert.ok(await windows.count() >= 1);
  },

  async "after Home's question about a copy the keyboard is where it was"(place) {
    const { page, own, phone } = place;
    if (phone) return;
    await chooses(place, "about");
    const copy = own.locator("#device-did-copy"), sheet = page.locator("#home-clipboard-prompt");
    const [yes, no] = [sheet.locator("#home-clipboard-allow"), sheet.getByRole("button", { name: "Cancel" })];
    const has = (button) => button.evaluate((node) => node.getRootNode().activeElement === node);
    for (const answer of ["Cancel", "Escape", "yes"]) {
      // A press counts for five seconds, and each look of a test is one. After that Home asks in every browser.
      await copy.evaluate((node) => { node.focus(); setTimeout(() => node.click(), 6_000); });
      await new Promise((resolve) => setTimeout(resolve, 6_500));
      await yes.waitFor();
      await soon("the question has the keyboard, on its no", () => has(no));
      for (let press = 1; press <= 2; press += 1) {
        await page.keyboard.press("Tab");
        assert.equal(await sheet.evaluate((node) => node.contains(document.activeElement)), true, `Tab ${press} stays in the question`);
      }
      if (answer === "yes") await yes.focus();
      await page.keyboard.press(answer === "Escape" ? "Escape" : "Enter");
      await sheet.waitFor({ state: "hidden" });
      await soon(`the button has it again after ${answer}`, () => has(copy));
    }
  },

  async "Licences and sources opens in the page, and closes again"(place) {
    const { page, own } = place;
    await chooses(place, "about");
    await own.getByRole("button", { name: "Licences and sources" }).click();
    const licences = own.locator("#notices[open]");
    const part = licences.locator("select");
    await part.waitFor();
    const text = licences.locator("pre");
    await soon("the text of a licence", async () => (await text.innerText()).length > 200);
    const first = await text.innerText();
    await part.selectOption({ index: 3 });
    await soon("another part has other words", async () => await text.innerText() !== first);
    await page.keyboard.press("Escape");
    await licences.waitFor({ state: "detached" });
  },

  async "what is closed asks Home nothing more"(place) {
    const { page, desk } = place;
    const looksAgain = () => page.evaluate(() => { document.dispatchEvent(new Event("visibilitychange")); });
    await chooses(place, "models");
    await soon("the models of this Home are asked for", () => desk.models > 0);
    await page.waitForTimeout(500);
    let before = desk.models;
    await looksAgain();
    await soon("they are asked for again when the person comes back", () => desk.models > before);
    // An agent that runs is followed while its owner looks at it, and no longer.
    await chooses(place, "agents");
    await place.own.getByText("Running").first().waitFor();
    before = desk.agents;
    await soon("Home is asked how the agent goes on", () => desk.agents >= before + 2);
    await chooses(place, "models");
    await page.waitForTimeout(300);
    before = desk.agents;
    await page.waitForTimeout(3_500);
    assert.equal(desk.agents, before, "nobody looks at the agents");
    await closeSystem(place);
    await page.waitForTimeout(300);
    before = desk.models;
    await looksAgain();
    await page.waitForTimeout(700);
    assert.equal(desk.models, before, "the closed page looks for models");
    assert.deepEqual(desk.withSession, [], "Home's own page for System asked with the session of Home");
    await openSystem(place);
    await place.app.getByRole("heading", { name: "Accounts" }).waitFor();
    desk.app.notice({ home_opens: { system: "passkeys" } });
    await place.at("account");
  },

  async "the menu of System leads there from the app"(place) {
    const { gui, own, app, at, windows, desk, phone } = place;
    if (phone) return;
    await closeSystem(place);
    await openSystem(place);
    await app.getByRole("heading", { name: "Accounts" }).waitFor();
    await gui.locator('.taskbar-item[data-target="system"]:visible').first().click({ button: "right" });
    await gui.getByRole("menuitem", { name: "Passkeys and Recovery…" }).click();
    await at("account");
    assert.equal(desk.launches.at(-1).view, "page");
    await soon("each stands open once", async () => await windows.count() === 2 && await own.count() === 1);
  },

  async "whoever closes Home's page before it is ready reads of no fault"(place) {
    const { gui, own, app, desk, phone } = place;
    if (phone) return;
    // The desktop takes the same step twice in a moment for one, so each is another.
    for (const step of ["recovery", "models"]) {
      await closeSystem(place);
      await openSystem(place);
      await app.getByRole("heading", { name: "Accounts" }).waitFor();
      let answers = () => {};
      const slow = step === "recovery";
      desk.held = slow ? new Promise((resolve) => { answers = resolve; }) : null;
      desk.app.notice({ home_opens: { system: step } });
      await own.locator(".settings-container").waitFor();
      if (!slow) continue;
      await closeSystem(place);
      answers();
      await place.page.waitForTimeout(500);
      assert.equal(await gui.locator(".desk-note:visible").count(), 0);
    }
    await place.at("models");
  },

  async "Retry stands beside online models that could not be read"(place) {
    const { own, desk, errors } = place;
    await closeSystem(place);
    desk.noProvider = 1;
    await openSystem(place);
    await place.app.getByRole("heading", { name: "Accounts" }).waitFor();
    desk.app.notice({ home_opens: { system: "passkeys" } });
    await place.at("account");
    await chooses(place, "models");
    const words = own.locator('[data-field="ai-provider-state"]');
    await words.getByRole("button", { name: "Retry", exact: true }).click();
    await words.waitFor({ state: "hidden" });
    await own.locator("#ai-provider-add:not(:disabled)").waitFor({ state: "attached" });
    assert.equal(errors.splice(0).filter((text) => !/ai-provider|503/.test(text)).length, 0);
    await chooses(place, "account");
  },

  async "a task that is not saved does not go with one press on Close"(place) {
    const { page, windows, own, desk } = place;
    const words = own.getByText("The task of an agent is not saved yet. Close once more to close without it.");
    // The window with Home's page, and not the one of the app below it.
    const close = windows.filter({ has: page.locator('[data-frame="settings"]') }).locator("[data-action='close']");
    const task = own.locator("#agent-task");
    const opens = async () => {
      if (!await place.app.isVisible()) await openSystem(place);
      await place.app.getByRole("heading", { name: "Accounts" }).waitFor();
      desk.app.notice({ home_opens: { system: "passkeys" } });
      await place.at("account");
    };
    const writes = async (text) => {
      await opens();
      await chooses(place, "agents");
      await own.getByRole("button", { name: "Task and documents" }).click();
      await task.and(own.locator(":enabled")).fill(text);
      // A new window takes no press on Close in its first moment.
      await page.waitForTimeout(800);
    };
    await closeSystem(place);
    await writes("Write to Nora");
    await close.click();
    await words.waitFor();
    assert.equal(await task.inputValue(), "Write to Nora", "the window stays, and the text in it");
    assert.deepEqual([await close.getAttribute("aria-label"), await close.getAttribute("title")], ["Close", "Close"], "nothing else keeps it open");
    // What is written after the words was not meant by them.
    await task.pressSequentially(" today");
    await close.click();
    await page.waitForTimeout(400);
    assert.equal(await task.inputValue(), "Write to Nora today", "it is asked about anew");
    await close.click();
    await own.waitFor({ state: "detached" });
    assert.equal(desk.task, undefined, "nobody saved it");
    // A task that is saved needs no question.
    await closeSystem(place);
    await writes("Write to Ana");
    await own.getByRole("button", { name: "Save task" }).click();
    await soon("Home has the task", () => desk.task === "Write to Ana");
    await own.getByRole("button", { name: "Save task" }).and(own.locator(":enabled")).waitFor();
    await close.click();
    await own.waitFor({ state: "detached" });
    delete desk.task;
    await opens();
  },

  async "windows of System that are put away are seen again before their text goes"(place) {
    const { gui, windows, own, desk, phone } = place;
    if (phone) return;
    // Both windows are there from the step before.
    const task = own.locator("#agent-task");
    await chooses(place, "agents");
    await own.getByRole("button", { name: "Task and documents" }).click();
    await task.and(own.locator(":enabled")).fill("Write to Kim");
    const ofDock = async (name) => {
      await gui.locator('.taskbar-item[data-target="system"]:visible').first().click({ button: "right" });
      await gui.getByRole("menuitem", { name }).click();
    };
    await ofDock("Hide All Windows");
    await soon("both are put away", async () => await windows.filter({ visible: true }).count() === 0);
    await ofDock("Close All Windows");
    await own.getByText("The task of an agent is not saved yet. Close once more to close without it.").waitFor();
    await soon("the window is in front", async () => (await windows.filter({ has: gui.locator('[data-frame="settings"]') })
      .getAttribute("class")).includes("window-active"));
    assert.equal(await task.inputValue(), "Write to Kim");
    assert.equal(desk.task, undefined);
    await closeSystem(place);
  },

  async "a page whose code comes late leaves the keyboard where the person is"(place) {
    const { page, gui, app, own, desk, phone } = place;
    if (phone) return;
    let comes = () => {};
    desk.lateCode = new Promise((resolve) => { comes = resolve; });
    // The browser has the code of this page already, and forgets it with the page.
    await soon("the desktop kept that System is closed", () => !desk.session?.windows?.some(({ target }) => target === "system"));
    await page.waitForTimeout(500);
    await page.reload();
    await openSystem(place);
    await app.getByRole("heading", { name: "Accounts" }).waitFor();
    desk.app.notice({ home_opens: { system: "passkeys" } });
    await own.waitFor({ state: "attached" });
    await gui.locator('[data-id="bar.search"]').click();
    const field = gui.locator(".desk-panel input").first();
    await field.pressSequentially("not");
    comes();
    await own.locator(".settings-container").waitFor({ state: "attached" });
    await page.waitForTimeout(500);
    await page.keyboard.type("es");
    assert.equal(await field.inputValue(), "notes", "the person writes on in the search");
    await page.keyboard.press("Escape");
    delete desk.lateCode;
  },

  async "what ends to load late does not come in front of where the person went"(place) {
    const { page, gui, app, own, windows, desk, phone } = place;
    if (phone) return;
    await closeSystem(place);
    await openSystem(place);
    await app.getByRole("heading", { name: "Accounts" }).waitFor();
    let answers = () => {};
    desk.held = new Promise((resolve) => { answers = resolve; });
    desk.update = { configured: true, available: false, message: "", controller: { phase: "idle" } };
    desk.app.notice({ home_opens: { system: "update" } });
    await own.locator(".settings-container").waitFor();
    const windowOf = (kind) => windows.filter({ has: gui.locator(`[data-frame="${kind}"]`) });
    const inFront = async (kind) => (await windowOf(kind).getAttribute("class")).includes("window-active");
    await soon("Home's page is in front", () => inFront("settings"));
    // The page stands over the app until the person moves it down a little.
    const { x, y, width } = await windowOf("screen").boundingBox();
    // A new window takes no press in its first moment.
    await soon("the page stands lower", async () => {
      await page.mouse.move(x + 150, y + 14);
      await page.mouse.down();
      await page.mouse.move(x + 190, y + 74, { steps: 6 });
      await page.mouse.up();
      await page.waitForTimeout(300);
      return (await windowOf("settings").boundingBox()).y > y + 40;
    });
    await page.mouse.click(x + width / 2, y + 14);
    await soon("the app is in front", () => inFront("screen"));
    answers();
    const card = own.locator("#runtime-update");
    await card.waitFor();
    await page.waitForTimeout(700);
    assert.equal(await inFront("screen"), true, "Home's page came in front by itself");
    assert.equal(await own.evaluate((node) => node === document.activeElement || node.contains(document.activeElement)), false);
    // They come back, and go on at what they had asked for.
    const below = await windowOf("settings").boundingBox();
    await page.mouse.click(below.x + below.width / 2, below.y + below.height - 30);
    const holds = (part) => part.evaluate((node) => node.getRootNode().activeElement === node);
    await soon("the keyboard is at the update", () => holds(card));
    // It gets the keyboard once. They write in a field, look at the app and come back to where they wrote.
    const field = own.locator("#number-typed");
    // Its lower edge is the part of the page that the app does not cover.
    const press = async () => {
      await field.evaluate((node) => node.scrollIntoView({ block: "end" }));
      const { x, y, width, height } = await field.boundingBox();
      await page.mouse.click(x + width / 2, y + height / 2);
    };
    const toTheApp = async () => {
      await page.mouse.click(x + width / 2, y + 14);
      await soon("the app is in front again", () => inFront("screen"));
    };
    await press();
    await toTheApp();
    await page.mouse.click(below.x + below.width / 2, below.y + below.height - 30);
    await soon("Home's page is in front again", () => inFront("settings"));
    await page.waitForTimeout(300);
    assert.equal(await holds(card), false, "the update took the keyboard a second time");
    // They come back with the Tab key to something else, which keeps the keyboard.
    await toTheApp();
    await card.evaluate((node) => node.focus());
    assert.equal(await inFront("screen"), true, "the update came in front by itself");
    const search = own.locator("#settings-search");
    for (let presses = 0; presses < 40 && !await holds(search); presses += 1) await page.keyboard.press("Tab");
    await soon("the Tab key leads to Home's page", () => inFront("settings"));
    await page.waitForTimeout(300);
    assert.equal(await holds(search), true, "the update took the keyboard from where the person went");
    desk.update = null;
  },

  async "Start at one agent opens the page at that agent"(place) {
    const { app, desk, at, windows, phone } = place;
    if (phone) return;
    const agent = "agent:v2:0123456789abcdef0123456789abcdef";
    await closeSystem(place);
    await openSystem(place);
    await app.getByRole("heading", { name: "Accounts" }).waitFor();
    desk.app.notice({ home_opens: { system: "agents", agent } });
    await at("agents");
    const { view, settings, focus } = desk.launches.at(-1);
    assert.deepEqual({ view, settings, focus }, { view: "page", settings: "agents", focus: agent });
    await soon("each stands open once", async () => await windows.count() === 2 && await place.own.count() === 1);
  },

  async "it comes back once, also where an earlier Home kept two"(place) {
    const { page, windows, app, own, desk } = place;
    const kept = () => desk.session?.windows?.filter(({ target }) => target === "system") || [];
    const ofPage = () => kept().filter(({ query }) => query.view === "page");
    await soon("the desktop kept the page", () => ofPage().length === 1);
    desk.session.windows.unshift({ ...ofPage()[0], active: false });
    await page.reload();
    await own.locator(".settings-container").waitFor();
    await page.waitForTimeout(500);
    const apps = await app.count();
    assert.ok(apps <= 1, `the app of System stands open ${apps} times`);
    assert.deepEqual([await own.count(), await windows.count()], [1, 1 + apps]);
  },

  async "where the app does not start System is Home's own page"(place) {
    const { windows, own, app, desk } = place;
    if (place.phone) return;
    await closeSystem(place);
    desk.appStarts = false;
    await openSystem(place);
    await own.locator(".settings-container").waitFor();
    assert.equal(await windows.count(), 1);
    assert.equal(await app.count(), 0);
    await frontName(place, "This Home");
  },
};

async function searchFor(page, words, label = words, detail) {
  await page.locator('[data-id="bar.search"]').click();
  const field = page.locator('[data-id="search.text"]');
  await field.fill(words);
  const row = page.locator('[role="option"][aria-selected="true"]').filter({ hasText: label });
  await row.waitFor();
  if (detail) assert.equal(await row.locator(".desk-cell-detail").innerText(), detail);
  await field.press("Enter");
  await field.waitFor({ state: "detached" });
}

// Where no desktop opens, System still does: from the screen that says so, and from
// the address that its page had before.
const ALONE = {
  async "Move names This Home and Accounts"(go) {
    const place = await go("?settings=account", desk => { desk.directions = true; });
    await frontName(place, "This Home");
    await place.at("account");
    await place.own.locator("#move").getByText("Open This Home there, choose Accounts, and paste it under Move").waitFor();
  },
  async "a number offer names This Home and About"(go) {
    const place = await go("?settings=about&focus=number", desk => { desk.directions = true; });
    await frontName(place, "This Home");
    await place.at("about");
    await place.own.locator('[data-number="offered"]').filter({ hasText: /Alice.*This Home.*About/ }).waitFor();
    await place.own.locator('[data-number="whose"]').waitFor();
  },
  async "Search names the System window for Appearance"(go) {
    const place = await go("");
    await searchFor(place.page, "Light or dark", "Light or dark", "System · Appearance");
    await place.app.getByRole("heading", { name: "Appearance", exact: true }).waitFor();
    await frontName(place, "System");
    assert.equal(place.desk.launches.at(-1).settings, "personalization");
  },
  async "a second fallback points to the open page without offering a retry"(go) {
    const place = await go("?settings=account", desk => { desk.appStarts = false; });
    await place.at("account");
    await searchFor(place.page, "System");
    const note = place.windows.locator(".desk-note");
    await note.getByText("This page is shown in another window.", { exact: true }).waitFor();
    assert.equal(await note.locator("button").count(), 0);
    assert.equal(await place.own.count(), 1);
    await searchFor(place.page, "This Home");
    await frontName(place, "This Home");
    await place.at("account");
    assert.equal(place.desk.launches.length, 2);
  },
  async "Search opens each window beside the other and follows the language"(go) {
    const place = await go("");
    const { page, at, windows, desk, app } = place;
    const search = (words, label) => searchFor(page, words, label);
    await searchFor(page, "Updates", "Updates", "This Home · About");
    await at("about");
    await frontName(place, "This Home");
    assert.equal(desk.launches.at(-1).focus, "update");
    await search("System");
    await app.getByRole("heading", { name: "Accounts" }).waitFor();
    await frontName(place, "System");
    await search("This Home");
    await frontName(place, "This Home");
    await speaks(place, "de");
    await frontName(place, "Dieses Home");
    const close = page.locator('.window-active[aria-label="Dieses Home"] [data-action="close"]');
    await soon("the page closes", async () => {
      if (await windows.count() === 1) return true;
      if (await close.isVisible()) await close.click();
      return false;
    });
    await frontName(place, "System");
    await soon("Home announces the page that closed", async () => await page.locator(".desk-live").textContent() === "Dieses Home geschlossen");
    for (const words of ["Dieses Home", "System", "This Home", "Passkeys", "Wiederherstellungskit"]) {
      const name = words === "System" ? "System" : "Dieses Home";
      await search(words, words === "This Home" ? name : words);
      await frontName(place, name);
      if (words === "Passkeys") await at("account");
      if (words === "Wiederherstellungskit") await at("security");
      assert.equal(await windows.count(), 2);
    }
  },
  async "a link to Passkeys opens This Home"(go) {
    const place = await go("?settings=account");
    await place.at("account");
    await frontName(place, "This Home");
  },
  // A look from the page finds nothing in here: Home draws this page in a tree of its own.
  async "each place of This Home takes a finger, also on a phone held sideways and on a tablet"(go) {
    const place = await go("?settings=account");
    const { page, own, at, windows, phone } = place;
    await at("account");
    const inside = '[data-frame="settings"] > div';
    const small = (size, places = PLACES) => page.evaluate(smallTargets, { places, size, inside });
    const ofList = PLACES.split(",").map((one) => `.settings-sidebar ${one}`).join();
    if (!phone) return assert.deepEqual(await small(24), [], "a mouse");
    if (!await page.evaluate(() => matchMedia("(pointer: coarse)").matches)) {
      return console.log("not looked at: this engine does not take the finger of a test for one");
    }
    const panel = own.locator(".home-system"), list = own.locator(".settings-sidebar");
    const form = (what) => soon(`the form of ${what}`, async () => {
      if (await panel.getAttribute("data-el-form-factor") === (what === "a tablet" ? null : "phone")) return true;
      // A window that is narrow has the form of a phone on a tablet too.
      if (what === "a tablet") await windows.getByRole("button", { name: "Full screen", exact: true }).tap({ timeout: 1_000 }).then(() => page.waitForTimeout(400), () => {});
      return false;
    });
    const button = own.getByRole("button", { name: "Toggle settings sections" });
    for (const [what, width, height] of [["a phone", 390, 844], ["a phone held sideways", 844, 390], ["a tablet", 820, 1100]]) {
      await page.setViewportSize({ width, height });
      await form(what);
      for (const section of ["account", "security"]) {
        if (what !== "a tablet") {
          await list.waitFor({ state: "hidden" });
          await button.tap();
          await own.locator('.settings-sidebar[data-el-drawer-state="open"]').waitFor();
          assert.deepEqual(await small(44, ofList), [], `${what}, the list`);
        }
        await own.locator(`.settings-sidebar-item[data-settings="${section}"]`).tap();
        await at(section);
        if (what !== "a tablet") await list.waitFor({ state: "hidden" });
        assert.deepEqual(await small(44, `${PLACES},label.pc2-btn`), [], `${what}, ${section}`);
      }
      // The files of a renewal stand there only at their time. Each of them is measured, too.
      const files = await page.evaluate((holder) => {
        const root = document.querySelector(holder).shadowRoot;
        const away = [...root.querySelectorAll("#identity-key, #identity-key [hidden]")].filter((node) => node.hidden);
        for (const node of away) node.hidden = false;
        window.putAway = () => { for (const node of away) node.hidden = true; };
        return [...root.querySelectorAll('#identity-key input[type="file"]')].filter((node) => node.checkVisibility()).length;
      }, inside);
      assert.equal(files, 3, `${what}: the files of a renewal`);
      const found = await small(44, '#identity-key input[type="file"],#identity-key button');
      await page.evaluate(() => window.putAway());
      assert.deepEqual(found, [], `${what}, the files of a renewal`);
      assert.deepEqual(await page.evaluate((holder) => [...document.querySelector(holder).shadowRoot.querySelectorAll(".pc2-input, .settings-search, textarea")]
        .filter((field) => parseFloat(getComputedStyle(field).fontSize) < 16).map((field) => field.id || field.className), inside), [], `${what}: a field that enlarges the page`);
    }
    // Turned over with the list open, the list stays.
    await page.setViewportSize({ width: 844, height: 390 });
    await form("a phone held sideways");
    await button.tap();
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(300);
    await own.locator('.settings-sidebar[data-el-drawer-state="open"]').waitFor();
  },
  // The page of Home and the desktop know only the tree in which the field stands.
  async "the keyboard of a phone leaves a field of This Home in sight, upright and sideways"(go) {
    const { page, own, at, windows, phone } = await go("?settings=security");
    if (!phone) return;
    await at("security");
    const field = own.locator("#recovery-password"), panel = own.locator(".settings-content-container");
    const box = (one) => one.evaluate((node) => { const { top, bottom } = node.getBoundingClientRect(); return { top, bottom }; });
    // At this width every engine takes a screen that lies on its side for a phone.
    // Upright it is as high as a phone leaves to the page between its own bars: the keyboard comes over the field.
    for (const [width, height, keyboard] of [[390, 664, 336], [640, 390, 200]]) {
      const what = `${width} x ${height}`, free = height - keyboard;
      await page.setViewportSize({ width, height });
      await soon(`the window fills ${what}`, async () => (await box(windows)).bottom > free && (await box(windows)).bottom <= height);
      const before = await box(windows);
      await field.focus();
      await field.evaluate((node) => node.scrollIntoView({ block: "end" }));
      assert.ok((await box(field)).bottom > free, `${what}: the field stands where the keyboard comes`);
      await glassKeyboard(page, keyboard);
      await soon(`${what}: the window ends above the keyboard`, async () => (await box(windows)).bottom <= free + 0.5);
      const [at, place] = [await box(field), await box(panel)];
      assert.ok(at.top >= place.top - 0.5 && at.bottom <= Math.min(place.bottom, free) + 0.5, `${what}: the field at ${JSON.stringify(at)}, its page at ${JSON.stringify(place)}, the keyboard from ${free}`);
      await glassKeyboard(page, 0);
      await soon(`${what}: the window is as before`, async () => (await box(windows)).bottom === before.bottom);
    }
  },
  async "a link to Recovery Kit opens This Home"(go) {
    const place = await go("?settings=security");
    await place.at("security");
    await frontName(place, "This Home");
  },
  async "System opens where the desktop does not"(go) {
    const { page, desk, errors } = await go("", (desk) => { desk.deskStarts = false; });
    const system = page.locator("#shell-host-recovery-system");
    await system.click();
    const place = page.locator("#home-settings");
    const at = (section) => place.locator(`.settings-content.active[data-settings="${section}"]`).waitFor();
    await at("account");
    assert.equal(await place.locator("#home-settings-title").textContent(), "This Home");
    await place.getByText("This Home is opening…").waitFor({ state: "detached" });
    assert.equal(desk.launches.at(-1).view, "page");
    const { width, height } = page.viewportSize();
    const box = await place.locator(".settings-container").boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= width && box.y + box.height <= height && box.height > height * 0.8, JSON.stringify(box));
    // One step back at a time: the list of sections on a phone, then the page.
    if (width < 600) {
      await place.getByRole("button", { name: "Toggle settings sections" }).click();
      await place.locator('.settings-sidebar[data-el-drawer-state="open"]').waitFor();
      await page.keyboard.press("Escape");
      await place.locator('.settings-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached" });
    }
    await page.keyboard.press("Escape");
    await place.waitFor({ state: "hidden" });
    await soon("the keyboard is back at the button", () => system.evaluate((node) => document.activeElement === node));
    await system.click();
    await at("account");
    await page.getByRole("button", { name: "Close", exact: true }).click();
    await place.waitFor({ state: "hidden" });
    assert.equal(await place.locator("*").count(), 0, "nothing of it is left");
    assert.deepEqual(errors.splice(0).filter((text) => !/did not start|the_view|Not in this test/.test(text)), []);
  },
  async "a file of System that did not come once comes with a new load of Home"(go) {
    const { page, windows, errors } = await go("?settings=storage", (desk) => { desk.noFile = "/settings/storage-section.js"; setTimeout(() => { delete desk.noFile; }, 6_000); });
    const own = windows.locator('[data-frame="settings"]');
    await own.getByText("This Home did not open. Try again.").waitFor({ timeout: 30_000 });
    await page.waitForTimeout(6_000);
    await own.getByRole("button", { name: "Try again", exact: true }).click();
    // An engine that looks for the file again has the page now. In the other one only a new load of Home brings it.
    const reload = own.getByRole("button", { name: "Reload", exact: true });
    const stands = own.locator('.settings-content.active[data-settings="storage"]');
    await reload.or(stands).first().waitFor({ timeout: 30_000 });
    if (await reload.isVisible()) {
      await Promise.all([page.waitForEvent("load"), reload.click()]);
      await stands.waitFor({ timeout: 30_000 });
    }
    errors.splice(0);
  },

  async "its former address opens it there too"(go) {
    const { page, errors } = await go("?settings=about&focus=licences&home_token=secret", (desk) => { desk.deskStarts = false; });
    await page.locator('#home-settings .settings-content.active[data-settings="about"]').waitFor();
    // The button of the app leads here, and the licences stand open.
    await page.locator("#home-settings #notices[open] select").waitFor();
    assert.equal(new URL(page.url()).search, "");
    assert.deepEqual(errors.splice(0).filter((text) => !/did not start|the_view|Not in this test/.test(text)), []);
  },
  async "and in a window of the desktop where there is one"(go) {
    const place = await go("?settings=about&focus=update");
    const { page, own } = place;
    await frontName(place, "This Home");
    await own.locator('.settings-content.active[data-settings="about"]').waitFor();
    assert.equal(await page.locator("#home-settings").isVisible(), false);
    assert.equal(new URL(page.url()).search, "");
  },
};

const playwright = await importProductSmokePlaywright();
const current = { runs: {} };
let desk = createDesk(current);
const { server, origin, current: served } = await serve((asked) => desk.answer(asked));
Object.defineProperty(served, "runs", { get: () => current.runs });
const shots = process.env.APP_SCREEN_SHOTS;
let failed = 0;
try {
  for (const name of (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",")) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true })
      .catch((error) => { console.log(`not ok ${name}: it does not start here: ${error.message.split("\n")[0]}`); });
    if (!engine) {
      failed += 1;
      continue;
    }
    for (const [where, size] of [
      ["desk", { viewport: { width: 1280, height: 860 } }],
      ["phone", { viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}) }],
    ]) {
      desk = createDesk(current);
      const place = await onTheDesk(engine, { current, origin, desk }, size);
      let at = 0;
      for (const [what, run] of Object.entries(STEPS)) {
        at += 1;
        // The content of a window fades in.
        const photograph = async (end) => { if (shots) await place.page.waitForTimeout(500).then(() => place.page.screenshot({ path: join(shots, `${name}-${where}-system-${at}${end}.png`) })); };
        try {
          await run(place);
          assert.deepEqual(place.errors.splice(0), []);
          console.log(`ok ${name} ${where}: ${what}`);
          await photograph("");
        } catch (error) {
          failed += 1;
          console.log(`not ok ${name} ${where}: ${what}\n${error.stack}\n${place.errors.splice(0).join("\n")}`);
          await photograph("-failed");
          // Each step goes on from the one before.
          break;
        }
      }
      await place.context.close();
      desk.view.end();
      for (const [what, run] of Object.entries(ALONE)) {
        let seen;
        try {
          await run(async (asks, set = () => {}) => {
            desk = createDesk(current);
            set(desk);
            return (seen = await onTheDesk(engine, { current, origin, desk }, size, asks));
          });
          assert.deepEqual(seen.errors.splice(0), []);
          console.log(`ok ${name} ${where}: ${what}`);
        } catch (error) {
          failed += 1;
          console.log(`not ok ${name} ${where}: ${what}\n${error.stack}\n${seen?.errors.splice(0).join("\n")}`);
        }
        if (shots) await seen?.page.screenshot({ path: join(shots, `${name}-${where}-alone-${Object.keys(ALONE).indexOf(what)}.png`) }).catch(() => {});
        await seen?.context.close();
        desk.view.end();
      }
    }
    await engine.close();
  }
} finally {
  server.closeAllConnections();
  server.close();
}
console.log(failed === 0 ? "system-app-desk-smoke: PASS" : `system-app-desk-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
