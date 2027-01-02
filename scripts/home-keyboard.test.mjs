// The desktop with its windows by keyboard alone: Home's part of it, its relay and its view as they ship
// (scripts/lib/home-desk-stage.mjs). The keys are real keys. F6, the arrows in Overview and Move with the keys are in
// home-desk-journeys-smoke.mjs too, and what an app with a larger screen keeps for itself in app-screen-desk-smoke.mjs.
import assert from "node:assert/strict";
import test, { after } from "node:test";
import { endBrowser, open, rect, serve, until } from "./lib/home-desk-stage.mjs";
import { faults, missed, walk } from "./lib/keyboard-walk.mjs";

after(endBrowser);

const DESK = { viewport: { width: 1280, height: 800 } };
const PHONE = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };
const PLAN = "object:localhost://Users/ann/Desktop/plan.md";

/** A desktop that has been used before. Notes and People are drawn in its page, as every app of a release. */
async function openDesktop(t, options = DESK, layout = {}) {
  const server = await serve();
  t.after(() => server.close());
  server.home.summary.targets.unshift({ target: "notes", title: "Notes", role: "app", target_kind: "app", description: "", attach_kind: "component" });
  server.home.state.layout = { taskbar: ["notes", "people", "system"], desktop: {}, desktopHidden: [], firstWishDue: false, ...layout };
  const me = await open(server, options);
  t.after(() => me.context.close());
  await until("the apps are there", async () => await me.desk.locator(".taskbar-item").count() > 0);
  const here = () => me.page.evaluate(() => {
    let at = document.activeElement;
    while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
    if (!at || at === document.body) return "";
    const window = at.closest(".window");
    return at.dataset.id || (window ? `in ${window.dataset.target}: ${(at.getAttribute("aria-label") || at.textContent || at.className).trim()}` : at.className);
  });
  const press = async (...keys) => { for (const key of keys) await me.page.keyboard.press(key); };
  const stands = (what) => until(`the keyboard stands on ${what}`, async () => (what instanceof RegExp ? what.test(await here()) : await here() === what), { seen: here });
  return {
    ...me, server, here, press, stands,
    front: () => me.desk.locator(".window-active").getAttribute("data-target"),
    said: (text) => me.desk.locator(".desk-live").filter({ hasText: text }).waitFor({ state: "attached" }),
    async opens(app) {
      await me.dock(`dock.app.${app}`).click();
      await me.window(app).waitFor();
      await until(`${app} is in front`, async () => await me.desk.locator(".window-active").getAttribute("data-target") === app);
      return me.window(app);
    },
    /** Presses `key` until the keyboard stands on `what`. */
    async to(key, what, limit = 60) {
      for (let count = 0; count < limit; count += 1) {
        if (await here() === what) return;
        await press(key);
        await me.page.waitForTimeout(30);
      }
      throw new Error(`${key} never reached ${what}, last ${await here()}`);
    },
    /** The place shows the mark of the keyboard. */
    marked: () => me.page.evaluate(() => {
      const { outlineStyle, outlineWidth } = getComputedStyle(document.activeElement);
      return outlineStyle !== "none" && parseFloat(outlineWidth) > 0;
    }),
  };
}

test("F6 goes from the bar to the app, the Dock and back, also from inside the app", async (t) => {
  const me = await openDesktop(t);
  // The app is opened and used with the mouse first: the keys show their mark all the same.
  const app = await me.opens("notes");
  await app.getByRole("heading").first().click();
  await me.press("F6");
  await me.stands("in notes: Save");
  await me.press("F6");
  await me.stands("dock.app.notes");
  assert.equal(await me.marked(), true, "the mark in the Dock");
  await me.press("F6");
  await me.stands("desktop-shortcuts");
  await me.press("F6");
  await me.stands("bar.home");
  await me.press("F6");
  await me.stands("in notes: Save");
  await me.press("Shift+F6");
  await me.stands("bar.home");
  await me.press("ArrowRight");
  await me.stands("bar.menu.0");
});

test("the arrows go along the bar, also when no window is open and the icons have been walked through", async (t) => {
  const me = await openDesktop(t, DESK, { desktop: { [PLAN]: { x: 0, y: 0 } } });
  await me.desk.locator('[data-id="bar.home"]').focus();
  await me.press("ArrowRight");
  await me.stands("bar.wallet");
  await me.press("ArrowDown", "ArrowLeft");
  await me.stands("bar.home");
  // The desktop has the arrows when the keyboard stands on the icons, and not a moment longer.
  await me.press("F6", "F6");
  await me.stands("desktop-shortcuts");
  await me.press("F6", "ArrowRight");
  await me.stands("bar.wallet");
});

test("the keys of Home work inside an app", async (t) => {
  const me = await openDesktop(t);
  const save = (await me.opens("notes")).getByRole("button", { name: "Save" });
  await save.focus();
  await me.press("Control+Space");
  await me.stands("search.text");
  await me.press("Escape");
  await save.focus();
  await me.press("Control+/");
  await me.desk.getByRole("dialog", { name: "Keyboard shortcuts" }).waitFor();
  await me.press("Escape");
  await save.focus();
  await me.press("F3");
  await me.desk.locator('[data-panel="overview"]').waitFor();
});

test("a window that the keyboard walks into comes in front", async (t) => {
  const me = await openDesktop(t);
  const notes = await me.opens("notes");
  await me.opens("people");
  const people = me.window("people");
  await people.locator('[data-action="close"]').focus();
  assert.equal(await me.front(), "people");
  await me.press("Shift+Tab");
  await me.stands("in notes: Save");
  await until("Notes is in front", async () => await me.front() === "notes");
});

test("what is closed is no stop for Tab, and every stop has a name", async (t) => {
  const me = await openDesktop(t);
  await me.opens("notes");
  await me.opens("people");
  await me.cell("bar.home").focus();
  const there = await walk(me.page), back = await walk(me.page, { press: "Shift+Tab" });
  assert.deepEqual([...faults(there), ...faults(back)], []);
  assert.deepEqual(await missed(me.page.mainFrame(), [...there.places, ...back.places]), []);
  assert.equal(there.places.length, back.places.length, "the same places in both directions");
});

test("Overview: the arrows choose a window, Tab reaches New Desktop and every Close, Delete closes", async (t) => {
  const me = await openDesktop(t);
  await me.opens("notes");
  await me.opens("people");
  await me.cell("bar.overview").focus();
  await me.press("Enter");
  const chosen = (app) => until(`${app} is chosen`, async () => await me.desk.locator(".window.desk-tile[data-chosen]").getAttribute("data-target") === app);
  await chosen("people");
  await me.press("ArrowLeft");
  await chosen("notes");
  await me.to("Tab", "space-add");
  await me.press("Enter");
  const spaces = () => me.desk.locator('[data-id^="space."]').evaluateAll((all) => all.map((one) => one.dataset.id));
  await until("there is one desktop more", async () => (await spaces()).some((id) => id.startsWith("space.desk-")));
  const [added] = (await spaces()).filter((id) => id.startsWith("space.desk-"));
  await me.to("Shift+Tab", added.replace("space.", "space-close."));
  await me.press("Enter");
  await until("it is gone again", async () => !(await spaces()).includes(added));
  assert.notEqual(await me.here(), "", "the keyboard is somewhere");
  await me.desk.locator('[data-panel="overview"]').waitFor();

  // Delete closes what has the keyboard, and nothing else.
  const windows = () => me.desk.locator(".window").evaluateAll((all) => all.map((one) => one.dataset.target).sort());
  const add = async () => {
    await me.to("Tab", "space-add");
    await me.press("Enter");
    await until("there is one desktop more again", async () => (await spaces()).some((id) => id.startsWith("space.desk-")));
    return (await spaces()).find((id) => id.startsWith("space.desk-"));
  };
  for (const part of ["space.", "space-close."]) {
    const more = await add();
    await me.to("Shift+Tab", more.replace("space.", part));
    await me.press("Delete");
    await until(`Delete on ${part} closes the desktop`, async () => !(await spaces()).includes(more));
  }
  await me.to("Tab", "space-add");
  await me.press("Delete");
  await me.page.waitForTimeout(400);
  assert.deepEqual(await windows(), ["notes", "people"], "no window with it, and none by a key on another button");

  await me.press("Escape");
  await me.desk.locator('[data-panel="overview"]').waitFor({ state: "detached" });
  await me.press("F3");
  await chosen("people");
  // Held down it closes one, not one after the other.
  await me.page.keyboard.down("Delete");
  await me.page.keyboard.down("Delete");
  await until("Delete closes the window that was chosen", async () => (await windows()).join() === "notes", { seen: windows });
  await me.page.keyboard.down("Delete");
  await me.page.waitForTimeout(400);
  await me.page.keyboard.up("Delete");
  assert.deepEqual(await windows(), ["notes"], "and only that");
});

test("Overview: Delete on a window that is put away closes no other", async (t) => {
  const me = await openDesktop(t);
  await me.opens("notes");
  await me.opens("people");
  await me.window("notes").locator('[data-action="minimize"]').focus();
  await me.press("Enter");
  await until("Notes is put away", async () => await me.desk.locator(".window:not(.hidden)").count() === 1);
  await me.press("F3");
  const away = me.desk.locator('[data-panel="overview"] [data-id^="window."]');
  await away.waitFor();
  await away.focus();
  await me.press("Delete");
  await me.page.waitForTimeout(400);
  assert.equal(await me.desk.locator(".window").count(), 2);
});

test("Escape leaves Overview and gives the keyboard back", async (t) => {
  const me = await openDesktop(t);
  await me.opens("notes");
  await me.cell("bar.overview").focus();
  await me.press("Enter");
  await me.desk.locator('[data-panel="overview"]').waitFor();
  await me.press("Escape");
  await me.stands("bar.overview");
});

/** Chooses this in the Window menu of the app in front, with the keys alone. */
async function choose(me, name) {
  await me.cell("bar.home").focus();
  const menus = await me.desk.locator('[data-id^="bar.menu."]').evaluateAll((all) => all.map((one) => [one.dataset.id, one.textContent.trim()]));
  await me.to("ArrowRight", menus.find(([, title]) => title === "Window")[0]);
  await me.press("ArrowDown");
  // A menu that is on its way out has no names any more.
  const item = me.desk.getByRole("menuitem", { name, exact: true }).and(me.desk.locator("[data-id]"));
  await item.waitFor();
  await me.to("ArrowDown", await item.getAttribute("data-id"));
  await me.press("Enter");
}

test("the Window menu moves, resizes and sends away a window", async (t) => {
  const me = await openDesktop(t);
  const window = await me.opens("notes");
  const line = me.desk.locator(".arrange-line");
  await choose(me, "Left Half");
  await me.said(/Notes\S* fills the left half/);
  const half = await rect(window);
  assert.ok(half.x < 40 && half.w < 660, JSON.stringify(half));
  await choose(me, "Move");
  await line.getByText("Arrow keys move, Enter keeps it, Escape puts it back.").waitFor();
  const start = await rect(window);
  await me.press("ArrowRight", "ArrowRight");
  await until("it moved", async () => (await rect(window)).x === start.x + 48);
  await me.press("Escape");
  await until("Escape puts it back where it was", async () => JSON.stringify(await rect(window)) === JSON.stringify(half), { seen: () => rect(window) });
  await choose(me, "Resize");
  await line.waitFor();
  const small = await rect(window);
  await me.press("ArrowLeft", "ArrowUp", "Enter");
  await until("it is smaller", async () => { const { w, h } = await rect(window); return w === small.w - 24 && h === small.h - 24; }, { seen: () => rect(window) });
  await line.waitFor({ state: "hidden" });
  await me.press("ArrowLeft");
  await me.page.waitForTimeout(200);
  assert.equal((await rect(window)).w, small.w - 24, "after Enter the arrows leave it alone");

  await choose(me, "Move to New Desktop");
  await me.said(/Notes\S* is on /);
  await choose(me, "Move to Desktop");
  await me.said(/Notes\S* is on Desktop$/);
  await choose(me, "Minimize");
  await me.said(/Notes\S* minimized/);
  assert.equal(await me.desk.locator(".window:not(.hidden)").count(), 0);
  assert.notEqual(await me.here(), "", "the keyboard is somewhere");
});

test("the list of apps opens on an app, and arrows and letters go on from there", async (t) => {
  const me = await openDesktop(t);
  await me.cell("dock.apps").focus();
  await me.press("Enter");
  const chosen = () => me.desk.locator('[data-panel="apps"] [aria-selected="true"], [data-panel="apps"] [data-chosen]').first().getAttribute("data-id");
  await until("an app is chosen", async () => (await chosen()).startsWith("app."));
  await me.press("w", "a", "l");
  await until("the letters find Wallet", async () => await chosen() === "app.wallet", { seen: chosen });
  await me.press("Backspace", "Backspace", "Backspace");
  await until("all apps are there again", async () => await me.desk.locator('[data-panel="apps"] [data-id^="app."]').count() > 5);
  const first = await chosen();
  await me.press("ArrowDown");
  await until("the next one", async () => await chosen() !== first);
  await me.press("ArrowUp");
  await until("and back", async () => await chosen() === first);
  await me.press("n", "o", "t");
  await until("the letters find Notes", async () => await chosen() === "app.notes", { seen: chosen });
  await me.press("Enter");
  await me.window("notes").waitFor();
  assert.equal(await me.front(), "notes");
});

test("a desktop icon is chosen, moved and opened with the keyboard", async (t) => {
  const me = await openDesktop(t, DESK, { desktop: { [PLAN]: { x: 24, y: 24 } } });
  const icons = me.desk.locator(".desktop-shortcuts"), icon = me.cell(`icon.${PLAN}`), line = me.desk.locator(".arrange-line");
  await icon.waitFor();
  await icons.focus();
  await me.press("ArrowDown");
  const active = () => icons.evaluate((list) => document.getElementById(list.getAttribute("aria-activedescendant"))?.dataset.id);
  await until("an icon is chosen", async () => (await active() || "").startsWith("icon."));
  for (let count = 0; count < 12 && await active() !== `icon.${PLAN}`; count += 1) { await me.press("ArrowDown"); await me.page.waitForTimeout(60); }
  assert.equal(await active(), `icon.${PLAN}`);
  const before = await rect(icon);
  const move = async () => {
    await me.press("Shift+F10");
    await me.to("ArrowDown", "context.move");
    await me.press("Enter");
    await line.waitFor();
  };
  await move();
  await me.press("ArrowRight", "ArrowRight");
  await until("it goes along", async () => (await rect(icon)).x > before.x + 100, { seen: () => rect(icon) });
  await me.press("Escape");
  await until("Escape puts it back", async () => (await rect(icon)).x === before.x);
  await move();
  await me.press("Shift+ArrowRight", "Enter");
  await until("a small step", async () => { const step = (await rect(icon)).x - before.x; return step > 0 && step < 20; }, { seen: () => rect(icon) });
  await me.press("Enter");
  await me.window("documents").waitFor();
});

test("an app in the Dock is moved with the arrow keys", async (t) => {
  const me = await openDesktop(t);
  const order = () => me.desk.locator('.taskbar-item[data-id^="dock.app."]').evaluateAll((all) => all.map((one) => one.dataset.id));
  assert.deepEqual(await order(), ["dock.app.notes", "dock.app.people", "dock.app.system"]);
  await me.dock("dock.app.notes").focus();
  await me.press("Shift+F10");
  await me.to("ArrowDown", "context.move-pin");
  await me.press("Enter");
  await me.desk.locator(".arrange-line").waitFor();
  await me.press("ArrowRight");
  await me.desk.locator(".arrange-line").getByText("Number 2 of 3").waitFor();
  await me.press("Enter");
  await until("it stands there", async () => (await order()).join() === "dock.app.people,dock.app.notes,dock.app.system", { seen: order });
  await me.stands("dock.app.notes");
});

test("on the phone an app moves earlier and later without a drag", async (t) => {
  const me = await openDesktop(t, PHONE, { homeDock: ["notes"] });
  const order = () => me.desk.locator('[data-id^="tile."]').evaluateAll((all) => all.map((one) => one.dataset.id));
  await until("the apps stand there", async () => (await order()).length > 2);
  const before = await order();
  const press = async (name) => {
    await me.cell(before[0]).focus();
    await me.press("Shift+F10");
    await me.desk.getByRole("menuitem", { name }).click();
  };
  await press("Move Later");
  await until("it is the second", async () => (await order())[1] === before[0], { seen: order });
  await press("Move Earlier");
  await until("it is the first again", async () => (await order()).join() === before.join(), { seen: order });
});

test("on the phone only a key or a finger brings the Dock up over an app", async (t) => {
  const me = await openDesktop(t, PHONE, { homeDock: ["notes", "people"] });
  const up = () => me.desk.locator(".taskbar").evaluate(async (dock) => {
    for (let moves = dock.getAnimations(); moves.length > 0; moves = dock.getAnimations()) await Promise.allSettled(moves.map((one) => one.finished));
    return dock.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) && dock.getBoundingClientRect().top < innerHeight && !dock.inert;
  });
  await me.dock("dock.app.notes").tap();
  await me.window("notes").waitFor();
  await until("an app is open, and the Dock is away", async () => !await up());
  await me.page.touchscreen.tap(195, 400);
  await me.page.waitForTimeout(300);
  assert.equal(await up(), false, "a finger on the app brings nothing up");
  await me.cell("dock.handle").tap();
  await until("the handle brings it", up);
  await me.page.touchscreen.tap(195, 300);
  await until("a finger beside it puts it away", async () => !await up());
  await me.cell("dock.handle").focus();
  await me.press("Enter");
  await until("a key brings it", up);
  await me.stands(/^dock\./);
  await me.press("Escape");
  await until("Escape puts it down", async () => !await up());
  const inApp = () => me.desk.locator(".window-active").evaluate((window) => window.contains(document.activeElement));
  assert.equal(await inApp(), true, "the app has the keyboard");

  const save = me.window("notes").getByRole("button", { name: "Save" });
  await save.focus();
  await me.press("F6");
  await me.stands(/^dock\./);
  assert.equal(await up(), true, "F6 led there");
  await me.press("Shift+F6");
  await until("the way back puts it down", async () => !await up() && await inApp());
  await save.focus();
  await me.press("F6");
  await me.stands(/^dock\./);
  await me.press("Escape");
  await until("Escape puts down what F6 brought", async () => !await up() && await inApp(), { seen: me.here });
});

test("on the phone each Desktop in Overview takes a finger", async (t) => {
  const me = await openDesktop(t, PHONE, { homeDock: ["notes"] });
  await me.dock("dock.app.notes").tap();
  await me.window("notes").waitFor();
  await me.press("F3");
  const space = me.desk.locator('[data-panel="overview"] [data-id^="space."]').first();
  await space.waitFor();
  const { width, height } = await space.boundingBox();
  assert.ok(width >= 44 && height >= 44, `${width} x ${height}`);
});
