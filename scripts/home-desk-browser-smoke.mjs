#!/usr/bin/env node
// The New Desktop in a real browser: the page of the desktop, Home's relay and
// the view itself, as they ship (scripts/lib/home-desk-stage.mjs). The view runs
// as a program beside it. HOME_DESK_VIEW can name a copy of the example
// that Cargo builds from this tree.
import assert from "node:assert/strict";
import { drag, endBrowser, open, rect, serve, until } from "./lib/home-desk-stage.mjs";

async function onADesk(server) {
  const me = await open(server, { viewport: { width: 1280, height: 800 } });
  const { page, desk } = me;
  const step = (name) => console.log(`ok desk: ${name}`);

  await until("the Dock has the apps", async () => await desk.locator(".taskbar-item").count() >= 4);
  assert.equal(await me.cell("bar.home").getAttribute("aria-label"), "ElastOS menu");
  await desk.locator(".toolbar-clock-time").filter({ hasText: /\d:\d\d/ }).waitFor();
  await desk.locator(".desktop-shortcut", { hasText: "plan.md" }).waitFor();
  // The first desktop asks what the person would like to do first, once.
  const wishes = desk.locator('.desk-panel[data-kind="welcome"]');
  await wishes.getByText("What would you like to do first?").waitFor();
  assert.equal(await wishes.locator('button[data-id^="wish."]').count(), 4, "three wishes that this Home can grant, and the way out");
  await me.shot("first-question");
  await wishes.getByText("Just look around").click();
  await until("the question is gone", async () => await wishes.count() === 0);
  await until("and does not come again", () => server.home.state.layout?.firstWishDue === false);
  await me.shot("desk");
  // Each item of the Dock says its name below its picture.
  const named = await me.dock("dock.app.library").evaluate((node) => {
    const [name, icon] = [".taskbar-item-name", ".taskbar-icon"].map((part) => node.querySelector(part).getBoundingClientRect());
    return { text: node.querySelector(".taskbar-item-name").textContent, below: name.top >= icon.bottom - 6, seen: name.width > 10 && name.height > 8 };
  });
  assert.deepEqual(named, { text: "Library", below: true, seen: true });
  step("bar, Dock and icons are there");

  // An app in a window, and the window under the pointer.
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await until("the icon under the pointer grows, and its neighbour a little", () => me.dock("dock.app.library").evaluate((item) => {
    const size = (node) => new DOMMatrix(getComputedStyle(node.querySelector(".taskbar-icon")).transform).a;
    const beside = item.closest(".taskbar-entry").nextElementSibling;
    return size(item) > 1.2 && size(beside) > 1.05 && size(beside) < 1.15 && !item.classList.contains("launching");
  }));
  await page.emulateMedia({ reducedMotion: "reduce" });
  await until("it stays as it is for a person who wants less motion", () => me.dock("dock.app.library").locator(".taskbar-icon")
    .evaluate((icon) => getComputedStyle(icon).transform === "none"));
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await until("Library has painted", () => server.loads.some((load) => load.startsWith("library")));
  const library = await until("the app is a page inside the desktop", () =>
    page.frames().find((frame) => frame.url() && new URL(frame.url()).pathname === "/apps/library/"));
  await until("the window is in front", async () => (await me.cell("bar.home").count()) === 1
    && await desk.locator(".toolbar-active-title").innerText() === "Library");
  const first = await rect(me.window("library"));
  await drag(page, { x: first.x + first.w - 6, y: first.y + first.h - 6 }, { x: first.x + first.w - 306, y: first.y + first.h - 206 });
  const before = await until("the window has its new size", async () => {
    const now = await rect(me.window("library"));
    return now.w === first.w - 300 && now.h === first.h - 200 ? now : null;
  }, { seen: async () => ({ first, now: await rect(me.window("library")) }) });
  // Library has its own column at the left, and the title bar only over that.
  await drag(page, { x: before.x + 150, y: before.y + 14 }, { x: before.x + 290, y: before.y + 74 });
  await until("the window stands where it was let go", async () => {
    const now = await rect(me.window("library"));
    return now.x === before.x + 140 && now.y === before.y + 60;
  }, { seen: async () => ({ before, now: await rect(me.window("library")) }) });
  await until("Home wrote it down", () => server.home.state.session?.windows?.[0]?.width === before.w,
    { seen: () => ({ before, kept: server.home.state.session, saves: server.saves.length, scene: server.view.last?.windows.map(({ id, place, placed }) => [id, place, placed]) }) });
  assert.equal(server.loads.filter((load) => load.startsWith("library")).length, 1, "moving a window does not start its app again");
  step("a window opens, moves, changes its size and is written down");

  const now = await rect(me.window("library"));
  await drag(page, { x: now.x + 150, y: now.y + 14 }, { x: 0, y: 300 }, 20);
  await until("the window fills the left half", async () => (await rect(me.window("library"))).w > 600
    && await me.window("library").getAttribute("data-placed") === "left");
  await me.shot("left-half");
  step("a window dropped at the edge fills the half");

  // A sealed app: Home reads its screen, the desktop draws it.
  await me.dock("dock.app.library").click();
  await until("the window in front makes room", async () => await me.window("library").count() === 0);
  await desk.locator(".desktop-shortcut", { hasText: "plan.md" }).dblclick();
  await me.window("documents").waitFor();
  await me.window("documents").locator("h1, h2, h3", { hasText: "A page of component-9-" }).first().waitFor();
  await me.window("documents").getByRole("button", { name: "Save" }).click();
  await until("the press reached the app", () => page.evaluate(() =>
    window.asked.some(([kind, app, action]) => kind === "press" && app === "documents" && action === "save")));
  assert.deepEqual(await page.evaluate(() => window.asked.find(([kind, app]) => kind === "launch" && app === "documents")?.[2]?.objectUri),
    "localhost://Users/ann/Desktop/plan.md", "the page gave the file, the view only named it");
  await me.shot("sealed-screen");
  step("a sealed app has its screen in a window");
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();

  // Search with the keyboard, from inside the desktop.
  await desk.locator(".desktop-shortcuts").focus();
  await page.keyboard.press("Control+Space");
  const field = me.cell("search.field").or(desk.locator('.desk-panel[data-kind="search"] input'));
  await field.first().waitFor();
  await until("the field has the keyboard", () => field.first().evaluate((node) => node === document.activeElement));
  await page.keyboard.type("chat");
  await desk.locator('.desk-panel[data-kind="search"] [role="option"]', { hasText: "Chat" }).first().waitFor();
  await me.shot("search");
  await page.keyboard.press("Enter");
  await me.window("chat-room").waitFor();
  await until("search is closed", async () => await desk.locator('.desk-panel[data-kind="search"]').count() === 0);
  step("search finds an app and opens it");

  // All apps.
  await me.dock("dock.apps").click();
  await desk.locator('.desk-panel[data-kind="apps"]').waitFor();
  await me.shot("apps");
  // What stands in the Dock is found too.
  await page.keyboard.type("market");
  await desk.locator('.desk-panel[data-kind="apps"] [role="option"]', { hasText: "Marketplace" }).click();
  await me.window("marketplace").waitFor();
  // Nobody has to wait until a window has come to rest.
  const slow = await desk.locator("head").evaluateHandle((head) => head.appendChild(Object.assign(document.createElement("style"),
    { textContent: ".desktop > .window.window-enter { animation-duration: 20s !important; }" })));
  const market = me.window("marketplace");
  const [left, top, opening] = await market.evaluate((node) => [node.offsetLeft, node.offsetTop, node.getAnimations().length]);
  assert.ok(opening > 0, "the window still opens");
  const head = await market.locator(".window-head").boundingBox();
  await drag(page, { x: head.x + 150, y: head.y + 14 }, { x: head.x + 190, y: head.y + 44 });
  await until("a window that still opens goes with the pointer", () =>
    market.evaluate((node, to) => node.offsetLeft === to[0] && node.offsetTop === to[1], [left + 40, top + 30]));
  await slow.evaluate((node) => node.remove());
  step("the list of apps opens one");

  // Menus.
  await me.cell("bar.home").click();
  await desk.locator('.desk-panel[role="menu"] >> text=About ElastOS').waitFor();
  await me.shot("home-menu");
  await page.keyboard.press("Escape");
  await until("the menu is closed", async () => await desk.locator('.desk-panel[role="menu"]').count() === 0);
  await me.dock("dock.app.library").click({ button: "right" });
  await desk.locator('.desk-panel[role="menu"]').waitFor();
  await me.shot("dock-menu");
  await page.keyboard.press("Escape");
  step("menus open and close");

  // Settings of the desktop: Home changes them, the desktop asks.
  await me.cell("bar.status").click();
  await desk.locator('.desk-panel[data-kind="status"]').waitFor();
  await me.shot("status");
  await me.cell("status.light").click();
  await until("Home was asked for the light look", () => page.evaluate(() =>
    window.asked.some((entry) => entry[0] === "home:ui-preference" && entry[1] === "theme" && entry[2] === "light")));
  server.home.summary.appearance = { ...server.home.summary.appearance, revision: 2, theme: "light" };
  await page.evaluate(() => window.refresh());
  await until("the page is light", () => desk.locator("html").evaluate((node) => node.dataset.elTheme === "light"));
  await until("the switch says so", async () => await me.cell("status.light").getAttribute("aria-checked") === "true");
  await me.shot("light");
  await page.keyboard.press("Escape");
  step("the look changes through Home");

  // News.
  await me.cell("bar.clock").click();
  await desk.locator('.desk-panel[data-kind="history"]', { hasText: "Bo wants to talk" }).waitFor();
  await me.shot("history");
  await page.keyboard.press("Escape");

  // Wallet beside the windows.
  await me.cell("bar.wallet").click();
  await desk.locator('.desk-rail[data-id="wallet"][data-shown="true"], .desk-rail[data-rail="wallet"][data-shown="true"]').first().waitFor();
  await until("Wallet has its narrow form", () => server.loads.some((load) => load.startsWith("wallet") && load.includes("presentation=rail")));
  await me.shot("wallet");
  await me.cell("bar.wallet").click();
  await until("Wallet is away and still runs", async () => await desk.locator('.desk-rail[data-shown="true"]').count() === 0
    && await desk.locator(".desk-rail iframe").count() === 1);
  step("news and Wallet open from the bar");

  // All windows side by side.
  await desk.locator(".desktop-shortcuts").focus();
  await page.keyboard.press("F3");
  await desk.locator(".window.desk-tile").first().waitFor();
  await until("they have come to rest", () => desk.locator(".window.desk-tile").evaluateAll((nodes) =>
    nodes.every((node) => node.getAnimations().every((move) => move.playState !== "running"))));
  await me.shot("overview");
  const tiles = await desk.locator(".window.desk-tile").evaluateAll((nodes) => nodes.map((node) => {
    const box = node.getBoundingClientRect();
    return [box.left, box.top, box.right, box.bottom];
  }));
  assert.ok(tiles.length >= 4, `${tiles.length} windows`);
  for (const [at, one] of tiles.entries()) {
    assert.ok(one[0] >= 0 && one[1] >= 36 && one[2] <= 1281 && one[3] <= 801, `tile ${at} is on the screen: ${one}`);
    for (const other of tiles.slice(at + 1)) {
      assert.ok(one[2] <= other[0] + 1 || other[2] <= one[0] + 1 || one[3] <= other[1] + 1 || other[3] <= one[1] + 1, "tiles do not touch");
    }
  }
  // A person holds the button for a moment, and the desktop may answer meanwhile.
  await desk.locator('.window.desk-tile[data-target="library"]').click({ position: { x: 60, y: 60 }, delay: 200 });
  await until("Library is in front", async () => await desk.locator(".window.desk-tile").count() === 0
    && await desk.locator(".toolbar-active-title").innerText() === "Library");
  step("Overview shows all windows and goes to one");

  // Put away and back, a space of its own and back.
  await me.window("library").locator('[data-action="minimize"]').click();
  await until("Library is put away", async () => await me.window("library").count() === 0);
  await me.dock("dock.app.library").click();
  await me.window("library").waitFor();
  await me.window("library").locator('[data-action="maximize"]').click();
  await until("Library has the whole screen", async () => {
    const box = await rect(me.window("library"));
    return box.x === 0 && box.y === 0 && box.w === 1280 && box.h === 800;
  });
  await page.mouse.move(640, 400);
  await page.waitForTimeout(350);
  await me.shot("full-screen");
  assert.ok((await rect(desk.locator(".toolbar"))).y < 0, "the bar is out of the way");
  await page.mouse.move(640, 2);
  await until("the bar comes back at the edge", async () => (await rect(desk.locator(".toolbar"))).y === 0);
  await page.mouse.move(640, 400);
  await until("the bar goes away again", async () => (await rect(desk.locator(".toolbar"))).y < 0);
  await me.window("library").locator('[data-action="maximize"]').click();
  await until("Library is a window again", async () => (await rect(me.window("library"))).w < 1280);
  step("a window is put away, comes back, and gets the whole screen");

  // The view ends. Home starts it again, and no app loses what it had.
  const input = library.locator("input");
  await input.fill("not saved yet");
  const loads = server.loads.length;
  const count = await desk.locator(".window").count();
  server.view.stop();
  await until("the view is back with every window", async () => !server.view.gone && server.view.last.windows.length === count
    && !server.view.last.lost, { ms: 40_000 });
  assert.equal(await input.inputValue(), "not saved yet");
  assert.equal(server.loads.length, loads, "no app was started again");
  assert.deepEqual(await page.evaluate(() => window.failed), []);
  step("a view that ended comes back, and the apps go on");

  // Close, and the next visit.
  await me.dock("dock.app.marketplace").click();
  await until("Marketplace is in front", async () => await desk.locator(".toolbar-active-title").innerText() === "Marketplace");
  // Two windows over each other, and two quick presses: only the front one closes.
  for (const app of ["library", "marketplace"]) {
    await me.dock(`dock.app.${app}`).click();
    await me.window(app).locator(".window-head-draggable").dblclick();
    await until(`${app} fills the desktop`, async () => await me.window(app).getAttribute("data-placed") === "maximized");
  }
  await me.window("marketplace").locator('[data-action="close"]').dblclick({ delay: 60 });
  await until("Marketplace is closed", async () => await desk.locator('.window[data-target="marketplace"]').count() === 0);
  await page.waitForTimeout(300);
  assert.equal(await me.window("library").count(), 1, "the window behind it stays");
  const names = (await desk.locator(".window").evaluateAll((nodes) => nodes.map((node) => node.dataset.target))).sort();
  await until("the last state is written", () => server.home.state.session.windows.length === names.length);
  assert.equal(server.home.state.session.root_shell, "home-gui", "the Desktop of before reads the same file");
  await me.close();
  const next = await open(server, { viewport: { width: 1280, height: 800 } });
  await until("the windows of the last time are there", async () =>
    JSON.stringify((await next.desk.locator(".window").evaluateAll((nodes) => nodes.map((node) => node.dataset.target))).sort())
      === JSON.stringify(names));
  await next.shot("next-visit");
  step("the next visit finds the same windows");

  // What was put away stays away, and is still there after visits without it.
  const inFile = (app) => server.home.state.session.windows.find((window) => window.target === app);
  const started = (me) => me.page.evaluate(() => window.asked.filter(([kind, app]) => kind === "launch" && app === "documents"));
  await next.dock("dock.app.documents").click();
  await next.window("documents").locator('[data-action="minimize"]').click();
  const away = await until("Home wrote down that Documents is away", () => inFile("documents")?.hidden && { ...inFile("documents") });
  assert.equal(away.query.objectUri, "localhost://Users/ann/Desktop/plan.md");
  await next.close();
  const later = await open(server, { viewport: { width: 1280, height: 800 } });
  await later.window("library").waitFor();
  // With every window that closes, the desktop is written down again.
  for (let front; (front = server.view.last.windows.find((window) => window.focused));) {
    const left = server.home.state.session.windows.length - 1;
    await later.window(front.app).locator('[data-action="close"]').click();
    await until(`${front.app} is closed`, () => server.home.state.session.windows.length === left
      && !server.view.last.windows.some((window) => window.id === front.id));
  }
  assert.deepEqual(server.home.state.session.windows, [away], "the file has the window as it was");
  assert.deepEqual(await started(later), [], "its app does not start by itself");
  await later.close();
  // Nothing runs now, and the view ends before it had anything to write down.
  const last = await open(server, { viewport: { width: 1280, height: 800 } });
  await last.dock("dock.app.documents").waitFor();
  const { page: of } = server.view.last;
  server.view.stop();
  await last.cell("bar.home").click();
  await until("the view is back", () => server.view.last.page !== of && !server.view.last.lost, { ms: 40_000 });
  await last.page.keyboard.press("Escape");
  await last.dock("dock.app.marketplace").click();
  await until("Marketplace is written down", () => inFile("marketplace"));
  assert.deepEqual(inFile("documents"), away, "also when only the view was started again");
  assert.deepEqual(await started(last), []);
  await last.page.keyboard.press("F3");
  await last.desk.locator('.desk-panel[data-kind="overview"]', { hasText: "Put away" }).getByText("Documents").click();
  await last.window("documents").getByRole("button", { name: "Save" }).waitFor();
  assert.deepEqual((await started(last)).map(([, , query]) => query), [away.query], "it starts once, with its file");
  await until("it is a window as before", () => inFile("documents")?.hidden === false);
  assert.deepEqual({ ...inFile("documents"), hidden: true, active: false }, away);
  await last.shot("back-from-the-last-time");
  await last.close();
  step("a window that was put away waits for the person, visit after visit");
}

async function onAPhone(server) {
  const me = await open(server, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const { page, desk } = me;
  const step = (name) => console.log(`ok phone: ${name}`);
  await desk.locator(".desk-home").waitFor();
  await until("apps on the start screen", async () => await desk.locator(".phone-home-app").count() >= 3);
  await me.shot("phone-first-question");
  await desk.locator('.desk-panel[data-kind="welcome"]').getByText("Just look around").tap();
  await until("the question is gone", async () => await desk.locator('.desk-panel[data-kind="welcome"]').count() === 0);
  await me.shot("phone-home");
  const tiles = await desk.locator(".phone-home-app").evaluateAll((nodes) => nodes.map((node) => node.getBoundingClientRect())
    .map((box) => [box.left, box.top, box.right, box.bottom]));
  const dock = await rect(desk.locator(".taskbar"));
  for (const [left, top, right, bottom] of tiles) {
    assert.ok(left >= 0 && right <= 390 && top >= 44 && bottom <= dock.y, `a tile is off the screen: ${[left, top, right, bottom]}`);
    assert.ok(right - left >= 44 && bottom - top >= 44, "a finger can hit it");
  }
  step("the start screen fits");
  await desk.locator(".phone-home-app", { hasText: "Marketplace" }).tap();
  await me.window("marketplace").waitFor();
  await until("the app has the whole width", async () => {
    const box = await rect(me.window("marketplace"));
    return box.x === 0 && box.w === 390 && box.y === 44 && box.y + box.h >= 844 - 26;
  });
  await me.shot("phone-app");
  await desk.locator(".phone-dock-handle").tap();
  await until("the Dock is up", async () => (await rect(desk.locator(".taskbar"))).y < 844 - 60);
  await me.shot("phone-dock");
  step("an app fills the screen and the Dock comes up");
  await me.cell("bar.status").tap();
  await desk.locator('.desk-panel[data-kind="status"]').waitFor();
  await page.waitForTimeout(250);
  const sheet = await rect(desk.locator('.desk-panel[data-kind="status"]'));
  assert.ok(sheet.x >= 0 && sheet.x + sheet.w <= 390 && sheet.y + sheet.h <= 844, `the sheet fits: ${JSON.stringify(sheet)}`);
  await me.shot("phone-status");
  await page.evaluate(() => history.length);
  await me.frame().evaluate(() => history.back());
  await until("the way back closes it", async () => await desk.locator('.desk-panel[data-kind="status"]').count() === 0);
  await me.window("marketplace").locator('[data-action="minimize"]').tap();
  await until("the start screen is back", async () => await me.window("marketplace").count() === 0);
  step("the settings come from below and the way back closes them");
  await me.close();
}

const server = await serve();
try {
  await onADesk(server);
} finally {
  await server.close();
}
const second = await serve();
try {
  await onAPhone(second);
} finally {
  await second.close();
  await endBrowser();
}
console.log("ok the New Desktop works in a browser, on a desk and on a phone");
