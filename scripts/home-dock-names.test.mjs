// Every icon in the Dock says its name, on a computer and on a phone.
import assert from "node:assert/strict";
import test from "node:test";
import { APPS, startHomePages } from "./lib/home-pages-fixture.mjs";

/** Each shown icon of the Dock: its written name, whether all of it can be read, and what a screen reader says. */
const readDock = (desktop) => desktop.evaluate(() => [...document.querySelectorAll(".taskbar .taskbar-item")]
  .filter((item) => item.getClientRects().length > 0)
  .map((item) => {
    const name = item.querySelector(".taskbar-item-name");
    const [place, icon, pill] = [name, item.querySelector(".taskbar-icon"), item.closest(".taskbar")]
      .map((node) => node.getBoundingClientRect());
    return { name: name.textContent, spoken: item.getAttribute("aria-label"), hidden: name.getAttribute("aria-hidden"),
      whole: name.scrollWidth <= name.clientWidth && place.height > 0, under: place.top >= icon.bottom,
      inside: place.left >= pill.left && place.right <= pill.right && place.bottom <= pill.bottom,
      size: parseFloat(getComputedStyle(name).fontSize) };
  }));

test("each icon of the Dock has its whole name under it, on a computer and on a phone", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  for (const [phone, expected] of [
    [false, ["Assistant", "Apps", APPS["chat-room"], APPS.people, APPS.browser, APPS.library, APPS.wallet, APPS.marketplace, APPS.system, "Trash"]],
    [true, ["Assistant", APPS["chat-room"], APPS.people, APPS.browser, APPS.library]],
  ]) {
    const { context, desktop } = await home.visit({ phone });
    const items = await readDock(desktop);
    const names = items.map((item) => item.name);
    for (const name of expected) assert.ok(names.includes(name), `${phone ? "phone" : "computer"}: ${name} is written in ${names}`);
    for (const item of items) {
      const where = `${phone ? "phone" : "computer"}: ${item.name}`;
      assert.ok(item.whole, `${where} is not cut off`);
      assert.ok(item.under && item.inside, `${where} stands under its icon, inside the Dock`);
      assert.ok(item.size >= 11, `${where} is large enough to read`);
      assert.ok(item.spoken.includes(item.name), `${where} is what a screen reader says: ${item.spoken}`);
      assert.equal(item.hidden, "true", `${where} is said once`);
    }
    await context.close();
  }
  assert.deepEqual(home.errors, []);
});

test("a name that is written is not shown a second time under the pointer, a cut one is shown in full", { timeout: 90_000 }, async (t) => {
  const long = "A name that is longer than its place";
  const home = await startHomePages(t, { titles: { ...APPS, wallet: long } });
  const { desktop, dock } = await home.visit();
  const shown = () => desktop.evaluate(() => {
    const label = document.querySelector("#dock-tooltip");
    return label && !label.hidden ? label.textContent : "";
  });
  await dock("library").focus();
  assert.equal(await shown(), "");
  await dock("wallet").focus();
  assert.equal(await shown(), long);
  await dock("library").focus();
  assert.equal(await shown(), "");
  assert.deepEqual(home.errors, []);
});
