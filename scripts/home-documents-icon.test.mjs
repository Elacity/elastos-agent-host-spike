// Documents opens one file and nothing by itself: no icon starts it, a file does.
import assert from "node:assert/strict";
import test from "node:test";
import { APPS, DOCUMENTS, libraryItem, startHomePages } from "./lib/home-pages-fixture.mjs";

// The Dock of somebody who had Documents in it, and its icon on the desktop.
const saved = () => ({
  taskbar: ["documents", "chat-room", "library", "wallet", "system"], desktop: { documents: { x: 24, y: 24 } }, desktopLabels: {},
  desktopHidden: Object.keys(APPS).filter((id) => id !== "documents"), desktopIconsVisible: true, setupReminderDismissed: true,
  homeDock: ["documents", "chat-room", "library"], homePages: [["documents", "wallet"], ["system"]],
});

// Soon after it opens, Home gets the side panel of the Wallet ready by itself. What comes after that, the person opened.
const readyWallet = async (home, page) => {
  while (!home.launches.some(([target]) => target === "wallet")) await page.waitForResponse(/home\/launch$/);
  return home.launches.length;
};

test("no icon opens Documents without a file, in a new Home and in one that had the icon", { timeout: 120_000 }, async (t) => {
  const home = await startHomePages(t);
  for (const layout of [undefined, saved()]) {
    for (const phone of [false, true]) {
      home.layout = layout;
      const { context, desktop, dock } = await home.visit({ phone });
      const where = `${phone ? "phone" : "computer"}, ${layout ? "saved" : "new"} Home`;
      assert.equal(await desktop.locator('[data-target="documents"]').count(), 0, `${where}: Documents has no icon`);
      assert.ok(await dock("library").count() === 1, `${where}: the files are one press away`);
      if (!phone) {
        await desktop.locator("#launcher-toggle").click();
        await desktop.locator('.launcher-card[data-target="inbox"]').waitFor();
        assert.equal(await desktop.locator('.launcher-card[data-target="documents"]').count(), 0, `${where}: nor among all apps`);
      }
      await context.close();
    }
  }
  assert.deepEqual(home.errors, []);
});

test("a search for Documents opens the folder", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const { page, desktop, windowOf } = await home.visit();
  const before = await readyWallet(home, page);
  await desktop.locator("#toolbar-spotlight").click();
  await desktop.locator("#spotlight-input").fill("documents");
  const found = desktop.locator(".spotlight-item");
  await found.first().waitFor();
  assert.deepEqual(await found.locator(".spotlight-title").allTextContents(), ["Documents"]);
  await found.first().click();
  await windowOf("library").locator("iframe.window-frame[src]").waitFor(); // Home has answered
  assert.deepEqual(home.launches.slice(before).map(([target, query]) => [target, query.uri]),
    [["library", DOCUMENTS]]);
});

test("an open document stands in the Dock, can be chosen there, and leaves no icon behind", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = [libraryItem("Birthday list.txt", "text/plain")];
  const visit = await home.visit();
  const { desktop, dock, windowOf } = visit;
  const library = await visit.openLibrary();
  await readyWallet(home, visit.page);
  await library.locator(".item").dblclick();
  await windowOf("documents").locator("iframe.window-frame[src]").waitFor(); // Home has answered
  assert.deepEqual(home.launches.at(-1), ["documents", home.launches.at(-1)[1]]);
  assert.equal(home.launches.at(-1)[1].uri, `${DOCUMENTS}/Birthday list.txt`);
  assert.equal(await dock("documents").locator(".taskbar-item-name").textContent(), "Documents");
  // An open window's icon can be drawn among the kept ones, and then stays. Not this one.
  await desktop.locator("#launcher-toggle").click();
  await desktop.locator('.launcher-card[data-target="inbox"]').click();
  // The icons that stay stand before the first line in the Dock.
  const kept = () => desktop.evaluate(() => {
    const icons = [...document.querySelector("#taskbar-targets").children];
    return icons.slice(0, icons.findIndex((icon) => icon.className === "taskbar-separator"))
      .map((icon) => icon.querySelector("[data-target]")?.dataset.target);
  });
  for (const app of ["inbox", "documents"]) {
    await dock(app).waitFor();
    // The Dock makes room for a new icon; it is drawn once that has ended.
    await desktop.evaluate(() => Promise.all(document.querySelector(".taskbar").getAnimations({ subtree: true }).map((motion) => motion.finished.catch(() => {}))));
    const [from, to] = [await dock(app).boundingBox(), await dock("people").boundingBox()];
    await visit.page.mouse.move(from.x + from.width / 2, from.y + 30);
    await visit.page.mouse.down();
    await visit.page.mouse.move(from.x - 40, from.y + 20, { steps: 5 });
    await visit.page.mouse.move(to.x + 4, to.y + 30, { steps: 12 });
    assert.equal(await dock(app).evaluate((icon) => icon.classList.contains("drag-source")), true, `${app} is in the hand`);
    await visit.page.mouse.up();
    await desktop.waitForFunction(() => !document.body.classList.contains("dragging-target"));
  }
  const stays = await kept();
  assert.ok(stays.includes("inbox"), `the drawing itself works: ${stays}`);
  assert.ok(!stays.includes("documents"), `${stays}`);
  await dock("documents").click({ button: "right" });
  const menu = await desktop.locator("#desktop-context-menu [role=menuitem]").allTextContents();
  assert.ok(menu.includes("Close All Windows"), `the window can be closed from the Dock: ${menu}`);
  assert.ok(!menu.some((label) => /^(Open|New Window|Pin)/.test(label)), `nothing starts it without a file: ${menu}`);
  await desktop.locator('#desktop-context-menu [data-context-action="close-all-windows"]').click();
  await dock("documents").waitFor({ state: "detached" });
  assert.ok(!JSON.stringify(home.saved.map((state) => state.layout?.taskbar || [])).includes("documents"));
  assert.deepEqual(home.errors, []);
});
