import assert from "node:assert/strict";
import test from "node:test";
import { savedLayout, startHome } from "./lib/home-desktop-fixture.mjs";

// What a person meets on Home's desktop, in a real browser (see
// lib/home-desktop-fixture.mjs).
const options = { timeout: 60000 };
const DRAFT = "half written message";
/** Where a node stands once its motion has ended. */
const box = (locator) => locator.evaluate(async (node) => {
  const moving = () => node.getAnimations().filter(({ playState }) => playState !== "finished");
  while (moving().length) await Promise.allSettled(moving().map(({ finished }) => finished));
  const { left, top, right, bottom } = node.getBoundingClientRect();
  return { left, top, right, bottom };
});

test("Overview keeps a fullscreen app and what was typed in it", options, async (t) => {
  const home = await startHome(t);
  const { page, desktop, open, overview, press, textIn, windowOf, noErrors } = await home.visit();
  await (await open("people")).locator("textarea").fill(DRAFT);
  await press("people", "maximize");
  await desktop.locator("body.stage-active:not(.stage-fullscreen-zoom)").waitFor();

  await overview();
  const first = desktop.locator('.mission-space-thumb[data-space-id="desktop"]');
  await first.click();
  await desktop.locator('.mission-space-thumb[data-space-id="desktop"][aria-selected="true"]').waitFor();
  await page.keyboard.press("Escape");
  await desktop.locator("body:not(.expose-active)").waitFor();
  assert.equal(await textIn("people"), DRAFT);
  assert.equal(home.loads.people, 1, "the app's page loaded once");
  assert.equal(await windowOf("people").isVisible(), true);
  assert.deepEqual(await box(windowOf("people")), { left: 0, top: 0, right: 1440, bottom: 900 }, "the app fills the screen again");
  await noErrors();
});

test("dragging a window onto the Spaces bar keeps the app and what was typed in it", options, async (t) => {
  const home = await startHome(t);
  const { page, desktop, open, overview, textIn, windowOf, noErrors } = await home.visit();
  await (await open("people")).locator("textarea").fill(DRAFT);
  await overview();
  await windowOf("people").hover(); // waits until the card stands still
  const card = await box(windowOf("people"));
  const x = (card.left + card.right) / 2;
  await page.mouse.move(x, (card.top + card.bottom) / 2);
  await page.mouse.down();
  await page.mouse.move(x, card.top - 40, { steps: 6 });
  await page.mouse.move(1000, 70, { steps: 8 });
  await page.mouse.up();
  const space = desktop.locator('.mission-space-thumb:not([data-space-id="desktop"]):not(.mission-space-ghost)');
  await space.waitFor();
  assert.equal(await space.locator(".mission-space-mini-head").innerText(), "People", "the bar shows which app it is");
  await space.click(); // show it
  await desktop.locator('.window[data-target="people"].expose-card').waitFor();
  await space.click(); // enter it
  await desktop.locator("body.stage-active:not(.expose-active)").waitFor();
  assert.equal(await textIn("people"), DRAFT);
  assert.equal(home.loads.people, 1, "the app's page loaded once");
  await noErrors();
});

test("the way back to Home stands in the Assistant's room while it opens and when it cannot", options, async (t) => {
  let answer;
  const held = new Promise((resolve) => { answer = resolve; });
  const refused = [503, { error: "runtime_unavailable" }];
  const answers = [held, Promise.resolve(refused)];
  const home = await startHome(t, { launch: async (target) => target === "assistant" ? answers.shift() || refused : null });
  const { page, desktop, noErrors } = await home.visit();
  const enter = async () => {
    await desktop.locator("#assistant-toggle").click();
    await desktop.locator("body.stage-agent").waitFor(); // the room is up and the bar and Dock are gone
  };
  const back = async (how) => {
    await desktop.locator("body.stage-desktop:not(.assistant-space-active)").waitFor();
    // Pressable again: the bar and the Dock both take a click.
    await desktop.locator("#toolbar-inbox").click({ trial: true });
    await desktop.locator("#assistant-toggle").click({ trial: true });
    assert.equal(await desktop.locator("#assistant-space").isVisible(), false, how);
  };
  const button = desktop.getByRole("button", { name: "Back to Home" });

  await enter();
  await button.click();
  await back("the button, while the Assistant opens");
  await enter();
  await page.keyboard.press("Escape");
  await back("Escape, while the Assistant opens");
  await enter();
  answer(refused);
  const told = desktop.locator("#assistant-space-error-detail");
  await told.waitFor();
  assert.equal(await told.innerText(), "Home could not reach Runtime. Open Home again.");
  assert.equal(await button.count(), 1, "one way back, not two");
  await button.click();
  await back("the button, after a refusal");
  await enter();
  await told.waitFor();
  await page.keyboard.press("Escape");
  await back("Escape, after a refusal");
  await noErrors();
});

test("Enter and Space press the button that has the focus, not the selected icon", options, async (t) => {
  const home = await startHome(t, { layout: savedLayout({ system: { x: 200, y: 100 } }) });
  const { page, desktop, dock, press, windowOf, noErrors } = await home.visit();
  const icon = desktop.locator('.desktop-shortcut[data-target="system"]');
  await icon.click();
  await desktop.locator('.desktop-shortcut[data-target="system"][aria-selected="true"]').waitFor();
  await desktop.locator("#toolbar-inbox").focus();
  await page.keyboard.press("Enter");
  await desktop.locator("#inbox-rail").waitFor();
  assert.equal(await windowOf("system").count(), 0, "Enter on Inbox opened the selected icon");
  await dock("library").focus();
  await page.keyboard.press("Space");
  await windowOf("library").waitFor();
  assert.equal(await windowOf("system").count(), 0, "Space on Library opened the selected icon");
  // The icon itself still opens with Enter.
  await press("library", "close");
  await windowOf("library").waitFor({ state: "detached" });
  await icon.focus();
  await page.keyboard.press("Enter");
  await windowOf("system").waitFor();
  await noErrors();
});

test("on an empty second Desktop the bar is Home's and the first app stays open", options, async (t) => {
  const home = await startHome(t);
  const { page, desktop, dock, open, overview, textIn, windowOf, noErrors } = await home.visit();
  await (await open("people")).locator("textarea").fill(DRAFT);
  await overview();
  await desktop.locator(".mission-space-add").click();
  const second = desktop.locator('.mission-space-thumb[aria-selected="true"]:not([data-space-id="desktop"])');
  await second.click();
  await desktop.locator('body:not(.expose-active):not([data-active-stage="desktop"])').waitFor();
  assert.equal(await desktop.locator("#toolbar-active-title").innerText(), "Home");
  assert.equal(await desktop.locator(".toolbar-menu-item").count(), 0, "no Close Window for a window nobody sees");
  await desktop.locator("#toolbar-home").focus();
  await page.keyboard.press("Control+w");
  await dock("people").click(); // one click shows it
  await desktop.locator('body[data-active-stage="desktop"]').waitFor();
  await windowOf("people").waitFor();
  assert.equal(await textIn("people"), DRAFT);
  assert.equal(await desktop.locator("#toolbar-active-title").innerText(), "People");
  await noErrors();
});

const ICONS = { system: { x: 1200, y: 12 }, people: { x: 1000, y: 12 }, library: { x: 1200, y: 220 }, marketplace: { x: 1000, y: 220 } };

test("a smaller window and a look on the phone leave the saved icon places alone", options, async (t) => {
  const home = await startHome(t, { layout: savedLayout(ICONS) });
  const { page, desktop, noErrors } = await home.visit();
  const places = () => desktop.locator(".desktop-shortcut").evaluateAll((nodes) => Object.fromEntries(nodes
    .map((node) => [node.dataset.target, { x: parseFloat(node.style.left), y: parseFloat(node.style.top) }])));
  const savedIcons = () => home.saved.filter((patch) => patch.layout).map((patch) => patch.layout.desktop);
  // Every resize ends with a save of the open windows: when that has arrived, an icon save has too.
  const resize = async (width) => {
    const before = home.saved.filter((patch) => patch.session).length;
    await page.setViewportSize({ width, height: 900 });
    while (home.saved.filter((patch) => patch.session).length === before) await page.waitForResponse(/home\/state/);
  };
  assert.deepEqual(await places(), ICONS);
  await resize(900);
  const narrow = Object.values(await places());
  assert.equal(narrow.every(({ x }) => x >= 0 && x + 92 <= 900), true, "every icon is on the smaller screen");
  for (const [index, a] of narrow.entries()) {
    for (const b of narrow.slice(index + 1)) {
      assert.equal(Math.abs(a.x - b.x) >= 92 || Math.abs(a.y - b.y) >= 98, true, "no icon hides another");
    }
  }
  assert.deepEqual(savedIcons(), [], "a resize saves no icon places");
  // What the person moves while the screen is small is theirs, and nothing else moves with it.
  const icon = await box(desktop.locator('.desktop-shortcut[data-target="library"]'));
  await page.mouse.move(icon.left + 40, icon.top + 40);
  await page.mouse.down();
  await page.mouse.move(icon.left - 200, icon.top + 300, { steps: 8 });
  const dropped = page.waitForRequest((request) => request.postData()?.includes('"desktop"'));
  await page.mouse.up();
  const moved = JSON.parse((await dropped).postData()).layout.desktop;
  assert.notDeepEqual(moved.library, ICONS.library);
  assert.deepEqual({ ...moved, library: ICONS.library }, ICONS, "only the moved icon has a new place");
  await resize(1440);
  assert.deepEqual(await places(), moved, "on the wide screen every other icon is back where it was");
  await noErrors();

  home.saved.length = 0;
  const phone = await home.visit({ viewport: { width: 390, height: 844 }, phone: true });
  while (!home.saved.some((patch) => patch.session)) await phone.page.waitForResponse(/home\/state/);
  assert.deepEqual(savedIcons(), [], "opening Home on a phone saves no icon places");
  await noErrors();
});

test("windows come back inside when the screen gets smaller", options, async (t) => {
  const home = await startHome(t);
  const { page, desktop, dock, open, press, windowOf, noErrors } = await home.visit({ viewport: { width: 1600, height: 900 } });
  await open("system");
  await page.keyboard.press("Control+Alt+ArrowRight"); // docked at the right edge
  await desktop.locator('.window[data-target="system"][data-snap="right"]').waitFor();
  await open("library");
  await press("library", "maximize");
  await desktop.locator("body.stage-active:not(.stage-fullscreen-zoom)").waitFor();
  await press("library", "maximize");
  await desktop.locator("body.stage-desktop:not(.stage-fullscreen-zoom)").waitFor();
  await open("people");
  const drag = async (target, x, y) => {
    const head = await box(windowOf(target).locator(".window-head"));
    await page.mouse.move(head.right - 20, head.top + 20);
    await page.mouse.down();
    await page.mouse.move(x, y, { steps: 8 });
    await page.mouse.up();
  };
  await windowOf("people").locator(".window-head").hover();
  await drag("people", 1540, 200);
  const wide = await box(windowOf("people"));
  assert.ok(wide.left > 400, "the window stands at the far right");

  await page.setViewportSize({ width: 1000, height: 800 });
  await desktop.waitForFunction(() => innerWidth === 1000 && [...document.querySelectorAll(".window")]
    .every((node) => { const { left, right } = node.getBoundingClientRect(); return left >= 0 && right <= 1000; }));
  for (const target of ["people", "library", "system"]) {
    const head = await box(windowOf(target).locator(".window-head"));
    assert.ok(head.left >= 0 && head.right <= 1000 && head.top >= 0 && head.top < 700, `${target}: the whole title bar is on screen`);
  }
  await dock("library").click();
  await desktop.locator('.window[data-target="library"].window-active').waitFor();
  // Even a window that stands outside is focused without sliding the desktop.
  await windowOf("people").evaluate((node) => { node.style.left = "1500px"; });
  await dock("people").click();
  await desktop.locator('.window[data-target="people"].window-active').waitFor();
  assert.equal(await desktop.evaluate(() => document.activeElement.closest(".window")?.dataset.target), "people");
  assert.deepEqual(await desktop.evaluate(() => [...document.querySelectorAll("*")]
    .filter((node) => node.scrollLeft || node.scrollTop).map((node) => node.id || node.className || node.tagName)), [], "the desktop itself did not slide");
  await noErrors();
});

test("notification history shows when a thing happened, and what was cleared stays away", options, async (t) => {
  const home = await startHome(t);
  const { desktop, refresh, noErrors } = await home.visit();
  const now = Math.floor(Date.now() / 1000);
  const message = (created_at) => ({ id: "direct-message:anna", kind: "direct_message", title: "New message from Anna", body: "",
    severity: "attention", read: false, created_at, source_app: "chat-room", action_ref: { app: "chat-room", action_id: "chat-open-direct:anna" } });
  const say = (attention_count, ...entries) => refresh({ unread_count: attention_count, attention_count, entries });
  const list = desktop.locator("#notification-center-list");
  const sections = () => list.locator(".notification-center-section").allInnerTexts();
  const times = () => list.locator(".notification-center-item-time").allInnerTexts();
  const expected = (seconds, format) => desktop.evaluate(([at, options]) =>
    new Intl.DateTimeFormat([], options).format(new Date(at * 1000)), [seconds, format]);

  const old = now - 3 * 86400;
  await say(1, message(old));
  await desktop.locator("#clock").click();
  await list.locator(".notification-center-item").waitFor();
  assert.deepEqual((await sections()).map((text) => text.toLowerCase()), ["earlier"]);
  assert.deepEqual(await times(), [await expected(old, { weekday: "short", hour: "numeric", minute: "2-digit" })]);

  await desktop.locator("#notification-center-clear").click();
  assert.equal(await list.locator(".notification-center-item").count(), 0);
  await say(2, message(old));
  assert.equal(await list.locator(".notification-center-item").count(), 0, "a cleared entry came back");

  // A new message in the same conversation is news again.
  await say(3, message(now), { ...message(now - 20 * 86400), id: "direct-message:ben", title: "New message from Ben" });
  await list.locator(".notification-center-item").first().waitFor();
  assert.deepEqual((await sections()).map((text) => text.toLowerCase()), ["today", "earlier"], "newest first");
  assert.deepEqual(await times(), [await expected(now, { hour: "numeric", minute: "2-digit" }),
    await expected(now - 20 * 86400, { day: "numeric", month: "short", hour: "numeric", minute: "2-digit" })]);
  await noErrors();
});

test("notification history shows no time for what carries none", options, async (t) => {
  const home = await startHome(t);
  const { desktop, refresh, noErrors } = await home.visit();
  const now = Math.floor(Date.now() / 1000);
  const entry = (id, kind, created_at) => ({ id, kind, title: id, body: "", severity: "attention", read: false, created_at,
    source_app: "inbox", action_ref: kind === "installed_apps_unreadable" ? null : { app: "inbox", action_id: `answer:${id}` } });
  const waiting = [entry("Install notes", "provider_install_request", 0), entry("Unreadable list", "installed_apps_unreadable", 0)];
  // More messages than the history keeps.
  const messages = Array.from({ length: 60 }, (_, index) => entry(`Message ${index}`, "direct_message", now - 2 * index * 86400));
  const list = desktop.locator("#notification-center-list");
  const shown = () => list.evaluate((node) => [...node.children].slice(0, 5).map((child) =>
    child.querySelector(".notification-center-item-title")?.textContent || `# ${child.textContent}`));
  const times = () => list.locator(".notification-center-item-time").allInnerTexts();

  await refresh({ unread_count: 2, attention_count: 2, entries: waiting });
  await desktop.locator("#clock").click();
  await list.locator(".notification-center-item").first().waitFor();
  assert.deepEqual(await shown(), ["Install notes", "Unreadable list"], "neither stands under a day");
  assert.deepEqual(await times(), ["", ""]);

  await refresh({ unread_count: 62, attention_count: 62, entries: [...messages, ...waiting] });
  await list.getByText("Message 0", { exact: true }).waitFor();
  assert.deepEqual(await shown(), ["Install notes", "Unreadable list", "# Today", "Message 0", "# Earlier"], "what waits is not lost below");
  assert.deepEqual((await times()).map((text) => text !== "").slice(0, 4), [false, false, true, true]);

  // Once Home knows the time, the history shows it.
  await refresh({ unread_count: 1, attention_count: 1, entries: [entry("Install notes", "provider_install_request", now)] });
  await list.locator(".notification-center-item", { hasText: "Install notes" }).locator(".notification-center-item-time", { hasText: /\d/ }).waitFor();
  assert.equal((await times()).filter((text) => text === "").length, 1);
  await desktop.locator("#notification-center-clear").click();
  await refresh({ unread_count: 2, attention_count: 2, entries: waiting });
  assert.equal(await list.locator(".notification-center-item").count(), 0, "a cleared entry came back");
  await noErrors();
});

test("Status counts what waits for an answer, not messages", options, async (t) => {
  const home = await startHome(t);
  const { desktop, refresh, noErrors } = await home.visit();
  const entry = (id, kind, severity, action_id, read = false) => ({ id, kind, title: kind, body: "", severity, read,
    created_at: 1, source_app: "x", action_ref: action_id ? { app: "x", action_id } : null });
  const news = [
    entry("a", "direct_message", "attention", "chat-open-direct:anna"),
    entry("b", "community_message", "attention", "chat-open-community"),
    entry("c", "service_access_grant", "info", "service-deny-request:1", true),
    entry("d", "installed_apps_unreadable", "attention", ""),
  ];
  const requests = [
    entry("e", "contact_request", "attention", "contact-accept-request:1", true), // seen in Inbox, not answered
    entry("f", "custody_node_request", "attention", "custody-approve-request:1"),
    entry("g", "wallet_approval_request", "attention", "wallet-approve-request:1"),
    entry("h", "capability_request", "info", ""), // an app of this person waits for the owner
  ];
  const approvals = async () => (await desktop.locator("#control-centre-approvals-detail").textContent()).trim();
  await refresh({ unread_count: 2, attention_count: 3, entries: news });
  assert.equal(await approvals(), "None");
  await refresh({ unread_count: 5, attention_count: 6, entries: [...news, ...requests] });
  assert.equal(await approvals(), "4 pending");
  await noErrors();
});

test("the keyboard keeps its place in the Dock when Home has news", options, async (t) => {
  const home = await startHome(t);
  const { desktop, dock, refresh, noErrors } = await home.visit();
  await dock("marketplace").focus();
  await refresh({ unread_count: 1, attention_count: 1, entries: [] });
  assert.equal(await desktop.evaluate(() => document.activeElement.dataset.target), "marketplace");
  await noErrors();
});

test("Alt+Tab switches windows and Space peeks at an icon, as Home's list says", options, async (t) => {
  const home = await startHome(t, { layout: savedLayout({ system: { x: 200, y: 100 } }) });
  const { page, desktop, open, press, windowOf, noErrors } = await home.visit();
  await desktop.locator('.desktop-shortcut[data-target="system"]').click();
  await page.keyboard.press("Space");
  const peek = desktop.locator("#quick-look");
  await peek.waitFor();
  assert.equal(await peek.locator("#quick-look-title").innerText(), "System");
  await page.keyboard.press("Escape");
  await peek.waitFor({ state: "hidden" });
  assert.equal(await windowOf("system").count(), 0, "a peek opens nothing");
  await page.keyboard.press("Space");
  await peek.waitFor();
  await peek.locator("#quick-look-open").focus();
  await page.keyboard.press("Space"); // presses the button in the peek
  await windowOf("system").waitFor();
  await peek.waitFor({ state: "hidden" });

  await open("people");
  await press("people", "maximize"); // on a Space of its own
  await desktop.locator("body.stage-active:not(.stage-fullscreen-zoom)").waitFor();
  const switcher = desktop.locator("#window-switcher");
  const switchWindow = async () => {
    await page.keyboard.down("Alt");
    await page.keyboard.press("Tab");
    await switcher.waitFor();
    const names = await switcher.locator("[role=option]").allInnerTexts();
    await page.keyboard.up("Alt");
    await switcher.waitFor({ state: "hidden" });
    return names.map((name) => name.trim());
  };
  assert.deepEqual(await switchWindow(), ["People", "System"]);
  await desktop.locator('body.stage-desktop:not(.stage-sliding) .window[data-target="system"].window-active').waitFor();
  assert.deepEqual(await switchWindow(), ["System", "People"]);
  await desktop.locator('body.stage-active:not(.stage-sliding) .window[data-target="people"].window-active').waitFor();
  await noErrors();
});
