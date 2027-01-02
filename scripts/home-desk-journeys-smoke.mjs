#!/usr/bin/env node
// What a person must not lose in the New Desktop, one journey after the other,
// in a real browser (scripts/lib/home-desk-stage.mjs). Each journey has a Home of
// its own. `node scripts/home-desk-journeys-smoke.mjs <words>` runs only those
// whose name has the words.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { systemInFront } from "./lib/home-place.mjs";
import { Person } from "./lib/journey.mjs";
import { drag, endBrowser, ENGINE, open, rect, serve, until } from "./lib/home-desk-stage.mjs";

const DESK = { viewport: { width: 1280, height: 800 } };
const PHONE = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };
const ANSWERED = { taskbar: ["chat-room", "library", "wallet", "marketplace", "system"], desktop: {}, desktopHidden: [], firstWishDue: false };
const MINE = `browser:${"a".repeat(32)}`;
const OTHER = `browser:${"b".repeat(32)}`;

const journeys = [];
const journey = (name, run) => journeys.push([name, run]);
const answered = (server, more = {}) => { server.home.state.layout = { ...ANSWERED, ...more }; };
const kept = (target, more = {}) => ({ target, query: {}, hidden: false, active: true, maximized: false, snap: "", fullscreenStage: false,
  desktopSpaceId: "desktop", x: 80, y: 60, width: 700, height: 480, restoreX: 80, restoreY: 60, restoreWidth: 700, restoreHeight: 480, ...more });
const shownApps = (me) => me.desk.locator(".window").evaluateAll((nodes) => nodes.map((node) => node.dataset.target).sort());
const focusIn = (me) => me.frame().evaluate(() => document.activeElement?.dataset.id || document.activeElement?.className || "");
const front = (me) => me.desk.locator(".toolbar-active-title").innerText();

// -- nothing is lost ---------------------------------------------------------

journey("a look on the phone leaves the windows of the computer", async (server) => {
  answered(server);
  server.home.state.session = { browser_context_id: OTHER, windows: [kept("wallet")], desktops: [], active_stage: "desktop", space_order: [] };
  server.home.state.other_sessions = [{ browser_context_id: MINE, windows: [kept("library"), kept("system", { active: false })],
    desktops: [], active_stage: "desktop", space_order: [] }];
  const me = await open(server, DESK);
  await until("both windows of this computer are back", async () => (await shownApps(me)).join() === "library,system");
  await me.close();
});

journey("what is changed while Home is silent is written down later", async (server) => {
  answered(server);
  const me = await open(server, DESK, { quiet: [/home state save failed/, /Failed to load resource/] });
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await until("Library is written down", () => server.home.state.session?.windows?.[0]?.target === "library");
  server.silent = true;
  await me.dock("dock.app.wallet").click();
  await me.window("wallet").waitFor();
  await me.page.waitForTimeout(700);
  assert.equal(server.home.state.session.windows.length, 1, "Home did not hear of it");
  server.silent = false;
  await me.page.evaluate(() => window.tellDesk({ type: "home:link-status", reachable: true }));
  await until("Home hears of it as soon as it is back", () => server.home.state.session.windows.length === 2);
  // Each save says who changed it, and is later than the one before it.
  const { by, at } = server.home.state.session.saved;
  assert.equal(by, MINE);
  const times = server.saves.filter((save) => save.session).map((save) => save.session.saved.at);
  assert.deepEqual(times, [...times].sort((one, other) => one - other));
  assert.equal(at, times.at(-1));
  await me.close();
});

journey("a browser without a name of its own has a desktop, and writes nothing over that of another", async (server) => {
  answered(server);
  server.home.state.session = { browser_context_id: OTHER, windows: [kept("wallet")], desktops: [], active_stage: "desktop", space_order: [] };
  const me = await open(server, DESK, { query: "?nameless" });
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await me.page.waitForTimeout(500);
  assert.equal(server.home.state.session.browser_context_id, OTHER);
  await me.close();
});

journey("a smaller window of the browser moves no icon for good", async (server) => {
  answered(server, { desktop: { "object:localhost://Users/ann/Desktop/plan.md": { x: 1100, y: 500 } } });
  const me = await open(server, DESK);
  const icon = me.desk.locator(".desktop-shortcut", { hasText: "plan.md" });
  await until("it is where the person put it", async () => (await icon.evaluate((node) => node.style.left)) === "1100px");
  await me.page.setViewportSize({ width: 800, height: 560 });
  await until("it is in sight", async () => (await rect(icon)).x + 92 <= 800);
  await me.page.setViewportSize(DESK.viewport);
  await until("it is back", async () => (await icon.evaluate((node) => node.style.left)) === "1100px");
  assert.ok(server.saves.every((save) => !save.layout || save.layout.desktop["object:localhost://Users/ann/Desktop/plan.md"].x === 1100));
  await me.close();
});

journey("a no to Sign Out leaves the desktop as it was", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await me.cell("bar.home").click();
  await me.cell("home.leave").click();
  await until("Home was asked, which asks the person", () => me.page.evaluate(() => window.asked.some(([kind]) => kind === "home:sign-out")));
  assert.equal(await me.desk.locator("body").getAttribute("data-home-status"), "ready");
  assert.equal(await me.window("library").count(), 1);
  await me.close();
});

journey("a name that is being written counts when the person goes on", async (server) => {
  answered(server, { desktop: { library: { x: 300, y: 12 } }, desktopHidden: ["wallet", "system"] });
  const me = await open(server, DESK);
  const icon = me.desk.locator('.desktop-shortcut[data-id="icon.library"]');
  await icon.click();
  await until("it is chosen", () => icon.evaluate((node) => node.classList.contains("selected")));
  await me.page.waitForTimeout(600);
  // A slow second press on the name renames it.
  await icon.locator(".desktop-shortcut-title").click();
  const field = icon.locator("input");
  await field.waitFor();
  await field.fill("My papers");
  await me.page.mouse.click(700, 400);
  await until("the new name stands there", async () => await icon.locator(".desktop-shortcut-title").innerText() === "My papers");
  await until("and is written down", () => server.home.state.layout?.desktopLabels?.library === "My papers");
  await me.close();
});

// -- questions and notices ---------------------------------------------------

journey("Browser asks in its own window, and the answer frees it", async (server) => {
  answered(server, { taskbar: ["browser", "library"] });
  const me = await open(server, DESK);
  await me.dock("dock.app.browser").click();
  await until("Browser is there", () => server.loads.some((load) => load.startsWith("browser")));
  const token = await me.frame().evaluate(() => new URL(document.querySelector('.window[data-target="browser"] iframe').dataset.route).hash.split("home_token=")[1]);
  await me.page.evaluate((homeToken) => window.command({ command: "ask-in-window", homeToken, question: "browser", site: "example.org", place: null }), token);
  const question = me.desk.locator('.window[data-target="browser"] .window-question.is-shown');
  await question.waitFor();
  assert.ok(server.loads.some((load) => /^inbox.*presentation=question.*site=example\.org/.test(load)));
  assert.equal(await me.desk.locator('.window[data-target="browser"] .window-frame').evaluate((node) => node.inert), true, "the app below takes no press");
  await me.shot("question-in-browser");
  await me.desk.frameLocator(".window-question-frame").getByRole("button", { name: "Allow" }).click();
  await until("the question is gone", async () => await question.count() === 0);
  assert.equal(await me.desk.locator('.window[data-target="browser"] .window-frame').evaluate((node) => node.inert), false);
  await me.close();
});

journey("who wants to be added is answered in the notice, which waits for a reader", async (server) => {
  answered(server);
  server.home.summary.notifications = { entries: [], unread_count: 0, attention_count: 0 };
  const me = await open(server, DESK);
  await me.dock("dock.app.library").waitFor();
  const request = (id, kind) => ({ id, source_app: "people", kind, title: "Bo", body: "", created_at: 1_766_000_000, read: false, action_ref: { action_id: `a-${id}` } });
  server.home.summary.notifications = { entries: [request("n9", "contact_request")], unread_count: 1, attention_count: 1 };
  await me.page.evaluate(() => window.refresh());
  const notice = me.desk.locator(".desk-toast[data-answers='here']");
  await notice.waitFor();
  await until("Inbox's own page answers", () => server.loads.some((load) => /^inbox.*question=contact.*notification_id=n9/.test(load)));
  await me.shot("contact-in-notice");
  await me.desk.frameLocator(".desk-toast .window-question-frame").getByRole("button", { name: "Allow" }).click();
  await until("the notice is over", async () => await me.desk.locator(".desk-toast").isHidden());
  await me.close();
});

journey("a missing Recovery Kit is a reminder in the bar and lies over nothing", async (server) => {
  answered(server);
  server.home.summary.identity.recovery_readiness = { schema: "elastos.recovery.readiness/v1", status: "setup_required", reason: "recovery_kit_missing" };
  const me = await open(server, DESK);
  const reminder = me.desk.locator(".home-reminder");
  await reminder.getByText("Save your Recovery Kit").first().waitFor();
  const bar = await rect(me.desk.locator(".toolbar"));
  const box = await rect(reminder);
  assert.ok(box.y >= bar.y && box.y + box.h <= bar.y + bar.h, "it stands in the bar");
  await me.shot("reminder");
  await reminder.locator(".home-notification-action").click();
  await me.window("system").waitFor();
  assert.equal(await reminder.isHidden(), true);
  // Home's own page of System hears it, also when it has only just opened.
  await me.inside("system").getByText("asked: save").waitFor();
  await me.close();
});

journey("People in a window is People: its invite, its buttons and its files", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.apps").click();
  await me.desk.locator(".desk-panel").getByText("People", { exact: true }).click();
  const people = me.window("people");
  // The picture that another phone scans, as in Home's own panel.
  await people.locator(".home-invite-card img").waitFor();
  assert.match(await people.locator(".home-invite-card img").getAttribute("src"), /^data:image\/png/);
  await me.shot("people-invite");
  await people.getByRole("button", { name: "Copy invite" }).click();
  await people.getByText("Copied", { exact: false }).waitFor();
  const asked = (kind) => me.page.evaluate((name) => window.asked.find(([what]) => what === name), kind);
  assert.match((await asked("copy"))[1], /did:key:z6Mk/);
  await people.getByRole("button", { name: "Message" }).click();
  await until("the button reaches Home as one of People", async () => Boolean(await asked("press")));
  const [, app, action, running] = await asked("press");
  assert.deepEqual([app, action], ["people", `open.chat-room.${"a".repeat(24)}`]);
  assert.match(running, /^component-6-/);
  // Home's own window for choosing a file, and the answer to the app's newest screen.
  const choose = people.getByRole("button", { name: "Choose a photo" });
  await choose.click();
  await until("Home opens its window", async () => (await asked("choose"))?.[1] === "People");
  await me.page.evaluate(() => window.choice({ kind: "browse" }));
  assert.deepEqual((await asked("picker"))[1], { app: running, revision: 3, action: "photo", choice: { kind: "browse" } });
  // What waits for the person's answer is asked of the app that is on the screen.
  assert.equal(await me.page.evaluate(() => window.desk().asked(false)), running);
  await until("Home hears that the person has seen it", () => server.shown.includes(running));
  // Hold the old screen after delivery. Even a second press with the keyboard must wait.
  await me.page.evaluate(() => window.choice({ kind: "selected", uri: "Documents/large.png" }));
  await until("the answered picker is disabled", () => choose.isDisabled());
  await choose.press("Enter");
  await me.page.evaluate(() => {
    window.screenOf = () => ({ revision: 4, nodes: [
      { kind: "file-picker-intent", spans: [{ style: "plain", text: "Choose a photo" }], action: "photo", disabled: false },
    ] });
  });
  await until("the next screen offers the same choice", () => choose.isEnabled());
  const openings = () => me.page.evaluate(() => window.asked.filter(([kind]) => kind === "choose").length);
  assert.equal(await openings(), 1);
  await choose.click();
  await until("the next chooser opens", async () => await openings() === 2);
  await me.page.evaluate(() => window.choice({ kind: "browse" }));
  assert.deepEqual(await me.page.evaluate(() => window.asked.filter(([kind]) => kind === "picker").at(-1)[1]),
    { app: running, revision: 4, action: "photo", choice: { kind: "browse" } });
  await me.window("people").locator('[data-action="close"]').click();
  await me.close();
});

journey("an app that ended says so in its window, once, and opens again with what was written there", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.page.evaluate(() => {
    window.ended = {};
    window.screenOf = (app) => (window.ended[app] ? { revision: 0, nodes: [], ended: window.ended[app] } : { revision: 1, nodes: [
      { kind: "heading", level: 1, spans: [{ style: "plain", text: "Your name" }] },
      { kind: "composer", action: "name", spans: [{ style: "plain", text: "Name" }], disabled: false },
    ] });
  });
  await me.dock("dock.apps").click();
  await me.desk.locator(".desk-panel").getByText("People", { exact: true }).click();
  const people = me.window("people");
  await people.getByRole("textbox", { name: "Name" }).fill("Ann of the");
  const running = () => me.page.evaluate(() => window.asked.filter(([what, app]) => what === "launch" && app === "people").length);
  assert.equal(await running(), 1);
  const opening = () => people.locator(".desk-screen").getAttribute("data-opening");
  const first = await opening();
  await me.page.evaluate((app) => { window.ended[app] = "The app ended: it ran out of memory."; }, first);
  const note = people.locator(".desk-note");
  await note.getByRole("heading", { name: "It has ended" }).waitFor();
  assert.equal(await people.getByText("The app ended: it ran out of memory.").filter({ visible: true }).count(), 1, "it is told once");
  assert.equal(await people.getByRole("textbox", { name: "Name" }).filter({ visible: true }).count(), 0);
  await me.shot("app-ended");
  await note.getByRole("button", { name: "Open again" }).click();
  const again = people.getByRole("textbox", { name: "Name" });
  await again.waitFor();
  assert.notEqual(await opening(), first, "it is a new run");
  assert.equal(await again.inputValue(), "Ann of the");
  assert.equal(await note.count(), 0);
  assert.equal(await running(), 2);
  await me.close();
});

// -- the keyboard ------------------------------------------------------------

journey("search opens the row that the arrows chose, and files that Home found", async (server) => {
  answered(server);
  server.files = [{ uri: "localhost://Users/ann/Documents/market.pdf", name: "market.pdf", kind: "file", folder: "Documents",
    folder_uri: "localhost://Users/ann/Documents", modified_at: 1_766_000_000 }];
  const me = await open(server, DESK);
  await me.desk.locator(".desktop-shortcuts").focus();
  await me.page.keyboard.press("Control+Space");
  await until("Home looks at the folders before the first letter", () => server.searches[0] === "");
  await me.page.keyboard.type("mark");
  const file = me.desk.locator('.desk-panel[data-kind="search"] [role="option"]', { hasText: "market" }).filter({ hasText: "PDF" });
  await file.waitFor();
  await until("the letters that fit are marked", async () => await file.locator("mark").innerText() === "mark");
  await me.shot("search-files");
  await me.page.keyboard.press("ArrowDown");
  await until("the second row is chosen", async () => await file.getAttribute("aria-selected") === "true");
  // Tab stays where the person writes.
  await me.page.keyboard.press("Tab");
  assert.equal(await focusIn(me), "search.text");
  await me.page.keyboard.press("Enter");
  await me.window("library").waitFor();
  assert.deepEqual(await me.page.evaluate(() => window.asked.find(([kind]) => kind === "launch")?.[2]),
    { uri: "localhost://Users/ann/Documents", objectUri: "localhost://Users/ann/Documents/market.pdf", action: "open" });
  await me.close();
});

journey("a window that is made smaller and moved at once keeps its new size", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await until("the app is there", () => server.loads.some((load) => load.startsWith("library")));
  await me.page.waitForTimeout(400);
  const first = await rect(me.window("library"));
  // The view answers so late that the second drag begins before it has.
  server.late = 700;
  await drag(me.page, { x: first.x + first.w - 6, y: first.y + first.h - 6 }, { x: first.x + first.w - 206, y: first.y + first.h - 106 });
  await drag(me.page, { x: first.x + 150, y: first.y + 14 }, { x: first.x + 210, y: first.y + 54 });
  server.late = 0;
  const left = { x: first.x + 60, y: first.y + 40, w: first.w - 200, h: first.h - 100 };
  await until("it stands where it was let go", async () => JSON.stringify(await rect(me.window("library"))) === JSON.stringify(left));
  await until("Home has both", () => {
    const kept = server.home.state.session?.windows?.[0];
    return kept && kept.x !== first.x && kept.width === left.w && kept.height === left.h;
  }, { seen: () => ({ left, kept: server.home.state.session?.windows?.[0] }) });
  await me.page.waitForTimeout(300);
  assert.deepEqual(await rect(me.window("library")), left);
  await me.close();
});

journey("whoever writes at once loses no letter, and an old answer takes no keyboard away", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  const field = me.inside("library").getByLabel("Write here");
  await field.click();
  server.late = 400;
  // A quick person needs this long from one key to the next.
  const type = async (text) => { await me.page.waitForTimeout(60); await me.page.keyboard.type(text, { delay: 60 }); };
  // From inside an app: what follows is meant for Search, and not for the app.
  await me.page.keyboard.press("Control+Space");
  await type("marx");
  await me.page.keyboard.press("Backspace");
  await type("ket");
  const search = me.cell("search.text");
  await until("Search has every letter", async () => await search.inputValue() === "market");
  assert.equal(await field.inputValue(), "");
  // Closed and opened again before the first answer is here.
  await me.page.keyboard.press("Escape");
  await me.page.keyboard.press("Control+Space");
  await type("wallet");
  await me.page.keyboard.press("Enter");
  await me.window("wallet").waitFor();
  await until("Search is closed", async () => await search.count() === 0);
  // Asked for again while the one of before is still fading out.
  server.late = 10;
  await me.page.keyboard.press("Control+Space");
  await search.waitFor();
  await me.page.waitForTimeout(400);
  // It fades for 130 ms. Here it goes when the test has looked, also on a slow machine.
  await me.frame().evaluate(() => {
    const later = window.setTimeout, held = [];
    window.setTimeout = (work, ms, ...rest) => ms === 130 ? held.push(work) : later.call(window, work, ms, ...rest);
    window.letGo = () => { window.setTimeout = later; held.forEach((work) => work()); };
  });
  await me.page.keyboard.press("Escape");
  await me.desk.locator(".desk-leaving").waitFor({ state: "attached" });
  await me.page.keyboard.press("Control+Space");
  await type("chat");
  await until("the new field has the letters", async () => await search.inputValue() === "chat");
  assert.equal(await me.desk.locator(".desk-leaving").count(), 1, "the one of before was still there");
  await me.frame().evaluate(() => window.letGo());
  assert.equal(await me.desk.locator(".desk-leaving").count(), 0);
  assert.equal(await focusIn(me), "search.text");
  // A scene of before the last letter wants the keyboard elsewhere. It is too late.
  await until("the view has the letters", () => server.view.last.panels[0]?.field?.text === "chat");
  const now = server.view.last;
  await me.frame().evaluate(() => {
    window.went = [];
    document.addEventListener("focusin", (event) => window.went.push(event.target.dataset.id || event.target.className));
  });
  await me.page.evaluate((scene) => window.tellDesk({ type: "home:desk-scene", scene }),
    { ...now, turn: 2, focus: "bar.clock", focus_turn: 2 });
  await me.page.waitForTimeout(300);
  assert.deepEqual(await me.frame().evaluate(() => window.went), [], "the keyboard went nowhere");
  assert.equal(await focusIn(me), "search.text");
  await me.page.keyboard.press("Escape");
  await until("Search is closed again", async () => await search.count() === 0);
  await me.page.waitForTimeout(200);
  server.late = 400;
  // The menu that was opened last has the keyboard, not the button of before.
  await me.cell("bar.home").focus();
  await me.page.keyboard.press("ArrowUp");
  await until("the last item", async () => await focusIn(me) === "home.leave");
  await me.page.keyboard.press("Escape");
  await me.cell("bar.home").focus();
  await me.page.keyboard.press("ArrowDown");
  await me.page.waitForTimeout(900);
  assert.match(await focusIn(me), /^home\./);
  await me.close();
});

journey("F6 goes from part to part, also out of an app, and Overview has the arrows", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  for (const app of ["library", "wallet"]) {
    await me.dock(`dock.app.${app}`).click();
    await me.window(app).waitFor();
  }
  await until("the app has the keyboard", async () => (await focusIn(me)).includes("window-frame"));
  await me.page.keyboard.press("F6");
  await until("F6 inside the app leads to the Dock", async () => (await focusIn(me)).startsWith("dock."));
  // The part remembers its last place. The arrows go on from there.
  assert.equal(await focusIn(me), "dock.app.wallet");
  await me.page.keyboard.press("ArrowRight");
  await until("an arrow goes on in the Dock", async () => (await focusIn(me)) === "dock.app.marketplace");
  await me.page.keyboard.press("Shift+F6");
  await until("and back into the app", async () => (await focusIn(me)).includes("window-frame"));
  // The bar opens its menu on the last item with Up.
  await me.cell("bar.home").focus();
  await me.page.keyboard.press("ArrowUp");
  await until("the last item has the keyboard", async () => (await focusIn(me)) === "home.leave");
  await me.page.keyboard.press("Escape");
  await me.desk.locator(".desktop-shortcuts").focus();
  await me.page.keyboard.press("F3");
  const chosen = () => me.desk.locator(".window.desk-tile[data-chosen]").getAttribute("data-target");
  await until("the front window is chosen", async () => (await chosen()) === "wallet");
  await me.page.keyboard.press("ArrowLeft");
  await until("the other one", async () => (await chosen()) === "library");
  await me.shot("overview-keys");
  await me.page.keyboard.press("Enter");
  await until("Enter goes there", async () => (await front(me)) === "Library");
  await me.close();
});

journey("a window is moved with the keys", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  const window = me.window("library");
  await window.waitFor();
  await window.locator(".window-head-draggable").dblclick();
  await until("it fills the desktop", async () => await window.getAttribute("data-placed") === "maximized");
  await window.locator(".window-head-draggable").dblclick();
  await until("and is free again", async () => await window.getAttribute("data-placed") === "free");
  const before = await rect(window);
  await me.cell("bar.menu.1").click();
  await me.desk.getByRole("menuitem", { name: "Move", exact: true }).click();
  const line = me.desk.locator(".arrange-line");
  await line.getByText("Arrow keys move").waitFor();
  await until("the window has the keyboard, not its app", async () => (await focusIn(me)).startsWith("w"));
  await me.page.keyboard.press("ArrowRight");
  await until("it moved", async () => (await rect(window)).x === before.x + 24);
  await me.shot("moving");
  await me.page.keyboard.press("Escape");
  await until("Escape puts it back", async () => (await rect(window)).x === before.x && await line.isHidden());
  await me.close();
});

// -- edges, languages --------------------------------------------------------

journey("two quick presses on a switch reach Home in their order", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.cell("bar.status").click();
  await me.page.evaluate(() => { window.held = new Promise((done) => { window.goOn = done; }); });
  const looks = () => me.page.evaluate(() => window.asked.filter(([kind]) => kind === "home:ui-preference").map(([, key, value]) => `${key}:${value}`));
  await me.cell("status.sounds").click();
  await until("Home hears of the first", async () => (await looks()).length === 1);
  await me.cell("status.sounds").click();
  await me.page.waitForTimeout(400);
  assert.deepEqual(await looks(), ["sounds:on"], "the second waits for the answer");
  await me.page.evaluate(() => window.goOn());
  await until("then the second goes", async () => (await looks()).join() === "sounds:on,sounds:off");
  await me.close();
});

journey("Wallet comes in at the right edge and goes with the pointer", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.wallet").waitFor();
  const rail = me.desk.locator('.desk-rail[data-rail="wallet"][data-shown="true"]');
  await me.page.mouse.move(700, 300);
  await me.page.mouse.move(1278, 300, { steps: 4 });
  await rail.waitFor();
  await me.page.mouse.move(400, 300, { steps: 4 });
  await until("it goes", async () => await rail.count() === 0);
  await me.close();
});

journey("the desktop speaks German, and names stay as they are", async (server) => {
  answered(server);
  server.home.summary.appearance = { ...server.home.summary.appearance, language: "de" };
  server.home.summary.identity.profile.display_name = "Lock Screen";
  const me = await open(server, DESK);
  await me.dock("dock.bin").locator(".taskbar-item-name").getByText("Papierkorb").waitFor();
  // Home's own apps have a German name, in the Dock as in their windows.
  await me.dock("dock.app.library").locator(".taskbar-item-name").getByText("Bibliothek").waitFor();
  await me.dock("dock.app.marketplace").click();
  await me.window("marketplace").locator(".window-head-title").getByText("Marktplatz").waitFor({ state: "attached" });
  await me.window("marketplace").locator('[data-action="close"]').click();
  await until("Marktplatz is closed", async () => await me.window("marketplace").count() === 0);
  await me.cell("bar.home").click();
  const menu = me.desk.locator('.desk-panel[role="menu"]');
  await menu.getByText("Bildschirm sperren").waitFor();
  await menu.getByText("Lock Screen").waitFor();
  assert.equal(await menu.getByText("Angemeldet als").count(), 1);
  await me.shot("german-menu");
  await me.page.keyboard.press("Escape");
  await me.cell("bar.status").click();
  const words = await me.desk.locator('.desk-panel[data-kind="status"]').innerText();
  for (const english of ["Appearance", "Attention", "Desktop Icons", "Signed in as", "Approvals"]) assert.ok(!words.includes(english), `${english}: ${words}`);
  const choices = me.desk.locator('.desk-part[data-shape="segments"] .desk-cell-label');
  for (const lines of await choices.evaluateAll((labels) => labels.map((label) => label.getClientRects().length))) assert.equal(lines, 1, "a word of a choice stays whole");
  const heights = await me.desk.locator('.desk-part[data-shape="segments"] .desk-cell').evaluateAll((cells) => cells.map((cell) => cell.getBoundingClientRect().height));
  assert.ok(Math.max(...heights) < 40, `one line for each choice: ${heights}`);
  await me.shot("german-status");
  await me.close();
});

journey("an app in Home's panel lies on top and closes first", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  const said = (type) => me.page.evaluate((name) => window.asked.filter(([kind]) => kind === name).length, type);
  await me.page.evaluate(() => window.command({ command: "covered", covered: true }));
  await until("the apps below take no press", async () => await me.desk.locator("body").getAttribute("data-home-panel") === "over");
  await me.desk.locator(".desktop-shortcuts").focus();
  await me.page.keyboard.press("Escape");
  await until("Escape closes the panel", async () => await said("home:dismiss-v2-frame") === 1);
  await me.dock("dock.app.wallet").click();
  await me.window("wallet").waitFor();
  await until("what the person opens comes in front of it", async () => await said("home:step-in-front") >= 1);
  await me.close();
});

journey("the page of the Assistant hears when its room opens and when it goes", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  // Without these words the page keeps its room and its box for writing to itself, and the person sees nothing.
  const page = me.desk.frameLocator('[data-rail="room"] iframe');
  const heard = async () => (await page.locator(".heard").allInnerTexts()).filter((type) => type.startsWith("home-agent:"));
  const opened = ["home-agent:open", "home-agent:shelf-handover"];
  await me.dock("dock.assistant").click();
  await until("it opens its room", async () => JSON.stringify(await heard()) === JSON.stringify(opened));
  await me.page.keyboard.press("Escape");
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await until("it puts the room away", async () => (await heard()).at(-1) === "home-agent:close");
  await me.dock("dock.assistant").click();
  await until("it opens it again", async () => JSON.stringify((await heard()).slice(-2)) === JSON.stringify(opened));
  await me.close();
});

journey("a window says which app is coming until it is there", async (server) => {
  answered(server);
  let go;
  server.launch = (app) => (app === "library" ? new Promise((done) => { go = done; }) : undefined);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").click();
  const mark = me.window("library").locator(".window-opening-mark");
  await mark.waitFor();
  // Its picture moves without an end, so nobody waits for its rest.
  const box = await rect(me.window("library"));
  const at = await mark.boundingBox();
  assert.ok(Math.abs(at.x + at.width / 2 - box.x - box.w / 2) < 30 && at.width > 40, JSON.stringify({ at, box }));
  assert.equal(await mark.evaluate((node) => node.childElementCount > 0), true, "it is the picture of Library");
  await me.window("library").getByText("still opening").waitFor();
  await me.shot("opening");
  go();
  await mark.waitFor({ state: "hidden" });
  assert.equal(await me.window("library").getByText("still opening").count(), 0);
  await me.close();
});

journey("a press in the Dock brings an app that was behind, also when it comes forward by itself at that moment", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  const front = async (app) => /window-active/.test(await me.window(app).getAttribute("class")) && await me.window(app).isVisible();
  const icon = me.dock("dock.app.marketplace");
  const goBehind = async () => {
    await me.dock("dock.app.library").click();
    await until("Library is in front", () => front("library"));
    // What has just come counts as behind for a moment.
    await me.page.waitForTimeout(400);
  };
  await icon.click();
  await until("Marketplace is there", () => front("marketplace"));
  await goBehind();
  // Home asks for it, and the picture of that comes only after the press.
  server.late = 500;
  await me.page.evaluate(() => window.command({ command: "open-target", target: "marketplace", query: {} }));
  await icon.click();
  server.late = 0;
  await until("the desktop has heard both", async () => (await front("marketplace")));
  await me.page.waitForTimeout(700);
  assert.equal(await front("marketplace"), true, "it stays in front");
  // It comes while the finger is down.
  await goBehind();
  const box = await icon.boundingBox();
  await me.page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await me.page.mouse.down();
  await me.page.evaluate(() => window.command({ command: "open-target", target: "marketplace", query: {} }));
  await until("it has come", () => front("marketplace"));
  await me.page.waitForTimeout(400);
  await me.page.mouse.up();
  await me.page.waitForTimeout(300);
  assert.equal(await front("marketplace"), true, "the press meant to bring it");
  // It comes a blink before the press. Nobody is quick enough to have seen that.
  await goBehind();
  const pressed = icon.evaluate(async (node) => {
    const window = () => document.querySelector('section.window[data-target="marketplace"]');
    while (!window().classList.contains("window-active")) await new Promise((next) => requestAnimationFrame(next));
    node.click();
  });
  await me.page.evaluate(() => window.command({ command: "open-target", target: "marketplace", query: {} }));
  await pressed;
  await me.page.waitForTimeout(400);
  assert.equal(await front("marketplace"), true, "the press was meant for the app behind");
  // Who sees it in front puts it away.
  await me.page.waitForTimeout(300);
  await icon.click();
  await until("it is put away", async () => !await me.window("marketplace").isVisible());
  await me.close();
});

journey("two quick presses in the Dock open one window and leave it there", async (server) => {
  answered(server);
  const me = await open(server, DESK);
  await me.dock("dock.app.library").dblclick();
  await me.window("library").waitFor();
  await me.page.waitForTimeout(400);
  assert.equal(await me.window("library").count(), 1);
  await me.close();
});

// -- a phone -----------------------------------------------------------------

const touch = async (me, type, x, y) => {
  me.touching ||= await me.context.newCDPSession(me.page);
  await me.touching.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y }] });
};
const swipe = async (me, from, to) => {
  await touch(me, "touchStart", from.x, from.y);
  for (let step = 1; step <= 6; step += 1) {
    await touch(me, "touchMove", from.x + (to.x - from.x) * step / 6, from.y + (to.y - from.y) * step / 6);
    await me.page.waitForTimeout(16);
  }
  await touch(me, "touchEnd");
};

journey("the way back of a phone goes one step at a time and then leaves Home", async (server) => {
  answered(server);
  const me = await open(server, PHONE);
  await me.desk.locator(".phone-home-app", { hasText: "Marketplace" }).or(me.dock("dock.app.marketplace")).first().tap();
  await me.window("marketplace").waitFor();
  // A panel of Home that lies on top closes first, and nothing below it.
  await me.page.evaluate(() => window.command({ command: "covered", covered: true }));
  await until("the panel is known", async () => await me.desk.locator("body").getAttribute("data-covered") === "true");
  await me.frame().evaluate(() => history.back());
  await until("Home closes its panel", () => me.page.evaluate(() => window.asked.some(([kind]) => kind === "home:dismiss-v2-frame")));
  assert.equal(await me.window("marketplace").count(), 1);
  await me.page.evaluate(() => window.command({ command: "covered", covered: false }));
  await me.desk.locator(".phone-dock-handle").tap();
  await me.dock("dock.app.library").tap();
  await until("Library is in front", async () => await me.window("library").count() === 1);
  await me.frame().evaluate(() => history.back());
  await until("only Library went", async () => await me.window("library").count() === 0 && await me.window("marketplace").count() === 1);
  await me.frame().evaluate(() => history.back());
  await until("then Marketplace", async () => await me.window("marketplace").count() === 0);
  const armed = () => me.frame().evaluate(() => history.state?.elastosStage === true);
  assert.equal(await armed(), true);
  // Nothing is open any more: the next one leads out of Home.
  await me.frame().evaluate(() => history.back());
  await until("nothing holds the person", async () => !(await armed()));
  await me.close();
});

journey("a finger on a tablet meets the right button of a window", async (server) => {
  answered(server);
  const me = await open(server, { viewport: { width: 1024, height: 768 }, hasTouch: true, isMobile: true });
  await me.dock("dock.app.wallet").tap();
  await me.window("wallet").waitFor();
  const hit = await me.window("wallet").locator(".window-action-btn").evaluateAll((buttons) => buttons.map((button) => {
    const { x, y, width, height } = button.getBoundingClientRect();
    // As far as a finger may miss it to each side.
    return [[-20, 0], [20, 0], [0, 18]].every(([dx, dy]) => document.elementFromPoint(x + width / 2 + dx, y + height / 2 + dy)?.closest("button") === button);
  }));
  assert.deepEqual(hit, [true, true, true]);
  await me.shot("tablet");
  await me.close();
});

journey("a phone shows all windows from the title bar, and a sheet goes with its handle", async (server) => {
  answered(server);
  const me = await open(server, PHONE);
  await me.dock("dock.app.library").tap();
  await me.window("library").waitFor();
  await me.page.waitForTimeout(300);
  await swipe(me, { x: 200, y: 66 }, { x: 200, y: 260 });
  await me.desk.locator(".window.desk-tile").first().waitFor();
  await me.page.waitForTimeout(300);
  const close = await rect(me.desk.locator('.window.desk-tile [data-action="close"]'));
  assert.ok(close.w >= 20 && close.h >= 20, `a finger can hit it: ${JSON.stringify(close)}`);
  const spaces = await rect(me.desk.locator('.desk-panel[data-kind="overview"]'));
  const tile = await rect(me.desk.locator(".window.desk-tile").first());
  assert.ok(tile.y >= spaces.y + spaces.h, `the spaces stand above the windows: ${JSON.stringify({ spaces, tile })}`);
  await me.shot("phone-overview");
  await me.desk.locator(".window.desk-tile").first().tap({ position: { x: 80, y: 120 } });
  await until("the window is back", async () => await me.desk.locator(".window.desk-tile").count() === 0);
  await rect(me.window("library"));
  await me.page.waitForTimeout(300);
  // A quick flick, and a tap at once. The browser gives no click for that one.
  for (let y = 66; y <= 266; y += 25) await touch(me, y === 66 ? "touchStart" : "touchMove", 200, y);
  await touch(me, "touchEnd");
  await me.desk.locator(".window.desk-tile").first().waitFor();
  await touch(me, "touchStart", 195, 400);
  await touch(me, "touchEnd");
  await until("one tap is enough", async () => await me.desk.locator(".window.desk-tile").count() === 0, { ms: 2500 });
  await me.cell("bar.search").tap();
  await me.desk.locator('.desk-panel[data-kind="search"] .sheet-handle').tap();
  await until("the sheet is gone", async () => await me.desk.locator('.desk-panel[data-kind="search"]').count() === 0);
  await me.close();
});

journey("a name of two lines is whole on the start screen, also below a reminder", async (server) => {
  answered(server);
  server.home.summary.identity.recovery_readiness = { schema: "elastos.recovery.readiness/v1", status: "setup_required", reason: "recovery_kit_missing" };
  const title = "Nonogram Advance";
  server.home.summary.targets.push({ ...server.home.summary.targets.find((app) => app.target === "marketplace"), target: "nonogram", title });
  const me = await open(server, PHONE);
  await me.desk.locator(".home-reminder").getByText("Save your Recovery Kit").first().waitFor();
  const tile = me.desk.locator(".phone-home-app", { hasText: title });
  await tile.waitFor();
  await until("the grid has the room that is left", () => tile.locator(".phone-home-title").evaluate((name) => {
    const whole = document.createRange();
    whole.selectNodeContents(name);
    const cell = name.closest(".phone-home-app").getBoundingClientRect();
    return whole.getBoundingClientRect().height >= 28 && name.getBoundingClientRect().height >= whole.getBoundingClientRect().height - 1
      && name.getBoundingClientRect().bottom <= cell.bottom + 1;
  }));
  await me.close();
});

journey("a held tile shows its menu, and goes along when the finger moves on", async (server) => {
  answered(server, { taskbar: ["library"] });
  const me = await open(server, PHONE);
  const tile = (name) => me.desk.locator(".phone-home-app", { hasText: name });
  await tile("Marketplace").waitFor();
  const order = () => me.desk.locator(".phone-home-app .phone-home-title").allInnerTexts();
  const first = await order();
  const from = await rect(tile(first[0]));
  const to = await rect(tile(first[2]));
  const middle = (box) => ({ x: box.x + box.w / 2, y: box.y + box.h / 2 });
  await touch(me, "touchStart", middle(from).x, middle(from).y);
  await me.desk.locator('.desk-panel[role="menu"]').waitFor();
  await me.shot("phone-held");
  const [a, b] = [middle(from), { x: to.x + to.w - 4, y: middle(to).y }];
  for (let step = 1; step <= 8; step += 1) {
    await touch(me, "touchMove", a.x + (b.x - a.x) * step / 8, a.y + (b.y - a.y) * step / 8);
    await me.page.waitForTimeout(40);
  }
  await until("the tiles can be moved", async () => await me.desk.locator(".desk-home[data-editing]").count() === 1);
  await touch(me, "touchEnd");
  await until("it lies in its new place", async () => (await order())[2] === first[0], { seen: order });
  await until("which is written down", () => server.home.state.layout.homePages?.[0]?.length > 0);
  await me.close();
});

journey("what Home asks for before the desktop is there, or while its view starts again, opens once", async (server) => {
  answered(server);
  // A link or a notice of Home can come at any moment.
  const me = await open(server, DESK, { query: "?early=library" });
  await me.window("library").waitFor();
  const ask = (target) => me.page.evaluate((target) => window.command({ command: "open-target", target, query: {} }), target);
  let starts = 0;
  server.starting = async () => {
    starts += 1;
    // The view has ended and the new one is not there yet, for some tries of the page.
    await ask("system");
    await me.page.waitForTimeout(1200);
  };
  server.view.stop();
  await ask("marketplace");
  const all = ["library", "marketplace", "system"];
  await until("the view is back with every window", async () => (await shownApps(me)).join() === all.join(), { ms: 40_000, seen: () => shownApps(me) });
  await me.page.waitForTimeout(700);
  assert.deepEqual(await shownApps(me), all);
  assert.deepEqual(server.loads.map((address) => address.split("?")[0]).filter((app) => all.includes(app)).sort(), all);
  assert.equal(starts, 1);
  await me.close();
});

// The person of scripts/lib/journey.mjs, who walks through the installed Homes, on this desktop.
for (const [size, options] of Object.entries({ desk: DESK, phone: PHONE })) {
  journey(`the person of the installed journeys finds Inbox and reads why an app did not open, on a ${size}`, async (server) => {
    answered(server);
    const full = "Your Home has no room for one more app.";
    server.launch = (app) => (["library", "assistant"].includes(app) ? full : "");
    const me = await open(server, options, { quiet: [/no room for one more app/] });
    const pictures = await mkdtemp(join(tmpdir(), "home-desk-person-"));
    const ann = new Person("Ann", new URL(server.url).origin, size, me.context, me.page, pictures);
    Object.assign(ann, { newDesk: true, desktop: async () => me.frame() });
    try {
      const inbox = await ann.inbox();
      await inbox.getByRole("heading", { name: "inbox" }).waitFor();
      assert.equal(await ann.inbox(), inbox, "an Inbox that is open stays open");
      await ann.closeInbox();
      assert.equal(await me.desk.locator('[data-rail="inbox"][data-shown="true"]').count(), 0, "Inbox is closed");
      for (const app of ["library", "assistant"]) {
        const began = Date.now();
        const why = await ann.tryIcon(app);
        assert.ok(why?.includes(full), `${app}: ${why}`);
        assert.ok(Date.now() - began < 30_000, `${app}: the refusal is read when it comes`);
      }
      // What was refused stands in nobody's way: the next app opens.
      await ann.press("wallet");
      await me.desk.locator('[data-target="wallet"] iframe:visible, [data-rail="wallet"][data-shown="true"] iframe').first().waitFor();
    } finally {
      await rm(pictures, { recursive: true });
    }
    await me.close();
  });
}

// After an update both windows of System come back: the app, and Home's own page before it.
for (const [size, options] of Object.entries({ desk: DESK, phone: PHONE })) {
  journey(`System comes in front of Home's own page for it, and both close, on a ${size}`, async (server) => {
    answered(server);
    server.home.summary.targets.find((one) => one.target === "system").app = "system-app";
    const both = [kept("system", { active: false }), kept("system", { query: { view: "page" } })];
    server.home.state.session = { browser_context_id: MINE, windows: both, desktops: [], active_stage: "desktop", space_order: [] };
    const me = await open(server, options);
    const ann = new Person("Ann", new URL(server.url).origin, size, me.context, me.page, "");
    Object.assign(ann, { newDesk: true, desktop: async () => me.frame() });
    const page = me.window("system").locator('[data-frame="settings"]'), app = me.window("system").locator("iframe");
    await page.waitFor();
    await app.waitFor();
    await until("Home's own page is in front", () => page.evaluate((node) => !!node.closest(".window-active")));
    const names = await me.desk.locator('.window[data-target="system"]').evaluateAll(nodes =>
      nodes.map(node => node.getAttribute("aria-label")).sort());
    assert.deepEqual(names, ["System", "This Home"]);
    const active = me.desk.locator('.window-active[data-target="system"]');
    assert.equal(await active.getAttribute("aria-label"), "This Home");
    await me.cell("bar.home").click();
    await me.cell("home.settings").click();
    const system = await systemInFront(me.frame());
    await system.getByRole("textbox", { name: "Write here" }).click();
    assert.equal(await active.getAttribute("aria-label"), "System");
    assert.equal(await page.count(), 1, "Home's own page stays open behind it");
    // The person goes through the app, as on an installed Home, and stands in Home's own page. It is loaded slowly.
    await me.page.exposeFunction("toHome", (query) => me.page.evaluate((query) => window.command({ command: "open-target", target: "system", query }), query));
    for (const [section, says] of [["about", "asked: navigate"], ["updates", "system"]]) {
      server.opening = () => new Promise((done) => setTimeout(done, 1500));
      const there = await ann.system(section);
      assert.equal(await there.evaluate(() => document.querySelector("h1").textContent), says);
      await there.locator('button[data-settings="about"]').click();
    }
    assert.deepEqual(await shownApps(me), ["system", "system"]);
    // Focus changes the stacking order. The first window in the document now covers the last.
    await me.cell("bar.home").click();
    await me.cell("home.settings").click();
    await until("the app is in front", () => app.evaluate(node => !!node.closest(".window-active")));
    await ann.close("system");
    assert.deepEqual(await shownApps(me), []);
    await me.close();
  });
}

const wanted = process.argv.slice(2).join(" ");
let red = 0;
for (const [name, run] of journeys.filter(([name]) => name.includes(wanted))) {
  const server = await serve();
  try {
    await run(server);
    console.log(`ok ${name}`);
  } catch (error) {
    // Only Chromium lets a test move a finger.
    if (ENGINE !== "chromium" && /CDP session is only available/.test(error.message)) {
      console.log(`left out in ${ENGINE}: ${name}`);
      continue;
    }
    red += 1;
    console.log(`not ok ${name}\n${error.stack || error}`);
  } finally {
    await server.close();
  }
}
await endBrowser();
assert.equal(red, 0, `${red} journeys failed`);
