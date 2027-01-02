// An app with the larger screen in the real desktop: its windows, its name and
// its number in the dock, other apps, links, a new launch, and what stays when
// the page of Home is loaded again. Home's API is a small one of this file.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { openInstalledApp, questionField, reopenInstalledAssistant, resizeInstalledHome, returnInstalledHome } from "./ci-installed-home-navigation.mjs";
import { closeWindows, pressIcon } from "./lib/home-place.mjs";
import { button, createHome, element, field, serve, soon, words } from "./lib/app-screen-fixture.mjs";
import { createDeskView } from "./lib/home-desk-view.mjs";
import { tabOfHome } from "./lib/tab-of-home.mjs";
import { tabRules, createOpenings } from "./lib/tab-opening.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const HOME = fileURLToPath(new URL("../capsules/home/browser/", import.meta.url));
const CREATOR = fileURLToPath(new URL("../capsules/creator/browser/", import.meta.url));
const TYPES = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp",
  ".woff2": "font/woff2", ".webmanifest": "application/manifest+json",
};
const PERSON = "did:elastos:fixture-screen";
// People was a page of its own before: an app may become one with a screen.
const APPS = { kit: "Kit", people: "People", inbox: "Inbox", creator: "Creator" };
// Pages of Home, as each app was before it had the larger screen.
const PAGES = { "chat-room": "Chat" };
// These have a browser tab of their own.
const TABS = { creator: "Creator", "elacity-player": "Player" };
// An app without an icon in Home, as Archive is.
const UNLISTED = { "archive-manager": "Archive Manager" };
// Content that opens in the screen of another app: a game in its viewer.
const CONTENT = { city: { title: "City", viewer: "player" } };
const screen = (title, more = []) => [
  element("title", "text", { role: { heading: 1 }, spans: words(title) }),
  element("go", "button", button("Go")),
  element("name", "field", field("Name")),
  ...more,
];

/** What Home's own API answers here, and what it was asked. */
function createDesk(current, apps = APPS) {
  const desk = { launches: [], steps: [], questions: [], openings: createOpenings(), session: null, keeps: null, token: 1, asked: new Set(), appOf: {},
    view: createDeskView() };
  const target = ([id, title]) => ({
    target: id, title, description: title, attach_kind: Object.hasOwn(TABS, id) ? "iframe" : "screen", role: "app", target_kind: "app", icon: [],
    route: Object.hasOwn(TABS, id) ? `/apps/${id}/` : "",
    ...(Object.hasOwn(TABS, id) && { destination: "tab" }),
    window_policy: ["wallet", "browser", "creator", "system"].includes(id) ? "single" : "multiple",
  });
  const content = ([id, { title, viewer }]) => ({
    ...target([id, title]), role: "content", target_kind: "object",
    viewer, viewer_title: "Player",
  });
  const summary = () => ({
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: {
      device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
    },
    authority: {
      signed_in: true, principal_id: PERSON, session_id: "s", proof_binding_id: "p", wallet_connected: false,
    },
    browser_state: {
      schema: "elastos.home.browser-state/v1", principal_id: PERSON, localhost_root: "localhost://fixture",
      // Its owner has answered the first question, so nothing lies over the desktop.
      layout: desk.layout || { firstWishDue: false }, recent_targets: [],
      session: desk.keeps || desk.session || { browser_context_id: null, root_shell: "home-gui", windows: [] },
    },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{
      name: "home-desk", title: "Desktop", description: "", route: "", role: "shell",
      trust_state: "trusted", launchable: true,
    }] },
    appearance: {
      schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff",
      dock_auto_hide: false, sounds: false, focus_mode: false, background_image_url: null,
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
    targets: [...Object.entries(apps).map(target), ...Object.entries(apps === APPS ? PAGES : {}).map(([id, title]) =>
      ({ ...target([id, title]), attach_kind: "iframe", route: `/apps/${id}/` })),
    ...Object.entries(apps === APPS ? CONTENT : {}).map(content)],
  });
  const launch = ({ target: app, query = {} }) => {
    if (app === "home-desk") {
      desk.view.start();
      return { target: app, title: "Desktop", attach_kind: "component", role: "shell", launch_status: "launched",
        capsule_id: app, route: "" };
    }
    desk.launches.push({ app, query });
    if (Object.hasOwn(TABS, app)) {
      const { opening } = desk.openings.open(app, query);
      return { target: app, title: TABS[app], attach_kind: "tab", destination: "tab", opening, launch_status: "launched",
        capsule_id: app, expires_at: Date.now() / 1000 + 3600, route: "" };
    }
    const page = PAGES[app] || (app === "wallet-walletconnect" && "WalletConnect");
    if (page) {
      const from = `?home_origin=${encodeURIComponent(query.home_origin)}`;
      return { target: app, title: page, attach_kind: "iframe", launch_status: "launched", capsule_id: app,
        expires_at: Date.now() / 1000 + 3600, route: `/apps/${app}/${from}#home_token=t${desk.token += 1}` };
    }
    const title = apps[app] || CONTENT[app]?.title || UNLISTED[app];
    if (!title) return { target: app, attach_kind: "screen", launch_status: "failed", launch_detail: "Not in this test.", route: "" };
    // Home goes on with a run only when the window names it, as one that comes
    // back or as the one that is open. Any other launch begins a new one. An app
    // with one window has one run, as in Home itself.
    const live = ["wallet", "system"].includes(app) && Object.keys(current.runs).findLast((run) =>
      desk.appOf[run] === app && !current.runs[run].stopped && !current.runs[run].said.includes("window_closed"));
    const known = [query.run, query.open_run, live].find((run) => current.runs[run]);
    const goesOn = current.runs[known];
    const run = goesOn ? known : `run-${desk.launches.length}`;
    if (app === "browser") desk.browserRun = run;
    const token = `t${desk.token += 1}`;
    if (!goesOn) {
      current.runs[run] = createHome();
      desk.appOf[run] = app;
      current.runs[run].tokens.clear();
      const asks = app === "assistant" ? [element("question", "field", field("Your question"))] : [];
      current.runs[run].present(screen(`${title} is here`, asks));
    }
    current.runs[run].tokens.add(token);
    return { target: app, title, attach_kind: "screen", launch_status: "launched", capsule_id: run,
      expires_at: Date.now() / 1000 + 3600, route: "", app: CONTENT[app]?.viewer || app, run, window: 0, app_token: token };
  };
  desk.answer = async ({ request, response, url, send, bodyOf }) => {
    const path = url.pathname;
    const ofAScreen = /^\/api\/apps\/[a-z-]+\/screen\//.test(path);
    if (ofAScreen) desk.asked.add(path.split("/")[3]);
    const body = async () => JSON.parse((await bodyOf(request)).toString() || "null");
    // As in a real Home: the launch of an app counts only from a page without an
    // address, and for its screen from Home's own page too.
    const from = request.headers.origin ?? (request.headers["sec-fetch-site"] === "same-origin" ? origin : "null");
    if (ofAScreen && from !== origin) send(403, { error: "This is not a page of the app." });
    else if (path === "/api/apps/home/window-closed") {
      const { app, app_token: token, run, window } = await body();
      const closed = current.runs[run];
      const its = app && closed?.tokens.has(token) && request.headers["x-elastos-home-token"] === "home";
      if (!its) send(403, { error: "This app is not open here." });
      else if (closed.stopped) send(410, { why: "stopped" });
      else send(200, [closed.hear({ did: { window, what: "window_closed" } })]);
    } else if (path.startsWith("/apps/home/")) {
      const file = join(HOME, normalize(path.slice("/apps/home/".length) || "index.html"));
      if (!file.startsWith(HOME) || !existsSync(file)) send(404, "");
      else send(200, await readFile(file), TYPES[extname(file)] || "application/octet-stream");
    } else if (path.startsWith("/apps/creator/")) {
      const file = join(CREATOR, normalize(path.slice("/apps/creator/".length) || "index.html"));
      if (!file.startsWith(CREATOR) || !existsSync(file)) return false;
      if (extname(file) === ".html") response.setHeader("content-security-policy", tabRules("creator", `http://${request.headers.host}`));
      send(200, await readFile(file), TYPES[extname(file)] || "application/octet-stream");
    } else if (path === "/api/apps/home/tab") {
      const token = request.headers["x-elastos-home-token"];
      send(...(token === "home" ? desk.openings.home(await body()) : desk.openings.tab(await body(), token)));
    } else if (Object.hasOwn(PAGES, path.split("/")[2]) && path === `/apps/${path.split("/")[2]}/`) {
      const title = PAGES[path.split("/")[2]];
      send(200, `<!doctype html><title>${title}</title><h1>${title}</h1>`, TYPES[".html"]);
    } else if (path === "/api/apps/home/desk" && desk.view) {
      const { status, headers = {}, body: scene = "" } = await desk.view.answer(request.method, url,
        async () => (await bodyOf(request)).toString());
      response.writeHead(status, headers).end(scene);
    } else if (path === "/api/auth/passkeys") send(200, { passkeys: [] });
    else if (path === "/api/auth/sessions/refresh") {
      // The same person as in the summary, so a session that is renewed ends nothing.
      send(200, { home_token: "home", principal_id: PERSON, session_id: "s", proof_binding_id: "p" });
    }
    else if (path === "/api/auth/passkey-step-up/begin") {
      desk.steps.push(await body());
      send(403, { error: "This test has no passkey." });
    } else if (path.startsWith("/api/apps/home/wallet-question")) {
      const asked = await body();
      desk.questions.push([path.split("/wallet-question")[1], asked, request.headers["x-elastos-home-token"]]);
      if (path.endsWith("/answer")) send(200, {});
      else send(200, { title: "Send this payment?", yes: "Sign and send", danger: false, app_token: "t",
        parts: [{ facts: [{ label: "Amount", value: "0.5 ELA" }] }], passkey: { operation: "wallet.send", request: {} } });
    } else if (path === "/api/apps/home/summary") send(200, summary());
    else if (path === "/api/apps/home/runtime/ensure") send(200, { ready: true });
    else if (path === "/api/apps/home/events") send(200, { schema: "elastos.home.events/v1", events: [], cursor: "" });
    else if (path === "/api/apps/home/events/stream") {
      response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      response.write(": open\n\n");
    } else if (path === "/api/apps/home/launch") {
      const asked = await body();
      if (["wallet", "city"].includes(asked.target)) await desk.holds;
      if (desk.refuses) send(503, { error: "Not now." });
      else send(200, launch(asked));
    } else if (path === "/api/apps/home/state") {
      const state = await body();
      if (state.session) Object.assign(desk, { session: state.session, keeps: null });
      if (state.layout) desk.layout = state.layout;
      send(200, { saved: true });
    } else if (path === "/api/apps/home/external-link") {
      const { url: address } = await body();
      send(200, { schema: "elastos.home.external-link.result/v1", app_id: "kit", app_title: "Kit", url: address });
    } else return false;
    return true;
  };
  return desk;
}

async function onTheDesk(engine, { current, origin, desk }, size = { viewport: { width: 1280, height: 860 } }) {
  current.runs = {};
  const context = await engine.newContext({ ...size, reducedMotion: "reduce" });
  context.setDefaultTimeout(8_000);
  const page = await context.newPage();
  const errors = [];
  const say = (message) => errors.push(message);
  page.on("pageerror", (error) => say(String(error.stack || error)));
  page.on("console", (message) => {
    if (message.type() === "error" && !/Failed to load resource/.test(message.text())) say(message.text());
  });
  const gui = page;
  page.on("response", (response) => { if (response.status() >= 400 && !response.url().endsWith("/waiting")) say(`${response.status()} ${response.url()}`); });
  const windowsOf = (app) => gui.locator(`.window[data-target="${app}"]`);
  // An app that Home draws has no frame there.
  const inWindow = (window) => /chat-room/.test(String(window)) ? window.frameLocator("iframe") : window.locator("[data-frame]");
  const shown = gui.locator('aside.desk-rail[aria-label="Wallet"]:visible');
  const edge = { shown, app: shown.locator("[data-frame]"), opens: gui.locator('[data-id="bar.wallet"]') };
  const titleOf = (window) => window.locator(".window-head-title").textContent();
  await page.goto(`${origin}/apps/home/`);
  // The first desktop asks what the person would like to do first. They look around.
  const around = gui.locator("#setup-sheet-close");
  if (await around.waitFor({ timeout: 5_000 }).then(() => true, () => false)) await around.click();
  return { context, page, gui, edge, errors, windowsOf, inWindow, titleOf, desk, current };
}

// A press counts for five seconds, and to the browser each look of a test is one.
// What an app asks for after that opens nothing by itself.
const noPress = async (asks) => {
  await new Promise((resolve) => setTimeout(resolve, 5_500));
  asks();
  await new Promise((resolve) => setTimeout(resolve, 1_500));
};

const STEPS = {
  async "an app opens in a window of its own"({ gui, windowsOf, inWindow, current, desk }) {
    const icon = gui.locator('.taskbar-item[data-target="kit"]:visible');
    if (await icon.waitFor({ timeout: 3_000 }).then(() => true, () => false)) await icon.click();
    else {
      await gui.locator('#launcher-toggle, [data-id="dock.apps"]').click();
      await gui.locator('.launcher-card[data-target="kit"], [data-id="app.kit"]').first().click();
    }
    await inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Kit is here" }).waitFor();
    assert.equal(desk.launches.length, 1);
    current.kit = current.runs["run-1"];
    await soon("the app hears that somebody looks", () => current.kit.of("window_shown").length > 0);
  },

  async "the keys of Home work inside an app, and the app keeps its own"({ page, gui, windowsOf, inWindow, current }) {
    const app = inWindow(windowsOf("kit").first());
    const name = app.getByRole("textbox", { name: "Name" });
    const search = gui.locator('[data-id="search.text"]');
    const menus = gui.locator('.desk-panel[role="menu"]');
    await name.click();
    await page.keyboard.type("one");
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("two words");
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("Enter");
    await page.keyboard.type("n");
    assert.equal(await name.inputValue(), "two wordns", "letters, spaces and arrows are the app's");
    // Search opens out of the app, and what is typed at once is for Search.
    await page.keyboard.press("Control+Space");
    // A quick person needs this long from one key to the next.
    await page.waitForTimeout(60);
    await page.keyboard.type("kit", { delay: 60 });
    await search.waitFor();
    await soon("the words stand in Search", async () => await search.inputValue() === "kit");
    // The person left the field, so the app hears what stands there and keeps it.
    await soon("the app has it", () => current.kit.of("typed").some(([, text]) => text === "two wordns"));
    current.kit.change("name", { value: "two wordns" });
    await page.waitForTimeout(200);
    assert.equal(await name.inputValue(), "two wordns");
    await page.keyboard.press("Escape");
    await search.waitFor({ state: "detached" });
    await soon("the app has the keyboard", () => gui.locator("body").evaluate(() => Boolean(document.activeElement?.closest("iframe, [data-frame]"))));
    await page.keyboard.type("x");
    await soon("a letter goes to the very place in the app", async () => {
      const now = await name.inputValue();
      if (now !== "two wordnxs") throw new Error(now);
      return true;
    });
    await page.keyboard.press("F6");
    const place = () => gui.locator("body").evaluate(() => document.activeElement?.closest("[data-id]")?.dataset.id || "");
    await soon("F6 leads to the Dock", async () => (await place()).startsWith("dock."));
    // A press on an app is the app's: no menu of the desktop, and nothing moves.
    const before = await windowsOf("kit").first().boundingBox();
    // The event alone: in WebKit a real one opens a menu of the system, which takes every press after it.
    await app.getByRole("heading", { name: "Kit is here" }).dispatchEvent("contextmenu", { bubbles: true, cancelable: true, composed: true });
    await app.getByRole("heading", { name: "Kit is here" }).dblclick();
    await page.waitForTimeout(300);
    assert.equal(await menus.count(), 0);
    assert.deepEqual(await windowsOf("kit").first().boundingBox(), before);
    current.kit.change("name", { value: "" });
  },

  async "it names its window and counts on its icon"({ gui, windowsOf, titleOf, current }) {
    const named = (name) => async () => {
      const now = await titleOf(windowsOf("kit").first());
      if (now !== name) throw new Error(`it is called ${now}`);
      return true;
    };
    await soon("the name of the window", named("Kit window — Kit"));
    current.kit.name("Letters");
    await soon("another name", named("Letters — Kit"));
    // Home names a window that the app gives no name.
    current.kit.name("");
    await soon("the app's own name", named("Kit"));
    current.kit.name("Letters");
    await soon("the name again", named("Letters — Kit"));
    current.kit.count(3);
    const badge = gui.locator('.taskbar-item[data-target="kit"] .taskbar-notification-badge');
    await soon("three on the icon", async () => (await badge.textContent()) === "3");
    current.kit.count(0);
    await soon("no number", async () => await badge.count() === 0);
  },

  async "a second window shows the same run, and closes for the person"({ windowsOf, inWindow, titleOf, current, desk }) {
    current.kit.openWindow(1, "Second", screen("The other one"));
    await soon("two windows", async () => await windowsOf("kit").count() === 2);
    const second = windowsOf("kit").nth(1);
    await inWindow(second).getByRole("heading", { name: "The other one" }).waitFor();
    await soon("its name", async () => await titleOf(second) === "Second — Kit");
    await inWindow(second).getByRole("button", { name: "Go" }).click();
    await soon("a press there", () => current.kit.heard.some(([window, what]) => window === 1 && what.pressed === "go"));
    assert.equal(desk.launches.length, 1, "nothing was started for it");
    // A new window ignores its close button for a moment.
    await soon("it closes", async () => {
      await second.locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("kit").count() === 1;
    });
    await soon("the app hears it", () => current.kit.heard.some(([window, what]) => window === 1 && what === "window_closed"));
    current.kit.openWindow(2, "Third", screen("Another one"));
    await soon("a window more", async () => await windowsOf("kit").count() === 2);
    current.kit.closeWindow(2);
    await soon("the app closes it itself", async () => await windowsOf("kit").count() === 1);
  },

  async "with many windows open a press and news still go through"({ page, windowsOf, inWindow, current, desk }) {
    const more = [11, 12, 13, 14, 15, 16, 17];
    for (const number of more) {
      current.kit.openWindow(number, `Window ${number}`, screen(`Window ${number}`));
      await inWindow(windowsOf("kit").nth(number - 10)).getByRole("heading", { name: `Window ${number}` }).waitFor();
    }
    // A window that does not wait pauses before it asks for the same again.
    let hurried = 0;
    const asked = new Map();
    const count = (request) => {
      if (!request.url().includes("/screen/view?")) return;
      const query = new URL(request.url()).searchParams, after = query.get("after");
      const who = `${request.frame().url()} ${query.get("window")}`, before = asked.get(who);
      if (before?.after === after && Date.now() - before.at < 100) hurried += 1;
      asked.set(who, { after, at: Date.now() });
    };
    page.on("request", count);
    await inWindow(windowsOf("kit").last()).getByRole("button", { name: "Go" }).click();
    await soon("the press there", () => current.kit.heard.some(([window, what]) => window === 17 && what.pressed === "go"));
    // A browser has six connections to one address, and a look that waits holds
    // one of them. The window in use has one, and three of the others.
    const waiting = () => [...current.kit.waiting].map(({ front }) => front).sort();
    // In Home's own page one question waits for all of them.
    await soon("the window in use waits, and three others", () => String(waiting()) === "true");
    for (const [number, at] of [[11, 1], [15, 5]]) {
      current.kit.openWindow(number, `Window ${number}`, screen(`News for ${number}`));
      await inWindow(windowsOf("kit").nth(at)).getByRole("heading", { name: `News for ${number}` }).waitFor();
    }
    page.off("request", count);
    // The focus that moves ends a look that waits, and the next one follows at once.
    assert.ok(hurried < 10, `${hurried} looks without a pause`);
    for (const number of more) current.kit.closeWindow(number);
    await soon("they are closed", async () => await windowsOf("kit").count() === 1);
    assert.equal(desk.launches.length, 1);
  },

  async "another app opens with its start value"({ gui, windowsOf, inWindow, current, desk }) {
    current.kit.notice({ open_app: { app: "people", start: { file: "a" } } });
    await inWindow(windowsOf("people").first()).getByRole("heading", { name: "People is here" }).waitFor();
    const { app, query } = desk.launches.at(-1);
    assert.deepEqual([app, query.start], ["people", '{"file":"a"}']);
    // The buttons of its window stand above what it shows, and not over it.
    const [head, shown] = await Promise.all([".window-head", "[data-frame]"].map((part) =>
      windowsOf("people").first().locator(part).boundingBox()));
    assert.ok(head.y + head.height <= shown.y + 1 && head.width >= shown.width - 2,
      `the head ${JSON.stringify(head)} is not above ${JSON.stringify(shown)}`);
    const before = desk.launches.length;
    current.kit.notice({ open_app: { app: "home-gui", start: null } });
    current.kit.notice({ open_app: { app: "no-such-app", start: null } });
    const windows = gui.locator(".window");
    await soon("the person reads that it did not open", async () => await windows.count() === 3);
    assert.match(await windows.last().textContent(), /no-such-app/);
    const note = windows.filter({ hasText: "no-such-app" });
    await soon("that note closes", async () => {
      await note.locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windows.count() === 2;
    });
    assert.equal(desk.launches.length, before, "no shell and nothing unknown");
    await gui.locator('.taskbar-item[data-target="kit"]:visible').click();
  },

  async "an app that is open hears where to go, in the window that it has"({ gui, windowsOf, inWindow, current, desk }) {
    const before = desk.launches.length;
    const run = `run-${before}`;
    const people = current.runs[run];
    const window = windowsOf("people").first();
    const unsent = inWindow(window).getByRole("textbox", { name: "Name" });
    // The other app was the last one in front.
    await gui.locator('.taskbar-item[data-target="people"]:visible').click();
    await soon("People is in front", async () => /window-active/.test(await window.getAttribute("class")));
    await unsent.click();
    await unsent.fill("half a thought");
    people.openWindow(1, "Second", screen("The other one"));
    await soon("a window more", async () => await windowsOf("people").count() === 2);
    // Who goes to another window has written it: the app hears it and shows it.
    await soon("the app has it", () => people.of("typed").some(([, text]) => text === "half a thought"));
    people.change("name", { value: "half a thought" });
    for (const file of ["b", "c"]) current.kit.notice({ open_app: { app: "people", start: { file } } });
    await soon("Home is asked for each", () => desk.launches.length === before + 2);
    const starts = desk.launches.slice(before).map(({ app, query }) => [app, query.start, query.open_run]);
    assert.deepEqual(starts, [["people", '{"file":"b"}', run], ["people", '{"file":"c"}', run]]);
    await soon("its window is in front", async () => /window-active/.test(await window.getAttribute("class")));
    await inWindow(window).getByRole("button", { name: "Go" }).click();
    await soon("the same run goes on in it", () => people.of("pressed").length === 1);
    assert.equal(await unsent.inputValue(), "half a thought");
    assert.equal(await windowsOf("people").count(), 2);
    assert.equal(Object.keys(current.runs).length, 2, "no app was started a second time");
    people.closeWindow(1);
    await soon("only its own window is there", async () => await windowsOf("people").count() === 1);
    // The one in the dock brings it to the front, and starts nothing.
    await gui.locator('.taskbar-item[data-target="kit"]:visible').click();
    await gui.locator('.taskbar-item[data-target="people"]:visible').click();
    await soon("it is in front again", async () => /window-active/.test(await window.getAttribute("class")));
    assert.equal(desk.launches.length, before + 2);
    await gui.locator('.taskbar-item[data-target="kit"]:visible').click();
  },

  async "a link asks first, in Home's own sheet"({ page, windowsOf, inWindow, current }) {
    current.kit.present(screen("Kit is here", [
      element("more", "text", { role: "paragraph", spans: words("Read more", { link: "https://example.org/a" }) }),
    ]));
    await inWindow(windowsOf("kit").first()).getByRole("link", { name: "Read more" }).click();
    await soon("the sheet", async () => /example\.org/.test(await page.locator("#home-link-prompt").textContent()));
    await page.locator("#home-link-cancel").click();
  },

  async "after a question of Home the keyboard is where it was"({ page, gui, windowsOf, inWindow, current }) {
    // Safari's Tab goes to fields and not to buttons.
    current.kit.present([...screen("Kit is here", [
      element("more", "text", { role: "paragraph", spans: words("Read more", { link: "https://example.org/a" }) }),
    ]), element("last", "field", field("Last"))]);
    const app = inWindow(windowsOf("kit").first()), link = app.getByRole("link", { name: "Read more" }), name = app.getByRole("textbox", { name: "Name" });
    const sheet = page.locator("#home-link-prompt"), cancel = page.locator("#home-link-cancel");
    const at = () => page.evaluate(() => {
      let node = document.activeElement;
      while (node?.shadowRoot?.activeElement) node = node.shadowRoot.activeElement;
      return node?.closest?.("[data-id]")?.dataset.id || node?.id || node?.tagName;
    });
    const written = await name.inputValue();
    for (const answer of ["Cancel", "Escape", "yes"]) {
      // After a no Home leaves the person in peace for three seconds.
      await page.waitForTimeout(3_100);
      await link.focus();
      const before = await at();
      await page.keyboard.press("Enter");
      await sheet.waitFor();
      await soon("the question has the keyboard, on its no", async () => await at() === "home-link-cancel");
      // Tab stays in the question, so what is typed never reaches the app below.
      const buttons = await sheet.getByRole("button").count();
      for (let press = 1; press <= buttons; press += 1) {
        await page.keyboard.press("Tab");
        assert.equal(await sheet.evaluate((node) => node.contains(document.activeElement)), true, `Tab ${press} stays in the question`);
      }
      assert.equal(await at(), "home-link-cancel", "round again");
      await page.keyboard.type("bcd");
      if (answer === "yes") {
        // The link opens only once the question has stood for a moment.
        await page.waitForTimeout(700);
        const tab = page.context().waitForEvent("page");
        await sheet.getByRole("button").filter({ hasNotText: "Cancel" }).first().focus();
        await page.keyboard.press("Enter");
        await (await tab).close();
        await page.bringToFront();
      } else await page.keyboard.press(answer === "Cancel" ? "Enter" : "Escape");
      await sheet.waitFor({ state: "hidden" });
      await soon(`the link has it again after ${answer}`, async () => await at() === before);
      await page.keyboard.press("Tab");
      await soon("Tab goes on from there, not from the top of Home", async () => await at() === "last");
    }
    assert.equal(await name.inputValue(), written);
    current.kit.present(screen("Kit is here"));
    await gui.locator('.taskbar-item[data-target="kit"]:visible').waitFor();
  },

  async "a step with the passkey is Home's, for this app's question"({ windowsOf, inWindow, current, desk }) {
    current.kit.question({ number: 1, title: "Allow this?", text: "It asks.", yes: "Allow", danger: false,
      passkey: { operation: "inbox.approve", request: { action_id: "a" } } });
    const app = inWindow(windowsOf("kit").first());
    await app.getByRole("button", { name: "Allow with passkey" }).click();
    await soon("the step begins", () => desk.steps.length > 0);
    const [{ app_token: token, operation, request }] = desk.steps;
    assert.ok(current.kit.tokens.has(token));
    assert.deepEqual([operation, request], ["inbox.approve", { action_id: "a" }]);
    await soon("why it did not work", async () => /no passkey/.test(await app.locator("dialog .s-problem").textContent()));
    await app.getByRole("button", { name: "Cancel" }).click();
    await soon("the no", () => current.kit.answers.length === 1);
  },

  async "a further window goes on with the new launch, whichever comes first"({ page, windowsOf, inWindow, current, desk }) {
    current.kit.openWindow(4, "Beside", screen("Beside"));
    await soon("a window more", async () => await windowsOf("kit").count() === 2);
    const beside = inWindow(windowsOf("kit").nth(1));
    await beside.getByRole("textbox", { name: "Name" }).fill("half a na");
    // In Home's own page only the address of the look says which window it is for.
    const isBeside = (request) => request.url().includes("window=4");
    const frame = page.mainFrame();
    await beside.locator("body, .s-place").first().evaluate((place) => {
      const tree = place.shadowRoot || place;
      window.stood = 0;
      new MutationObserver(() => { window.stood += tree.querySelectorAll(".s-stand").length; })
        .observe(tree, { childList: true, subtree: true });
    });
    const goesOn = async (title, held, until) => {
      const hold = async (route) => {
        if (isBeside(route.request()) || held.includes("launch")) await until;
        await route.continue();
      };
      await page.route(held, hold);
      const before = desk.launches.length;
      current.kit.tokens.clear();
      current.kit.newer();
      await soon("a new launch", () => desk.launches.length === before + 1);
      current.kit.openWindow(4, "Beside", screen(title));
      await beside.getByRole("heading", { name: title }).waitFor();
      await page.unroute(held, hold);
      assert.equal(await beside.getByRole("textbox", { name: "Name" }).inputValue(), "half a na");
      assert.equal(await frame.evaluate(() => window.stood), 0, "nobody was asked to sign in");
    };
    // The launch waits until the further window was refused.
    await goesOn("It waited", "**/api/apps/home/launch", page.waitForResponse((answer) =>
      answer.status() === 401 && isBeside(answer.request())));
    // The further window is refused only after it has the new launch.
    await goesOn("It asks again", "**/screen/view?*",
      page.waitForResponse((answer) => answer.url().endsWith("/api/apps/home/launch")).then(() => page.waitForTimeout(300)));
    current.kit.closeWindow(4);
    await soon("it is closed", async () => await windowsOf("kit").count() === 1);
  },

  async "a question that comes when the pressed button has gone takes the first press"({ page, windowsOf, inWindow, current }) {
    const app = inWindow(windowsOf("kit").first());
    const go = app.getByRole("button", { name: "Go", exact: true });
    await go.click();
    // The app takes the press, so its button waits first, and then it is not needed any more.
    current.kit.change("go", { enabled: false });
    await soon("the button waits", () => go.isDisabled());
    await page.waitForTimeout(200);
    current.kit.present(screen("Kit is here").filter(({ id }) => id !== "go"));
    await go.waitFor({ state: "detached" });
    current.kit.question({ number: 11, title: "Go on?", text: "It asks.", yes: "Go on", danger: false, passkey: null });
    const question = app.getByRole("dialog", { name: "Go on?" });
    await question.waitFor();
    // Home gives the reader half a second.
    await page.waitForTimeout(900);
    await question.getByRole("button", { name: "Go on", exact: true }).click();
    await soon("one press was enough", () => current.kit.answers.some(({ question: said }) => said?.number === 11 && said.consent?.yes === true));
    await question.waitFor({ state: "detached" });
    current.kit.present(screen("Kit is here"));
    await go.waitFor();
  },

  async "who goes on with the keyboard keeps it, also when the pressed button has gone"({ page, gui, windowsOf, inWindow, current }) {
    const app = inWindow(windowsOf("kit").first());
    const go = app.getByRole("button", { name: "Go", exact: true });
    const nobody = () => page.evaluate(() => document.activeElement === document.body);
    const loses = async () => {
      await go.click();
      current.kit.change("go", { enabled: false });
      await soon("the button waits", () => go.isDisabled());
      await page.waitForTimeout(200);
      current.kit.present(screen("Kit is here").filter(({ id }) => id !== "go"));
      await go.waitFor({ state: "detached" });
      // Not every engine takes the keyboard from a button that goes.
      await page.evaluate(() => {
        let at = document.activeElement;
        while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
        at?.blur();
      });
      await soon("nothing has the keyboard", nobody);
    };
    const asks = async (number, title) => {
      current.kit.question({ number, title, text: "It asks.", yes: "Go on", danger: false, passkey: null });
      const question = app.getByRole("dialog", { name: title });
      await question.waitFor({ state: "attached" });
      return question;
    };
    const answered = (number) => () => current.kit.answers.some(({ question: said }) => said?.number === number);
    // Search is over the windows, and the person writes there.
    await loses();
    await page.keyboard.press("Control+Space");
    const search = gui.locator('[data-id="search.text"]');
    await search.waitFor();
    await page.keyboard.type("not", { delay: 40 });
    const question = await asks(12, "In the way?");
    await page.waitForTimeout(300);
    await page.keyboard.type("es", { delay: 40 });
    assert.equal(await search.inputValue(), "notes", "every letter went into Search");
    await page.keyboard.press("Escape");
    await search.waitFor({ state: "hidden" });
    await question.getByRole("button", { name: "Cancel" }).click();
    await soon("the no", answered(12));
    await question.waitFor({ state: "detached" });
    current.kit.present(screen("Kit is here"));

    // Home asks over all windows, as for a publisher. Nobody reads the window's question then.
    await loses();
    const home = (on) => page.evaluate((on) => { document.querySelector("#home-publisher-trust-prompt").hidden = !on; }, on);
    const under = await asks(13, "Under Home's?");
    await page.waitForTimeout(150);
    await home(true);
    await page.waitForTimeout(1200);
    const yes = under.getByRole("button", { name: "Go on", exact: true });
    const at = await yes.boundingBox();
    await home(false);
    // At once: a click of the test would wait until the button stands still.
    await page.mouse.click(at.x + at.width / 2, at.y + at.height / 2);
    await page.waitForTimeout(200);
    const early = current.kit.answers.find(({ question: said }) => said?.number === 13);
    assert.equal(early, undefined, "a press counts only after the person could read the question");
    await page.waitForTimeout(1400);
    await yes.click();
    await soon("the yes", answered(13));
    await under.waitFor({ state: "detached" });
    current.kit.present(screen("Kit is here"));
    await go.waitFor();
  },

  async "a box of Home that closes gives the window behind it back"({ page, windowsOf, inWindow, current }) {
    const app = inWindow(windowsOf("kit").first());
    const go = app.getByRole("button", { name: "Go", exact: true });
    // Home's own box beside the passkey (web-access-confirm.js), as Marketplace and Wallet get it.
    const box = page.locator("#home-web-access"), cancel = box.locator("#home-web-access-cancel");
    const opens = async () => {
      await page.evaluate(async () => {
        const { askWebAccess } = await import("/apps/home/web-access-confirm.js");
        void askWebAccess(document.querySelector("#home-web-access"), "marketplace", ["example.org"], () => new Promise(() => {})).catch(() => {});
      });
      await cancel.waitFor();
      // Home looks at what lies over the windows a moment later.
      await page.waitForTimeout(600);
    };
    const asks = async (number, title) => {
      current.kit.question({ number, title, text: "It asks.", yes: "Go on", danger: false, passkey: null });
      const question = app.getByRole("dialog", { name: title });
      await question.waitFor({ state: "attached" });
      return [question, question.getByRole("button", { name: "Go on", exact: true })];
    };
    // Nobody presses anything meanwhile: only that makes the window the one of the person again.
    const counts = (yes, why) => soon(why, () => yes.isEnabled(), 3_000);
    const says = async (number, question, yes) => {
      await yes.click();
      await soon("the yes", () => current.kit.answers.some(({ question: said }) => said?.number === number && said.consent?.yes === true));
      await question.waitFor({ state: "detached" });
    };

    await go.click();
    const [first, yes] = await asks(21, "Under a box?");
    await counts(yes, "the question was read");
    await opens();
    assert.equal(await yes.isDisabled(), true, "nobody reads a question under a box");
    // With the key nothing else on the page moves, as a button does under a mouse.
    await page.keyboard.press("Escape");
    await counts(yes, "it is read again after the box");
    await says(21, first, yes);

    // The button that the person pressed has gone, before the box and under it.
    for (const [number, early] of [[22, true], [23, false]]) {
      await go.click();
      const goes = async () => {
        current.kit.present(screen("Kit is here").filter(({ id }) => id !== "go"));
        await go.waitFor({ state: "detached" });
      };
      if (early) await goes();
      await opens();
      if (!early) await goes();
      await cancel.click();
      await box.waitFor({ state: "hidden" });
      const [question, yes] = await asks(number, `After it ${number}?`);
      await counts(yes, `a question after the box is read, ${early ? "the button went first" : "the button went under it"}`);
      await says(number, question, yes);
      current.kit.present(screen("Kit is here"));
      await go.waitFor();
    }

    // A box that is gone before Home has looked at what lies over the windows, and the button with it.
    // Home has two kinds of them. Safari can say for a while that a closed one still has the keyboard.
    for (const [number, kind, late] of [[24, "#home-web-access"], [25, "#home-publisher-trust-prompt"],
      [26, "#home-web-access", true], [27, "#home-publisher-trust-prompt", true]]) {
      await go.click();
      await page.waitForTimeout(600);
      await go.evaluate((button, [kind, late]) => {
        const box = document.querySelector(kind), shows = box.localName === "dialog";
        if (shows) box.showModal();
        else Object.assign(box, { hidden: false }).querySelector("button").focus();
        button.remove();
        setTimeout(() => {
          const held = box.querySelector("button");
          if (shows) box.close();
          else box.hidden = true;
          if (!late) return;
          Object.defineProperty(document, "activeElement", { configurable: true, get: () => held });
          setTimeout(() => { delete document.activeElement; }, 500);
        }, 30);
      }, [kind, late]);
      await page.locator(kind).waitFor({ state: "hidden" });
      const [question, read] = await asks(number, `After a moment ${number}?`);
      await counts(read, `a question after ${kind} of a moment is read${late ? ", also when the box keeps the keyboard" : ""}`);
      await says(number, question, read);
      current.kit.present(screen("Kit is here").filter(({ id }) => id !== "go"));
      await page.waitForTimeout(200);
      current.kit.present(screen("Kit is here"));
      await go.waitFor();
    }
  },

  async "Tab out of an app leads to the next window, and that comes in front"({ page, gui, windowsOf, inWindow, current }) {
    current.kit.openWindow(6, "Beside", screen("Beside"));
    await soon("a window more", async () => await windowsOf("kit").count() === 2);
    const first = windowsOf("kit").first();
    await inWindow(windowsOf("kit").nth(1)).getByRole("heading", { name: "Beside" }).waitFor();
    const last = inWindow(first).getByRole("textbox", { name: "Name" });
    const front = (window) => async () => /window-active/.test(await window.getAttribute("class"));
    const back = () => soon("the first is in front again", async () => {
      if (await front(first)()) return true;
      await page.keyboard.press("Control+Backquote");
      await page.waitForTimeout(250);
      return false;
    });
    await back();
    await last.focus();
    await page.waitForTimeout(300);
    assert.equal(await front(first)(), true);
    await page.keyboard.press("Tab");
    const next = await soon("the keyboard is in another window", () => page.evaluate(() => document.activeElement?.closest(".window")?.dataset.window || false));
    assert.notEqual(next, await first.getAttribute("data-window"));
    await soon("and that window is in front", front(gui.locator(`.window[data-window="${next}"]`)));
    current.kit.closeWindow(6);
    await soon("it is closed", async () => await windowsOf("kit").count() === 1);
    await back();
  },

  async "an app presses a key of Home only while it has the keyboard"({ page, gui, windowsOf, inWindow }) {
    const app = inWindow(windowsOf("kit").first());
    const search = gui.locator('[data-id="search.text"]');
    // As a page of an app says it, with a press of the person a moment ago.
    const says = () => windowsOf("kit").first().locator("[data-frame]").evaluate((frame) => {
      const event = new MessageEvent("message", { data: { type: "elastos:home-key", key: "search" }, origin: "null" });
      Object.defineProperty(event, "source", { value: frame.contentWindow });
      window.dispatchEvent(event);
    });
    await gui.locator('.taskbar-item[data-target="kit"]:visible').focus();
    await says();
    await page.waitForTimeout(500);
    assert.equal(await search.count(), 0, "the Dock has the keyboard");
    await app.getByRole("textbox", { name: "Name" }).click();
    // Nobody has pressed anything for a while: each look of a test counts as a press, so the page does it by itself.
    await windowsOf("kit").first().locator("[data-frame]").evaluate((frame) => {
      const event = new MessageEvent("message", { data: { type: "elastos:home-key", key: "search" }, origin: "null" });
      Object.defineProperty(event, "source", { value: frame.contentWindow });
      setTimeout(() => window.dispatchEvent(event), 6_000);
    });
    await new Promise((resolve) => setTimeout(resolve, 7_000));
    assert.equal(await search.count(), 0, "no key by itself");
    await app.getByRole("textbox", { name: "Name" }).click();
    // In a browser that does not say whether somebody pressed anything only a real key of this moment counts.
    await page.evaluate(() => Object.defineProperty(navigator, "userActivation", { value: undefined, configurable: true }));
    await says();
    await page.waitForTimeout(500);
    assert.equal(await search.count(), 0, "nobody pressed a key");
    await windowsOf("kit").first().locator("[data-frame]").evaluate((frame) => {
      frame.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, composed: true }));
    });
    await says();
    await page.waitForTimeout(500);
    assert.equal(await search.count(), 0, "a key that a program made up is none");
    await page.keyboard.press("Control+Space");
    await search.waitFor();
    await page.keyboard.press("Escape");
    await search.waitFor({ state: "detached" });
    // That key was real, and a moment later it is over. A press of the mouse is no key either.
    await page.waitForTimeout(1_100);
    await app.getByRole("textbox", { name: "Name" }).click();
    await says();
    await page.waitForTimeout(500);
    assert.equal(await search.count(), 0, "a key of before is none");
    await page.keyboard.press("Shift");
    await says();
    await search.waitFor();
    await page.keyboard.press("Escape");
    await search.waitFor({ state: "detached" });
    await page.evaluate(() => { delete navigator.userActivation; });
    await app.getByRole("textbox", { name: "Name" }).click();
    // The person is in another program, or in another tab.
    await page.evaluate(() => { document.hasFocus = () => false; });
    await says();
    await page.waitForTimeout(500);
    assert.equal(await search.count(), 0, "Home's page does not have the keyboard");
    await page.evaluate(() => { delete document.hasFocus; });
    await app.getByRole("textbox", { name: "Name" }).click();
    await says();
    await search.waitFor();
    await page.keyboard.press("Escape");
    await search.waitFor({ state: "detached" });
  },

  async "a question in another window waits while a person writes"({ gui, windowsOf, inWindow, current, page }) {
    current.kit.openWindow(5, "Notes", screen("Notes"));
    await soon("a window more", async () => await windowsOf("kit").count() === 2);
    const [first, notes] = [0, 1].map((at) => windowsOf("kit").nth(at));
    const name = inWindow(notes).getByRole("textbox", { name: "Name" });
    await name.click();
    await page.keyboard.type("dear ", { delay: 40 });
    current.kit.question({ number: 9, title: "Is this right?", text: "", yes: "Yes", danger: false });
    const line = gui.locator(".arrange-line");
    await soon("a word says who asks", async () => /asks$/.test(await line.textContent()));
    await page.keyboard.type("Bo", { delay: 40 });
    assert.equal(await name.inputValue(), "dear Bo", "no letter went anywhere else");
    assert.match(await notes.getAttribute("class"), /window-active/);
    // The person goes there, and the question has waited.
    await soon("that window is in front", async () => {
      await page.keyboard.press("Control+Backquote");
      await page.waitForTimeout(250);
      return /window-active/.test(await first.getAttribute("class"));
    });
    const question = inWindow(first).getByRole("dialog", { name: "Is this right?" });
    assert.equal(await question.isVisible(), true);
    current.kit.closeWindow(5);
    await question.getByRole("button", { name: "Cancel" }).click();
    await soon("the no", () => current.kit.answers.some(({ question: said }) => said?.number === 9));
    await soon("only its own window is there", async () => await windowsOf("kit").count() === 1);
  },

  async "a question of another window is answered there, and this one says so"({ windowsOf, inWindow, current }) {
    current.kit.question({ number: 33, title: "Allow this address?", text: "items.example", yes: "Allow", danger: false,
      elsewhere: true, passkey: { operation: "web-access.allow", request: { hosts: ["items.example"] } } });
    const window = inWindow(windowsOf("kit").first());
    await window.getByText("Home asks you this in another window: Allow this address?").waitFor();
    assert.equal(await window.getByRole("dialog", { name: "Allow this address?" }).count(), 0);
    Object.assign(current.kit, { questions: [], questionsSince: current.kit.revision + 1 });
    current.kit.newer();
    assert.equal(current.kit.answers.some(({ question }) => question?.number === 33), false);
  },

  async "no other app can bring up a question of the wallet"({ page, current, desk }) {
    const ignored = page.waitForEvent("console", (message) => message.text().includes("unauthorized wallet question"));
    current.kit.question({ number: 2, title: "Look in Home", text: "", yes: "Yes", danger: false,
      passkey: { wallet_question: "0123456789abcdef0123456789abcdef" } });
    await ignored;
    assert.deepEqual(desk.questions, []);
    assert.equal(await page.locator("dialog.home-question").count(), 0);
    Object.assign(current.kit, { questions: [], questionsSince: current.kit.revision + 1 });
    current.kit.newer();
  },

  async "Creator has a tab of its own for each file, and no window of it comes, also not from before"({ context, page, gui, windowsOf, inWindow, current, desk }) {
    const uri = (name) => `localhost://Users/me/Documents/${name}`;
    const start = (name) => ({ library_uri: uri(name), library_name: name, library_revision: "rev:1" });
    const list = (name) => current.kit.notice({ home_opens: { library: uri(name), viewer: "creator", name, media_type: "", start: start(name) } });
    const launches = () => desk.launches.filter(({ app }) => app === "creator").map(({ query }) => query);
    const link = page.locator("dialog.home-sheet a");
    const before = launches().length;
    const windows = await gui.locator(".window").count();
    const stands = async (name) => {
      const tab = await tabOfHome(page, () => list(name), 8_000);
      await tab.locator("#drop-title").getByText(name, { exact: true }).waitFor({ state: "attached" });
      assert.match(tab.url(), /\/apps\/creator\/(#opening=[\w-]+)?$/, "the address holds no file");
      await page.locator("dialog.home-sheet").waitFor({ state: "detached" });
      return tab;
    };
    const first = await stands("report.pdf");
    const second = await stands("film.mp4");
    assert.equal(await first.locator("#drop-title").textContent(), "report.pdf", "each tab keeps its file");
    assert.deepEqual(launches().slice(before), [start("report.pdf"), start("film.mp4")]);
    // A press on its name opens it at once, and empty.
    const opens = context.waitForEvent("page");
    await gui.locator('#launcher-toggle, [data-id="dock.apps"]').click();
    await gui.locator('.launcher-card[data-target="creator"], [data-id="app.creator"]').first().click();
    const empty = await opens;
    await soon("Creator is there", () => [...desk.openings.rows.values()].at(-1).status === "ready");
    assert.deepEqual([...desk.openings.rows.values()].at(-1).start, {});
    await empty.close();
    // The person thinks again.
    await noPress(() => list("never.pdf"));
    await link.waitFor();
    await page.locator("dialog.home-sheet").getByRole("button", { name: "Cancel" }).click();
    await page.locator("dialog.home-sheet").waitFor({ state: "detached" });
    assert.equal([...desk.openings.rows.values()].at(-1).status, "ended");
    assert.deepEqual([await windowsOf("creator").count(), await gui.locator(".window").count()], [0, windows]);
    assert.ok(!desk.session?.windows.some(({ target }) => target === "creator"), "no window is kept");

    // An older Home kept a window of it. It does not come back, and no tab opens by itself.
    const count = launches().length;
    const kept = structuredClone(desk.session);
    kept.windows.push({ ...kept.windows[0], target: "creator", title: "Creator", query: start("old.pdf") });
    desk.keeps = kept;
    await page.reload();
    await inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Kit is here" }).waitFor();
    assert.deepEqual([await windowsOf("creator").count(), launches().length], [0, count]);
    assert.equal(await page.locator("dialog.home-sheet").count(), 0);
    await Promise.all([first.close(), second.close()]);
  },

  async "an app without an icon has its name beside the name of its window"({ windowsOf, inWindow, titleOf, current, desk }) {
    const uri = "localhost://Users/me/Documents/both.zip";
    current.kit.notice({ home_opens: { library: uri, viewer: "archive-manager", name: "both.zip", media_type: "", start: null } });
    const window = windowsOf("archive-manager").first();
    await inWindow(window).getByRole("heading", { name: "Archive Manager is here" }).waitFor();
    const run = `run-${desk.launches.length}`;
    current.runs[run].name("both.zip");
    await soon("both names", async () => await titleOf(window) === "both.zip — Archive Manager");
    await soon("it closes", async () => {
      await window.locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("archive-manager").count() === 0;
    });
    await soon("Archive hears it", () => current.runs[run].said.includes("window_closed"));
    // The next steps count the runs that were there before.
    delete current.runs[run];
    await inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Kit is here" }).waitFor();
  },

  async "a launch that ended is given anew, and the text stays"({ windowsOf, inWindow, current, desk }) {
    const app = inWindow(windowsOf("kit").first());
    await app.getByRole("textbox", { name: "Name" }).fill("half a na");
    const before = desk.launches.length;
    current.kit.tokens.clear();
    current.kit.newer();
    await soon("a new launch", () => desk.launches.length === before + 1);
    const { app: target, query } = desk.launches.at(-1);
    assert.deepEqual([target, query.run], ["kit", "run-1"]);
    current.kit.present(screen("Still here"));
    await app.getByRole("heading", { name: "Still here" }).waitFor();
    assert.equal(await app.getByRole("textbox", { name: "Name" }).inputValue(), "half a na");
    const people = current.runs[desk.session.windows.find(({ target }) => target === "people").query.run];
    people.tokens.clear();
    people.newer();
    await soon("the same for an app that was a page", () => desk.launches.length === before + 2);
    people.present(screen("People goes on"));
    await inWindow(windowsOf("people").first()).getByRole("heading", { name: "People goes on" }).waitFor();
    assert.equal(await windowsOf("people").count(), 1);
    current.kit.openWindow(3, "Later", screen("Later"));
    await soon("the desktop knows the new launch", async () => await windowsOf("kit").count() === 2);
  },

  async "every window goes on when the launch ends, and one new launch is enough"({ page, windowsOf, inWindow, current, desk }) {
    current.kit.newer();
    const [first, later] = [0, 1].map((at) => inWindow(windowsOf("kit").nth(at)));
    await later.getByRole("heading", { name: "Later" }).waitFor();
    // One question for both of them ends, twice.
    for (const time of [1, 2]) {
      const before = desk.launches.length;
      await soon("one look for both", () => current.kit.waiting.size === 1);
      current.kit.tokens.clear();
      current.kit.newer();
      await soon("a new launch", () => desk.launches.length === before + 1);
      current.kit.present(screen(`First ${time}`));
      current.kit.openWindow(3, "Later", screen(`Later ${time}`));
      await first.getByRole("heading", { name: `First ${time}` }).waitFor();
      await later.getByRole("heading", { name: `Later ${time}` }).waitFor();
      await later.getByRole("button", { name: "Go" }).click();
      const presses = () => current.kit.heard.filter(([window, what]) => window === 3 && what.pressed === "go");
      await soon("a press there", () => presses().length === time);
      for (const window of [first, later]) assert.equal(await window.locator(".s-stand").count(), 0);
      assert.equal(desk.launches.length, before + 1);
    }
    current.kit.present(screen("Still here"));
  },

  async "a window that waits for the sign-in goes on by itself"({ page, windowsOf, inWindow, current, desk }) {
    const [first, later] = [0, 1].map((at) => inWindow(windowsOf("kit").nth(at)));
    desk.refuses = true;
    current.kit.tokens.clear();
    current.kit.newer();
    await first.getByText("Sign in to Home to go on.").waitFor();
    desk.refuses = false;
    // The other window stands in front of this one.
    await first.getByRole("button", { name: "Try again" }).press("Enter");
    current.kit.openWindow(3, "Later", screen("Later goes on"));
    await later.getByRole("heading", { name: "Later goes on" }).waitFor();
    assert.equal(await first.locator(".s-stand").count(), 0);
    // Both windows go on at that moment, and the person is in the one where they pressed.
    await page.waitForTimeout(400);
    assert.match(await windowsOf("kit").first().getAttribute("class"), /window-active/);
  },

  async "what the app copies is asked for in front of its other windows, and nobody says it is done"({ page, windowsOf, inWindow, current }) {
    const first = windowsOf("kit").first();
    const frame = page.mainFrame();
    // A browser that copies only in a press.
    await frame.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", { value: undefined });
      document.execCommand = () => false;
    });
    await soon("both windows look", () => current.kit.waiting.size === 1);
    current.kit.notice({ copy: "elastos://cid1" });
    const box = inWindow(first).getByRole("dialog", { name: "Copy this" });
    await box.getByRole("button", { name: "Cancel" }).click();
    await box.waitFor({ state: "detached" });
    assert.equal(await inWindow(first).locator("#screen-said, .s-said").textContent(), "");
  },

  async "after the page is loaded again the same runs are there"({ page, windowsOf, inWindow, current, desk }) {
    await soon("the desktop kept its windows", () => desk.session?.windows?.length === 2);
    const kept = desk.session.windows.map(({ target, query }) => [target, query.run]).sort();
    assert.deepEqual(kept.map(([app]) => app), ["kit", "people"]);
    assert.equal(kept[0][1], "run-1");
    const before = desk.launches.length;
    await page.reload();
    await inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Still here" }).waitFor();
    await soon("both windows of the app", async () => await windowsOf("kit").count() === 2);
    const again = desk.launches.slice(before);
    assert.deepEqual(again.map(({ query }) => query.run).sort(), kept.map(([, run]) => run));
    assert.equal(Object.keys(current.runs).length, 2, "no app was started a second time");
  },

  async "the first window takes the others with it, and the app hears it"({ windowsOf, current }) {
    const first = windowsOf("kit").first();
    await soon("all of them are gone", async () => {
      await first.locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("kit").count() === 0;
    });
    await soon("the app hears it", () => current.kit.heard.some(([window, what]) => window === 0 && what === "window_closed"));
    assert.equal(await windowsOf("people").count(), 1);
  },

  async "a further window of an app that stopped closes itself"({ windowsOf, inWindow, current, desk }) {
    const people = current.runs[desk.session.windows.find(({ target }) => target === "people").query.run];
    people.openWindow(1, "Second", screen("The other one"));
    await soon("two windows", async () => await windowsOf("people").count() === 2);
    const second = inWindow(windowsOf("people").nth(1));
    await second.getByRole("heading", { name: "The other one" }).waitFor();
    people.stopped = true;
    people.newer();
    await second.getByText("This app has stopped.").waitFor();
    await second.getByRole("button", { name: "Close" }).click();
    await soon("it is closed", async () => await windowsOf("people").count() === 1);
    await inWindow(windowsOf("people").first()).getByRole("button", { name: "Open again" }).waitFor();
  },

  async "Inbox stands beside the desktop, and the buttons there reach the app"({ page, gui, windowsOf, inWindow, current, desk }) {
    const [beside, opens] = [gui.locator('aside.desk-rail[aria-label="Inbox"]'), gui.locator('[data-id="bar.inbox"]')];
    const besides = (name) => beside.locator(`[data-id="rail.inbox.${name}"]`);
    const before = desk.launches.length;
    await opens.click();
    await inWindow(beside).getByRole("heading", { name: "Inbox is here" }).waitFor();
    assert.deepEqual(desk.launches.slice(before).map(({ app }) => app), ["inbox"]);
    const inbox = current.runs[`run-${desk.launches.length}`];
    await soon("the app hears that somebody looks", () => inbox.of("window_shown").length > 0);
    // Escape in the app is the app's: what stands beside the windows stays.
    await inWindow(beside).getByRole("textbox", { name: "Name" }).click();
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);
    assert.equal(await beside.isVisible(), true);
    await soon("the app is asked to look again", async () => {
      await besides("refresh").click();
      return inbox.of("changed").some(({ service }) => service === "inbox");
    });
    // The same run in a window, which is hidden now. The place beside the desktop is still in front of the person.
    inbox.hear({ did: { window: 0, what: "window_hidden" } });
    await soon("somebody still looks", () => inbox.shown);
    await besides("close").click();
    await soon("it hears that nobody looks", () => inbox.said.at(-1) === "window_hidden");
    await opens.click();
    await soon("and that somebody looks again", () => inbox.said.findLastIndex((what) => what.window_shown)
      > inbox.said.lastIndexOf("window_hidden"));
    assert.equal(desk.launches.length, before + 1, "the same run goes on");
    // What a person allowed there leads to the connector, as Home opens it for Wallet.
    inbox.notice({ open_app: { app: "wallet-walletconnect", start: {} } });
    await soon("the connector is started", () => desk.launches.at(-1).app === "wallet-walletconnect");
    // Its launch ends, and Home gives it a new one for the same run.
    inbox.tokens.clear();
    inbox.newer();
    await soon("a new launch", () => desk.launches.at(-1).app === "inbox");
    assert.equal(current.runs[desk.launches.at(-1).query.run], inbox);
    inbox.present(screen("Inbox goes on"));
    const shown = inWindow(beside);
    // The New Desktop puts it away for the window that Inbox opened.
    await opens.click();
    await shown.getByRole("heading", { name: "Inbox goes on" }).waitFor();
    // An app that has stopped is opened again in its place.
    inbox.stopped = true;
    inbox.newer();
    await shown.getByRole("button", { name: "Open again" }).click();
    await shown.getByRole("heading", { name: "Inbox is here" }).waitFor();
    assert.equal(desk.launches.at(-1).query.run, undefined);
    assert.equal(await windowsOf("inbox").count(), 0);
    const again = current.runs[`run-${desk.launches.length}`];
    await besides("window").click();
    await inWindow(windowsOf("inbox").first()).getByRole("heading", { name: "Inbox is here" }).waitFor();
  },

  async "an app that is still a page of Home hears the names it always had"({ page, windowsOf, inWindow, current, desk }) {
    // Without a way to move a frame, its new place has a new launch of the same run.
    const last = desk.launches.findLastIndex(({ app }) => app === "inbox");
    const inbox = current.runs[desk.launches[last].query.run || `run-${last + 1}`];
    const opened = async (from, app, title, start) => {
      from.notice({ open_app: { app, start } });
      await inWindow(windowsOf(app).first()).getByRole("heading", { name: title }).waitFor();
      const { home_origin: _origin, ...query } = desk.launches.at(-1).query;
      return [desk.launches.at(-1).app, query];
    };
    // Inbox leads to Chat, and only for the names that this page has.
    assert.deepEqual(await opened(inbox, "chat-room", "Chat", { conversation_id: "direct:1", home_token: "x" }),
      ["chat-room", { conversation_id: "direct:1" }]);
    // An app that somebody made leads to no page of Home, so that one opens and hears nothing.
    assert.deepEqual(await opened(inbox, "kit", "Kit is here", {}), ["kit", {}]);
    const kit = current.runs[`run-${desk.launches.length}`];
    // Player shows what the person owns, and only Library and Marketplace name such an item.
    const before = desk.launches.length;
    kit.notice({ open_app: { app: "elacity-player", start: { mint_id: "f".repeat(64) } } });
    await noPress(() => kit.notice({ open_app: { app: "creator", start: { uri: "localhost://Users/self/x" } } }));
    const sheet = page.locator("dialog.home-sheet");
    await sheet.getByRole("link", { name: "Open Creator" }).waitFor();
    await sheet.getByRole("button", { name: "Cancel" }).click();
    const { app, query: { home_origin: _origin, ...query } } = desk.launches.at(-1);
    assert.deepEqual([app, query], ["creator", {}]);
    assert.equal(desk.launches.length, before + 1, "an app that somebody made opened Player");
  },
};

const BROWSER = {
  async "Browser opens as every app, with the address as its start value"({ page, gui, windowsOf, inWindow, current, desk }) {
    const icon = gui.locator('.taskbar-item[data-target="browser"]:visible');
    if (await icon.waitFor({ timeout: 3_000 }).then(() => true, () => false)) await icon.click();
    else {
      await gui.locator('#launcher-toggle, [data-id="dock.apps"]').click();
      await gui.locator('.launcher-card[data-target="browser"], [data-id="app.browser"]').first().click();
    }
    const first = inWindow(windowsOf("browser").first());
    await first.getByRole("heading", { name: "Browser is here" }).waitFor();
    assert.deepEqual(Object.keys(desk.launches[0].query).filter((key) => key !== "home_origin"), []);
    await first.getByRole("textbox", { name: "Name" }).fill("half an addr");

    current.browser = current.runs[desk.browserRun];
    current.browser.notice({ open_app: { app: "kit", start: null } });
    const kit = inWindow(windowsOf("kit").first());
    await kit.getByRole("heading", { name: "Kit is here" }).waitFor();
    current.runs["run-2"].present(screen("Kit is here", [
      element("more", "text", { role: "paragraph", spans: words("Read more", { link: "https://example.org/a" }) }),
    ]));
    await kit.getByRole("link", { name: "Read more" }).click();
    await soon("Home's sheet", async () => /example\.org/.test(await page.locator("#home-link-prompt").textContent()));
    // A sheet takes no press in its first moment.
    await soon("the sheet goes", async () => {
      await page.locator("#home-link-open").click({ timeout: 500 }).catch(() => {});
      return page.locator("#home-link-prompt").isHidden();
    });
    await soon("the running Browser gets the address", () => desk.launches.length === 3);
    assert.deepEqual(JSON.parse(desk.launches[2].query.start), { address: "https://example.org/a" });
    assert.equal(await windowsOf("browser").count(), 1);
    assert.equal(await first.getByRole("textbox", { name: "Name" }).inputValue(), "half an addr", "it is the same page");
  },

  async "a Browser that stopped opens again, as every app"({ windowsOf, inWindow, current, desk }) {
    current.browser.stopped = true;
    current.browser.newer();
    const window = windowsOf("browser").first();
    await soon("the note about the end", async () => await inWindow(window).getByRole("button", { name: "Open again" }).count() === 1);
    await inWindow(window).getByRole("button", { name: "Open again" }).click();
    await soon("a new run", () => desk.launches.length === 4);
    await inWindow(windowsOf("browser").first()).getByRole("heading", { name: "Browser is here" }).waitFor();
    assert.equal(desk.launches[3].query.run, undefined);
    assert.equal(await windowsOf("browser").count(), 1);
    current.browser = current.runs[desk.browserRun];
  },

  async "loading the page again keeps the run, and opens no address twice"({ page, windowsOf, inWindow, desk }) {
    await soon("the desktop kept the window", () => desk.session?.windows?.some(({ query }) => query.run === desk.browserRun));
    const before = desk.launches.length;
    await page.reload();
    await inWindow(windowsOf("browser").first()).getByRole("heading", { name: "Browser is here" }).waitFor();
    const { query } = desk.launches.slice(before).find(({ app }) => app === "browser");
    assert.deepEqual([query.run, query.start, query.browser_instance], [desk.browserRun, undefined, undefined]);
  },

  async "the window closes at once, and the app hears it"({ windowsOf, current }) {
    await soon("it is gone", async () => {
      await windowsOf("browser").first().locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("browser").count() === 0;
    });
    await soon("the app hears it", () => current.browser.heard.some(([window, what]) => window === 0 && what === "window_closed"));
  },

  async "an app that closes its own window hears it, as after a press on Close"({ windowsOf, current }) {
    const kit = current.runs["run-2"];
    kit.openWindow(1, "Second", screen("The other one"));
    await soon("two windows", async () => await windowsOf("kit").count() === 2);
    kit.notice({ close: true });
    await soon("both are gone", async () => await windowsOf("kit").count() === 0);
    await soon("the app hears it", () => kit.heard.some(([window, what]) => window === 0 && what === "window_closed"));
  },
};

const A_GAME = {
  async "a game opens in the screen of its viewer, in a window of its own"({ gui, windowsOf, inWindow, titleOf, current, desk }) {
    await gui.getByRole("button", { name: "Apps", exact: true }).click();
    await gui.locator('[data-id="app.city"]').click();
    await inWindow(windowsOf("city").first()).getByRole("heading", { name: "City is here" }).waitFor();
    assert.deepEqual(desk.launches.map(({ app }) => app), ["city"]);
    current.game = current.runs["run-1"];
    current.game.name("City");
    await soon("the name of the game alone", async () => await titleOf(windowsOf("city").first()) === "City");
  },

  async "its launch that ended is given anew, on the same run"({ windowsOf, inWindow, current, desk }) {
    current.game.tokens.clear();
    current.game.newer();
    await soon("a new launch", () => desk.launches.length === 2);
    const { app, query } = desk.launches.at(-1);
    assert.deepEqual([app, query.run], ["city", "run-1"]);
    current.game.present(screen("It goes on"));
    await inWindow(windowsOf("city").first()).getByRole("heading", { name: "It goes on" }).waitFor();
  },

  async "the viewer hears that the window closed"({ windowsOf, current, desk }) {
    await soon("it is gone", async () => {
      await windowsOf("city").first().locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("city").count() === 0;
    });
    await soon("the viewer hears it", () => current.game.heard.some(([window, what]) => window === 0 && what === "window_closed"));
    assert.deepEqual([...desk.asked], ["player"], "every question went to the app that runs");
  },

  async "a game that comes after its window was closed does not run on unseen"({ gui, windowsOf, current, desk }) {
    const before = desk.launches.length;
    let comes;
    desk.holds = new Promise((resolve) => { comes = resolve; });
    await gui.getByRole("button", { name: "Apps", exact: true }).click();
    await gui.locator('[data-id="app.city"]').click();
    await windowsOf("city").first().waitFor();
    await soon("it is gone", async () => {
      await windowsOf("city").first().locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("city").count() === 0;
    });
    assert.equal(desk.launches.length, before, "nothing has opened yet");
    comes();
    const late = await soon("it opened", () => current.runs[`run-${before + 1}`]);
    await soon("and hears that nobody shows it", () => late.said.includes("window_closed"));
    assert.equal(await windowsOf("city").count(), 0);
  },
};

const ON_A_PHONE = {
  async "on a phone an app fills the screen, and a window more stands in front"({ page, gui, windowsOf, inWindow, current }) {
    await gui.locator('.phone-home-app[data-target="kit"]:visible, [data-id="tile.kit"]:visible').first().click();
    const first = inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Kit is here" });
    await first.waitFor();
    const kit = current.runs["run-1"];
    await soon("it knows that it is narrow", () => kit.of("window_shown").at(-1) === "compact");
    const frame = await windowsOf("kit").first().locator("[data-frame]").boundingBox();
    assert.ok(frame.width >= page.viewportSize().width - 2, `${frame.width}`);
    kit.openWindow(1, "Second", screen("The other one"));
    const second = inWindow(windowsOf("kit").nth(1));
    await second.getByRole("button", { name: "Go" }).click();
    await soon("a press there", () => kit.heard.some(([window, what]) => window === 1 && what.pressed === "go"));
    kit.closeWindow(1);
    await soon("it is gone", async () => await windowsOf("kit").count() === 1);
    await inWindow(windowsOf("kit").first()).getByRole("button", { name: "Go" }).click();
    await soon("the first is in front again", () => kit.heard.some(([window, what]) => window === 0 && what.pressed === "go"));
    kit.notice({ close: true });
    await soon("it closes its own window", async () => await windowsOf("kit").count() === 0);
    await soon("the app hears it", () => kit.heard.some(([window, what]) => window === 0 && what === "window_closed"));
  },
};

/** The sealed Wallet has no window at first: the desktop keeps it at its edge. */
const IN_THE_RAIL = {
  async "Wallet stands at the edge, with its own buttons and not those of its former page"({ edge, current }) {
    assert.equal(await edge.shown.count(), 0, "nobody has looked at it");
    await edge.opens.click();
    await edge.app.getByRole("heading", { name: "Wallet is here" }).waitFor();
    current.wallet = current.runs["run-1"];
    await soon("it hears that somebody looks", () => current.wallet.of("window_shown").length === 1);
    assert.deepEqual(await edge.shown.locator("[data-id^='rail.wallet.']:visible").evaluateAll((all) => all.map((one) => one.dataset.id)),
      ["rail.wallet.window", "rail.wallet.close"]);
  },

  async "it has no window to close there, so it goes on"({ edge, current }) {
    current.wallet.notice({ close: true });
    // The next step is a question, which only an app that Home still knows can ask.
    await soon("the page has it", () => served.newsOf?.some(({ after }) => after >= current.wallet.revision));
    assert.equal(await edge.shown.count() > 0, true);
    assert(!current.wallet.said.includes("window_closed"), "nobody closed it");
  },

  async "its question is Home's own, and only a number goes through its window"({ page, edge, current, desk }) {
    const number = "0123456789abcdef0123456789abcdef";
    const name = edge.app.getByRole("textbox", { name: "Name" });
    await name.focus();
    // So low that it has something to scroll.
    const view = edge.app.locator(".s-screen");
    await view.evaluate((node) => { node.style.maxHeight = "90px"; node.scrollTop = 0; });
    current.wallet.question({ number: 4, title: "Look in Home", text: "", yes: "Yes", danger: false, passkey: { wallet_question: number } });
    const question = page.locator("dialog.home-question");
    await question.getByText("0.5 ELA").waitFor();
    assert.equal(await edge.app.locator("dialog").count(), 0);
    assert.equal(await name.evaluate((node) => node.matches(":focus")), false, "the question has the keyboard");
    await question.getByRole("button", { name: "Cancel" }).click();
    await soon("the app's Home hears that it is over", () => current.wallet.answers.length === 1);
    assert.deepEqual(current.wallet.answers, [{ question: { number: 4, consent: { wallet_question: number } } }]);
    assert.deepEqual(desk.questions, [["", { number }, "home"], ["/answer", { number, yes: false }, "home"]]);
    // Wallet is there again at once: the keyboard is where it was, and the first turn of the wheel moves it.
    await soon("the keyboard is back in Wallet", () => name.evaluate((node) => node.matches(":focus")));
    const place = await view.boundingBox();
    await page.mouse.move(place.x + place.width / 2, place.y + place.height / 2);
    await view.evaluate((node) => { node.scrollTop = 0; });
    await page.mouse.wheel(0, 40);
    await soon("Wallet moves with the wheel", () => view.evaluate((node) => node.scrollTop > 0));
    await view.evaluate((node) => { node.style.maxHeight = ""; });
    // A question that is over leaves Home's page too.
    const later = number.replace("0", "f");
    current.wallet.question({ number: 5, title: "Look in Home", text: "", yes: "Yes", danger: false, passkey: { wallet_question: later } });
    await question.getByText("0.5 ELA").waitFor();
    Object.assign(current.wallet, { questions: [], questionsSince: current.wallet.revision + 1 });
    current.wallet.newer();
    await question.waitFor({ state: "detached" });
    await soon("Home hears no yes", () => desk.questions.length === 4);
    assert.deepEqual(desk.questions[3].slice(0, 2), ["/answer", { number: later, yes: false }]);
    assert.equal(current.wallet.answers.length, 1);
  },

  async "a launch that ended is given anew there too"({ edge, current, desk }) {
    const app = edge.app;
    await app.getByRole("textbox", { name: "Name" }).fill("half a na");
    const before = desk.launches.length;
    current.wallet.tokens.clear();
    current.wallet.newer();
    await soon("a new launch", () => desk.launches.length === before + 1);
    assert.equal(desk.launches.at(-1).query.run, "run-1");
    current.wallet.present(screen("Still here"));
    await app.getByRole("heading", { name: "Still here" }).waitFor();
    assert.equal(await app.getByRole("textbox", { name: "Name" }).inputValue(), "half a na");
  },

  async "a Wallet that stopped opens again in its place"({ edge, windowsOf, current }) {
    current.wallet.stopped = true;
    current.wallet.newer();
    const app = edge.app;
    await app.getByRole("button", { name: "Open again" }).click();
    await app.getByRole("heading", { name: "Wallet is here" }).waitFor();
    assert.equal(Object.keys(current.runs).length, 2);
    assert.equal(await windowsOf("wallet").count(), 0);
    current.wallet = Object.values(current.runs).at(-1);
  },

  async "its window goes on with the same Wallet, and the edge is empty then"({ edge, windowsOf, inWindow, current, desk }) {
    const frame = edge.app;
    await frame.getByRole("textbox", { name: "Name" }).fill("half a payment");
    await frame.getByRole("heading", { name: "Wallet is here" }).click();
    await soon("the app has it", () => current.wallet.of("typed").some(([, text]) => text === "half a payment"));
    current.wallet.change("name", { value: "half a payment" });
    const runs = Object.keys(current.runs).length, launches = desk.launches.length;
    await edge.shown.locator('[data-id="rail.wallet.window"]').click();
    const app = inWindow(windowsOf("wallet").first());
    await app.getByRole("heading", { name: "Wallet is here" }).waitFor();
    assert.equal(await app.getByRole("textbox", { name: "Name" }).inputValue(), "half a payment");
    assert.equal(await edge.shown.count() > 0, false);
    assert.equal(Object.keys(current.runs).length, runs, "no Wallet was started for it");
    assert(!current.wallet.said.includes("window_closed"), "nobody ended it");
    assert.equal(desk.launches.length, launches, "it moved, and was not launched again");
    // The button at the top leads to the window as long as there is one.
    await edge.opens.click();
    await soon("one window, and no rail", async () => await windowsOf("wallet").count() === 1
      && !await edge.shown.count() > 0);
  },

  async "what somebody wants to look at goes to the Wallet that is open"({ page, windowsOf, inWindow, current, desk }) {
    // An app that leads to Wallet, as Inbox and Marketplace do.
    await page.locator('[data-id="dock.apps"]').click();
    await page.locator('[data-id="app.kit"]').click();
    await inWindow(windowsOf("kit").first()).getByRole("heading", { name: "Kit is here" }).waitFor();
    const kit = Object.values(current.runs).at(-1);
    const look = (start) => kit.notice({ open_app: { app: "wallet", start } });
    const runs = Object.keys(current.runs).length;
    for (const call of [{ wallet_request: "r1" }, { connect: "wallet-unisat" }]) {
      const before = desk.launches.length;
      look(call);
      await soon("a launch for it", () => desk.launches.length === before + 1);
      assert.deepEqual(JSON.parse(desk.launches.at(-1).query.start), call);
      await inWindow(windowsOf("wallet").first()).getByRole("heading", { name: "Wallet is here" }).waitFor();
      assert.equal(await windowsOf("wallet").count(), 1);
    }
    assert.equal(Object.keys(current.runs).length, runs, "the same Wallet heard both");
    // WalletConnect keeps a window of its own, and Home opens it for Wallet.
    current.wallet.notice({ open_app: { app: "wallet-walletconnect", start: null } });
    await soon("the window of WalletConnect", async () => await windowsOf("wallet-walletconnect").count() === 1);
    assert.equal(desk.launches.at(-1).app, "wallet-walletconnect");
    // Its own window ends the Wallet.
    for (const app of ["wallet-walletconnect", "wallet"]) {
      await soon(`the window of ${app} closes`, async () => {
        await windowsOf(app).first().locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
        return await windowsOf(app).count() === 0;
      });
    }
    await soon("the app hears it", () => current.wallet.said.includes("window_closed"));
    // Closed, it opens at the thing as well.
    look({ wallet_entry: "e1" });
    await soon("a new one", () => Object.keys(current.runs).length === runs + 1);
    assert.deepEqual(JSON.parse(desk.launches.at(-1).query.start), { wallet_entry: "e1" });
  },

  async "who opens its window before the edge has it finds the edge again later"({ edge, windowsOf, inWindow, desk }) {
    const closes = () => soon("its window closes", async () => {
      await windowsOf("wallet").first().locator("[data-action='close']").click({ timeout: 500 }).catch(() => {});
      return await windowsOf("wallet").count() === 0;
    });
    await closes();
    let open;
    desk.holds = new Promise((done) => { open = done; });
    const before = desk.launches.length;
    await edge.opens.click();
    await edge.shown.waitFor();
    await edge.shown.locator('[data-id="rail.wallet.window"]').click();
    open();
    desk.holds = null;
    await soon("the launch", () => desk.launches.length === before + 1);
    await inWindow(windowsOf("wallet").first()).getByRole("heading", { name: "Wallet is here" }).waitFor();
    await inWindow(windowsOf("wallet").first()).getByRole("button", { name: "Go" }).click();
    assert.equal(await edge.shown.count() > 0, false);
    await closes();
    await edge.opens.click();
    await edge.app.getByRole("heading", { name: "Wallet is here" }).waitFor();
  },
};

/** System stands open once, and each thing asked of it goes there. */
const SYSTEM = {
  async "System that stands open hears the next section, and nothing of it ends"({ gui, windowsOf, inWindow, current, desk }) {
    const wallpaper = async () => {
      await gui.locator(".desktop-workspace, .desktop").first().click({ button: "right", position: { x: 640, y: 40 } });
      await gui.locator('[data-id="context.wallpaper"]').click();
    };
    await wallpaper();
    const app = inWindow(windowsOf("system").first());
    await app.getByRole("heading", { name: "System is here" }).waitFor();
    await app.getByRole("textbox", { name: "Name" }).fill("half a na");
    const before = desk.launches.length, run = Object.keys(current.runs).at(-1);
    // Pressed twice at once it counts once.
    await new Promise((done) => setTimeout(done, 2500));
    await wallpaper();
    await soon("Home hands the section over", () => desk.launches.length === before + 1);
    await new Promise((done) => setTimeout(done, 1000));
    assert.deepEqual([await windowsOf("system").count(), Object.keys(current.runs).at(-1)], [1, run]);
    assert(!current.runs[run].said.includes("window_closed"), "nobody ended it");
    assert.equal(await app.getByRole("textbox", { name: "Name" }).inputValue(), "half a na");
  },
};

/** What the walks through an installed Home do to get to an app (ci-installed-home-navigation.mjs). */
const WALKS = {
  async "a walk finds Marketplace in front, behind, put away and closed"({ page, windowsOf, desk }) {
    const market = windowsOf("marketplace");
    const launches = () => desk.launches.filter(({ app }) => app === "marketplace").length;
    const finds = async (times) => {
      const found = await openInstalledApp(page, "marketplace", 20_000);
      await found.getByRole("heading", { name: "Marketplace is here" }).waitFor();
      assert.match(await market.getAttribute("class"), /window-active/);
      assert.equal(launches(), times);
      // A new window takes no press on its buttons in its first moment.
      await page.waitForTimeout(800);
    };
    await finds(1);
    await finds(1);
    await pressIcon(page, "kit");
    await soon("Kit is in front", async () => /window-active/.test(await windowsOf("kit").getAttribute("class")));
    await finds(1);
    await market.locator('[data-action="minimize"]').click();
    await market.waitFor({ state: "hidden" });
    await finds(1);
    await market.locator('[data-action="close"]').click();
    await market.waitFor({ state: "detached" });
    await finds(2);
  },

  async "a walk leads into the Assistant's room, and finds it as it was on a smaller screen"({ page, desk }) {
    await questionField(await openInstalledApp(page, "assistant", 20_000)).fill("still here");
    assert.equal(await questionField(await openInstalledApp(page, "assistant", 20_000)).inputValue(), "still here");
    await resizeInstalledHome(page, { width: 390, height: 844 });
    assert.equal(await questionField(await reopenInstalledAssistant(page)).inputValue(), "still here");
    await resizeInstalledHome(page, { width: 1280, height: 860 });
    assert.equal(await questionField(await reopenInstalledAssistant(page)).inputValue(), "still here");
    assert.equal(desk.launches.filter(({ app }) => app === "assistant").length, 1);
    const evidence = await mkdtemp(join(tmpdir(), "walk-"));
    await returnInstalledHome(page, evidence);
    await rm(evidence, { recursive: true });
  },

  async "a walk puts the first question away, and gives up when an app does not start"({ page, gui, desk, errors }) {
    await closeWindows(page);
    await soon("the desktop kept that all is closed", () => desk.session?.windows?.length === 0);
    await page.waitForTimeout(500);
    desk.layout = { ...desk.layout, firstWishDue: true };
    await page.reload();
    await gui.locator('[data-id="wish.around"]').waitFor();
    await (await openInstalledApp(page, "marketplace", 20_000)).getByRole("heading", { name: "Marketplace is here" }).waitFor();
    await closeWindows(page);
    desk.refuses = true;
    await assert.rejects(openInstalledApp(page, "marketplace", 3_000), (error) => error.name === "TimeoutError");
    desk.refuses = false;
    // What Safari says of a question whose page was loaded again.
    assert.deepEqual(errors.splice(0).filter((text) => !/503|access control checks|interactive-widget/.test(text)), []);
  },
};

const playwright = await importProductSmokePlaywright();
const current = { runs: {} };
let desk = createDesk(current);
const { server, origin, current: served } = await (async () => {
  const served = await serve((asked) => desk.answer(asked));
  Object.defineProperty(served.current, "runs", { get: () => current.runs });
  return served;
})();
let failed = 0;
try {
  for (const name of (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",")) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true })
      .catch((error) => { console.log(`not ok ${name}: it does not start here: ${error.message.split("\n")[0]}`); });
    if (!engine) {
      failed += 1;
      continue;
    }
    const phone = { viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}) };
    const withBrowser = { ...APPS, browser: "Browser" };
    for (const [steps, size, apps, layout] of [[STEPS], [BROWSER, undefined, withBrowser], [A_GAME], [ON_A_PHONE, phone],
      [IN_THE_RAIL, undefined, { kit: "Kit", wallet: "Wallet" }], [SYSTEM, undefined, { system: "System" }], [WALKS, undefined, { kit: "Kit", marketplace: "Marketplace", assistant: "Assistant" },
        { taskbar: ["kit", "marketplace"], desktop: {}, desktopHidden: [], firstWishDue: false }]]) {
      desk = createDesk(current, apps);
      desk.layout = layout;
      const place = await onTheDesk(engine, { current, origin, desk }, size);
      for (const [what, run] of Object.entries(steps)) {
        try {
          await run(place);
          console.log(`ok ${name}: ${what}`);
        } catch (error) {
          failed += 1;
          console.log(`not ok ${name}: ${what}\n${error.stack}\n${place.errors.splice(0).join("\n")}`);
          if (process.env.APP_SCREEN_SHOTS) await place.page.screenshot({ path: join(process.env.APP_SCREEN_SHOTS, `${name}-desk-${failed}.png`) });
          // Each step goes on from the one before.
          break;
        }
      }
      if (process.env.APP_SCREEN_SHOTS) await place.page.screenshot({ path: join(process.env.APP_SCREEN_SHOTS, `${name}-desk${size ? "-phone" : ""}.png`) });
      await place.context.close();
      desk.view?.end();
    }
    await engine.close();
  }
} finally {
  server.closeAllConnections();
  server.close();
}
console.log(failed === 0 ? "app-screen-desk-smoke: PASS" : `app-screen-desk-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
