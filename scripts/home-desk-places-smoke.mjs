// The desktop stands in Home's page itself (docs/HOME_DESK.md). Home's own part of the
// page is the same with it, without it and after it.
//   node scripts/home-desk-places-smoke.mjs
import assert from "node:assert/strict";
import { endBrowser, open, serve, until } from "./lib/home-desk-stage.mjs";

const ANSWERED = { taskbar: ["chat-room", "library", "wallet", "marketplace", "system"], desktop: {}, desktopHidden: [], firstWishDue: false };
// What moves without an end is never at rest for a comparison.
const SIZES = { desk: { viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" },
  phone: { reducedMotion: "reduce", viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true } };

const press = async (me, id) => {
  await me.cell(id).first().evaluate((node) => node.click());
  await me.page.waitForTimeout(300);
};
let red = 0;
async function step(name, act) {
  const server = await serve();
  server.home.state.layout = ANSWERED;
  try {
    await act(server);
    console.log(`ok ${name}`);
  } catch (error) {
    red += 1;
    console.log(`not ok ${name}\n${error.stack || error}`);
  } finally {
    await server.close();
  }
}

// Home's own words and questions, as they stand over a desktop.
const homes = (me) => me.page.evaluate(() => {
  document.querySelector("#own")?.remove();
  const own = document.createElement("div");
  own.id = "own";
  own.innerHTML = `<section class="home-prompt"><div class="home-prompt-card"><h1>Sign Out?</h1><p>Text</p><button class="home-prompt-button">Cancel</button></div></section>
    <dialog class="home-question"><h2>Pay</h2><p>To</p><input><textarea></textarea><button>Yes</button><img alt=""></dialog>
    <button>plain</button><input aria-label="plain"><img alt="">`;
  document.querySelector(".home-host-shell").append(own);
  const all = [...own.querySelectorAll("*"), document.body, document.documentElement].map((node) => {
    const style = getComputedStyle(node);
    return Object.fromEntries([...style].map((name) => [name, style.getPropertyValue(name)]));
  });
  own.remove();
  return all;
});

await step("the number of windows and the number of news each have a place on an icon in the Dock", async (server) => {
  server.home.state.layout = { ...ANSWERED, taskbar: ["chat-room", "people", "library"] };
  const [contact] = server.home.summary.notifications.entries;
  const read = Array.from({ length: 200 }, (_, i) => ({ id: `old-${i}`, source_app: "library", read: true }));
  const chats = Array.from({ length: 100 }, (_, i) => ({
    id: `direct-message:direct:${i}`, source_app: "chat-room", kind: "direct_message", read: false,
    created_at: contact.created_at, action_ref: { app: "chat-room", action_id: `chat-open-direct:direct:${i}` },
  }));
  server.home.summary.notifications = { entries: [...read, ...chats, contact], unread_count: 101, attention_count: 101 };
  const narrow = { ...SIZES.phone, viewport: { width: 320, height: 640 } };
  for (const [size, dir, how] of [["desk", "ltr", SIZES.desk], ["desk", "rtl", SIZES.desk], ["phone", "ltr", SIZES.phone], ["narrow", "ltr", narrow]]) {
    const me = await open(server, how);
    const badgeOf = app => me.dock(`dock.app.${app}`).locator(".taskbar-notification-badge");
    assert.equal(await badgeOf("people").textContent(), "1");
    assert.equal(await badgeOf("chat-room").textContent(), "99+");
    assert.equal(await badgeOf("library").count(), 0);
    const { row, numbers } = await me.dock("dock.app.chat-room").evaluate((button, dir) => {
      button.ownerDocument.documentElement.dir = dir;
      const row = button.closest(".desk-dock-row");
      const place = (node) => { const { left, right, width } = node.getBoundingClientRect(); return { left, right, width }; };
      const numbers = [...row.querySelectorAll(".taskbar-entry")].filter((entry) => entry.querySelector(".taskbar-window-count")).map((entry) => {
        const count = entry.querySelector(".taskbar-window-count"), button = entry.querySelector(".taskbar-item");
        count.hidden = false;
        count.firstElementChild.textContent = "12";
        // Every icon has the widest number, also one without news.
        const badge = button.querySelector(".taskbar-notification-badge") || document.createElement("span");
        badge.className = "taskbar-notification-badge";
        badge.textContent = "99+";
        button.append(badge);
        return [count.firstElementChild, badge];
      }).flat().map(place);
      return { row: place(row), numbers };
    }, dir);
    assert(numbers.length >= 4 && numbers.every(({ width }) => width > 0), `${size} ${dir}: a number is not drawn: ${JSON.stringify(numbers)}`);
    const apart = [...numbers].sort((one, other) => one.left - other.left).every((one, at, all) => !at || all[at - 1].right <= one.left);
    assert(apart, `${size} ${dir}: the numbers lie over each other: ${JSON.stringify(numbers)}`);
    if (how.isMobile) assert(numbers.at(-1).right <= row.right, `${size}: the row cuts the last number: ${JSON.stringify([row, numbers.at(-1)])}`);
    if (process.env.DESK_PICTURE) await me.page.screenshot({ path: `${process.env.DESK_PICTURE}/dock-numbers-${size}-${dir}.png` });
    await me.close?.();
  }
});

await step("Home's own page is the same with a desktop in it, and nothing of the desktop stays", async (server) => {
  const me = await open(server, SIZES.desk);
  const during = await homes(me);
  const count = (page) => page.evaluate(() => ({ sheets: document.adoptedStyleSheets.length, frames: document.querySelectorAll(".home-gui-shell iframe").length,
    shells: document.querySelectorAll(".home-gui-shell").length, marks: Object.keys(document.body.dataset).sort().join(" ") }));
  assert.equal((await count(me.page)).shells, 1);
  await press(me, "dock.app.library");
  await me.window("library").waitFor();
  await me.page.evaluate(() => { window.place.src = "about:blank"; });
  const after = await count(me.page);
  assert.deepEqual([after.sheets, after.frames, after.shells], [0, 0, 0]);
  assert.doesNotMatch(after.marks, /space|desk|covered|homePanel|formFactor|pointer/);
  assert.deepEqual(await homes(me), during, "a question of Home looks the same over a desktop and without one");
  // What a person presses now is for nobody of the desktop.
  const turns = server.view.last?.turn;
  await me.page.keyboard.press("Control+Space");
  await me.page.mouse.click(700, 400);
  await me.page.waitForTimeout(400);
  assert.equal(server.view.last?.turn, turns);
  assert.equal(await me.page.evaluate(() => document.body.dispatchEvent(new KeyboardEvent("keydown",
    { key: " ", code: "Space", ctrlKey: true, metaKey: false, bubbles: true, cancelable: true }))), true, "nobody takes the keys any more");
  // And a second one works as the first.
  await me.page.evaluate(() => window.again());
  await until("the bar is back", () => me.desk.locator(".toolbar").isVisible());
  await press(me, "bar.search");
  await me.cell("search.text").waitFor();
  assert.equal((await count(me.page)).shells, 1);
  await me.close();
});

await step("the desktop has its letters there too, also when Home's page took others", async (server) => {
  const me = await open(server, SIZES.desk);
  const wide = (family) => me.page.evaluate((name) => {
    const node = document.createElement("span");
    node.style.cssText = `position:fixed;font:40px ${name}`;
    node.textContent = "Sunday, December 27";
    document.body.append(node);
    const { width } = node.getBoundingClientRect();
    node.remove();
    return width;
  }, family);
  assert.notEqual(await wide("Inter, monospace"), await wide("monospace"));
  assert.ok(await me.page.evaluate(() => [...document.fonts].some((face) => /Inter/.test(face.family) && face.display !== "optional" && face.status === "loaded")));
  await me.close();
});

await step("a question of Home has the keys and the pointer for itself", async (server) => {
  const me = await open(server, SIZES.desk);
  const turn = () => server.view.last.turn;
  await me.page.evaluate(() => {
    const dialog = document.createElement("dialog");
    dialog.innerHTML = "<input id=answer>";
    document.body.append(dialog);
    dialog.showModal();
  });
  await me.page.waitForTimeout(300);
  const before = turn();
  await me.page.keyboard.press("Control+Space");
  await me.page.keyboard.type("wallet");
  await me.page.evaluate(() => document.activeElement.blur());
  await me.page.keyboard.press("Control+Space");
  await me.page.mouse.move(1439, 400);
  await me.page.waitForTimeout(500);
  assert.equal(turn(), before, "the desktop heard nothing");
  await me.page.evaluate(() => document.querySelector("dialog").remove());
  await me.page.keyboard.press("Control+Space");
  await me.cell("search.text").waitFor();
  await me.close();
});

await endBrowser();
assert.equal(red, 0, `${red} steps failed`);
