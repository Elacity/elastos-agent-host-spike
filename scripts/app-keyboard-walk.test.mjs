// Each app of Home by keyboard alone: real keys on the real pages of the app,
// from the first place to the last, back again, and through one errand each.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { openAppPages, openBrowserPage } from "./lib/app-page-fixture.mjs";
import { APP_NAMES, openApp, openSealedApp } from "./lib/app-walk-pages.mjs";
import { faults, keyboardAt, measureMarks, missed, still, walk } from "./lib/keyboard-walk.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const FINGER = { hasTouch: true, isMobile: true };
const SIZES = {
  window: { marks: true },
  "window, light": { marks: true, theme: "light" },
  "more contrast": { marks: true, contrast: "more" },
  "the system's own colours": { marks: true, forcedColors: "active", colorScheme: "dark" },
  "low window": { viewport: { width: 704, height: 330 } },
  tablet: { viewport: { width: 820, height: 1100 }, factor: "tablet", ...FINGER },
  phone: { viewport: { width: 390, height: 780 }, factor: "phone", ...FINGER },
};

async function open(name, { marks: _marks, ...options } = {}) {
  const opened = name === "sealed" ? await openSealedApp(pages, undefined, options) : await openApp(pages, name, options);
  opened.page.setDefaultTimeout(8000);
  await still(opened.page);
  return opened;
}

for (const name of [...APP_NAMES, "sealed"]) {
  test(`${name}: Tab goes to every place and back, and each has a name and can be seen`, async () => {
    for (const [size, options] of Object.entries(SIZES)) {
      const { context, page } = await open(name, options);
      const there = await walk(page, options);
      await measureMarks(pages.browser, there.places);
      const back = await walk(page, { press: "Shift+Tab" });
      const found = [...faults(there), ...faults(back)];
      for (const frame of page.frames()) found.push(...(await missed(frame, [...there.places, ...back.places])).map((what) => `missed: ${what}`));
      assert.deepEqual(found, [], `${name}, ${size}`);
      assert.equal(back.places.length, there.places.length, `${name}, ${size}: the same places in both directions`);
      // A narrow Inbox is its list and Refresh, until an entry is open.
      assert.ok(there.places.length > (name === "inbox" ? 1 : 2), `${name}, ${size}: there is something to walk`);
      await context.close();
    }
  });
}

/** An app with a person at its keyboard. Names are what a screen reader says. */
async function use(name, options) {
  const opened = await open(name, options);
  const { page } = opened;
  const here = async () => {
    const at = await keyboardAt(page);
    return at ? at.node.evaluate((node) => (node.getAttribute("aria-label") || node.labels?.[0]?.textContent || node.textContent || node.id || node.tagName).trim().replace(/\s+/g, " ")) : "nowhere";
  };
  return {
    ...opened, here,
    async press(...keys) { for (const key of keys) await page.keyboard.press(key); },
    async stands(wanted) {
      let at = await here();
      for (let count = 0; count < 150 && !wanted.test(at); count += 1) {
        await page.evaluate(() => new Promise((done) => { requestAnimationFrame(done); }));
        at = await here();
      }
      assert.match(at, wanted, `${name}: where the keyboard stands`);
    },
    async until(key, wanted) {
      for (let count = 0; count < 40; count += 1) {
        if (wanted.test(await here())) return;
        await page.keyboard.press(key);
      }
      assert.fail(`${name}: ${key} never reached ${wanted}, last ${await here()}`);
    },
    /** What Tab reaches now, when a question or a panel lies over the page. */
    async inside() {
      await still(page);
      const { places, ended } = await walk(page);
      assert.equal(ended, "round");
      assert.deepEqual(faults({ places, ended }), []);
      return places.map((place) => place.name || place.text);
    },
  };
}

test("Library: a folder, the way back, a file with its menu, and the search", async () => {
  const { app, calls, context, press, stands, until } = await use("library");
  const chosen = () => app.locator('.item[aria-selected="true"]').allTextContents().then((names) => names.map((name) => name.trim().split(/\s/)[0]));
  await until("Tab", /^Beta Folder/);
  await press("Enter");
  await stands(/^Up$/);
  assert.ok(calls.some((call) => call.includes("Beta Folder")), "the folder was asked for");
  await press("Enter");
  await until("Tab", /^Beta Folder/);
  await press("ArrowDown");
  await stands(/^Alpha\.txt/);
  assert.deepEqual(await chosen(), ["Alpha.txt"], "Delete and F2 act on what the arrows chose");
  await press("Shift+ArrowDown");
  assert.deepEqual(await chosen(), ["Alpha.txt", "Gamma.txt"], "Shift takes the way there along");
  await press("ArrowUp");
  assert.deepEqual(await chosen(), ["Alpha.txt"]);
  await press("Shift+F10");
  await until("Tab", /^Rename/);
  await press("Escape");
  await stands(/^Alpha\.txt/);
  await until("Shift+Tab", /^Search$/);
  await press("Enter");
  await stands(/^search$/);
  await context.close();
});

test("System: a part is opened, and the question about a passkey opens on No and gives the keyboard back", async () => {
  const { app, context, inside, press, stands, until } = await use("system");
  await until("Tab", /^Appearance$/);
  await press("Enter");
  assert.equal(await app.locator('.settings-sidebar-item[aria-current="page"]').textContent().then((text) => text.trim()), "Appearance");
  await until("Shift+Tab", /^Accounts$/);
  await press("Enter");
  await until("Tab", /^Remove passkey$/);
  await press("Enter");
  await stands(/^Cancel$/);
  assert.deepEqual((await inside()).sort(), ["Cancel", "Remove passkey"]);
  await press("Escape");
  await stands(/^Remove passkey$/);
  await context.close();
});

test("Wallet: Send opens as a question of its own and gives the keyboard back", async () => {
  const { context, inside, press, stands, until } = await use("wallet");
  await until("Tab", /Send$/);
  await press("Enter");
  await stands(/^Send$/);
  const places = await inside();
  assert.ok(places.length >= 3 && places.includes("Cancel") && !places.includes("Activity"), `inside Send: ${places}`);
  await press("Escape");
  await stands(/^↗ Send$/);
  await context.close();
});

test("Inbox: arrows go through the list, and Enter shows an entry", async () => {
  const { app, context, press, stands, until } = await use("inbox");
  await until("Tab", /^Contact request/);
  await press("ArrowDown");
  await stands(/^Home is up to date/);
  await press("Enter");
  await stands(/^Home is up to date/);
  await app.locator("#entry-detail").filter({ hasText: "Version 3.1 runs since today." }).waitFor();
  await context.close();
});

test("Marketplace: See All tells which page came, and the details of an app give the keyboard back", async () => {
  const { context, inside, press, stands, until } = await use("marketplace");
  await until("Tab", /^See All: Apps$/);
  await press("Enter");
  await stands(/^Apps$/);
  await until("Tab", /^Custody$/);
  await press("Enter");
  await stands(/^Close$/);
  assert.equal((await inside()).filter((place) => /^Discover|^Installed/.test(place)).length, 0, "the page below is not reached");
  await press("Escape");
  await stands(/^Custody$/);
  await context.close();
});

test("Assistant: the search, the side bar and the settings", async () => {
  const { context, inside, press, stands, until } = await use("assistant");
  await until("Tab", /^Search chats$/);
  await press("Enter");
  await stands(/^agent-session-search-input$/);
  assert.equal((await inside()).length, 2, "the field and Close");
  await press("Escape");
  await stands(/^Search chats$/);
  await press("Shift+Tab");
  await stands(/^Close sidebar$/);
  await press("Enter");
  await stands(/^Open sessions$/);
  await press("Enter");
  await stands(/^Close sidebar$/);
  await until("Tab", /^Settings$/);
  await press("Enter");
  assert.ok((await inside()).includes("Prompt"), "the settings can be reached");
  await context.close();
});

test("Assistant on a phone: the side bar comes with the keyboard and goes with it", async () => {
  const { context, press, stands, until } = await use("assistant", SIZES.phone);
  await until("Tab", /^Open sessions$/);
  await press("Enter");
  await stands(/^Search chats$/);
  await until("Tab", /New chat$/);
  await until("Shift+Tab", /^Search chats$/);
  await press("Escape");
  await stands(/^Open sessions$/);
  await context.close();
});

test("Chat: another conversation, and the people of Community", async () => {
  const { app, context, inside, page, press, stands, until } = await use("chat-room");
  await until("Tab", /^People$/);
  await press("Enter");
  await stands(/^Close$/);
  assert.deepEqual(await inside(), ["Close"], "the conversation below is not reached");
  await press("Escape");
  await stands(/^People$/);
  await until("Shift+Tab", /^B ?Ben/);
  await press("Enter");
  await app.locator("#conversation-title").filter({ hasText: "Ben" }).waitFor();
  await stands(/^B ?Ben/);
  await until("Tab", /^message-input$|Say something/);
  await page.keyboard.type("Hello");
  assert.equal(await app.locator("#message-input").inputValue(), "Hello");
  await context.close();
});

test("Creator: a payee is taken away, and the keyboard goes on beside it", async () => {
  const { context, press, stands, until } = await use("creator");
  await until("Tab", /^Remove payee$/);
  await press("Enter");
  await stands(/Add payee$/);
  await context.close();
});

test("Browser: from the page to the bar and on through it", async () => {
  const { context, page } = await openBrowserPage(pages);
  await page.keyboard.press("F6");
  const at = () => page.evaluate(() => document.activeElement.getAttribute("aria-label") || document.activeElement.id);
  assert.equal(await at(), "Web address");
  await page.keyboard.press("Tab");
  assert.equal(await at(), "Browser settings");
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Shift+Tab");
  assert.equal(await at(), "Refresh");
  await context.close();
});
