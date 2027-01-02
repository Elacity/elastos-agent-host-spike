#!/usr/bin/env node
// What stands on the desktop can be met and read, in a real browser
// (scripts/lib/home-desk-stage.mjs): on a phone each button takes a finger and no
// text is smaller than 12 px, nothing scrolls sideways, a window shows its buttons
// without a mouse, the Dock writes the whole name of each app, and the chosen line
// of a menu and a notice can be read in both looks and with every accent.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { glassKeyboard } from "./lib/glass-keyboard.mjs";
import { endBrowser, ENGINE, open, rect, serve, until } from "./lib/home-desk-stage.mjs";
import { lowestContrast } from "./lib/lowest-contrast.mjs";

const finger = { isMobile: ENGINE === "chromium", hasTouch: true };
const PHONES = { "a phone": { width: 390, height: 844 }, "a phone held sideways": { width: 844, height: 390 } };
const TABLET = { width: 820, height: 1180 };
const TARGET = 44, TEXT = 12;
const LOOKS = ["light", "dark"].flatMap((theme) => ["blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite"]
  .map((accent) => [theme, accent]));

const APPS = ["chat-room", "library", "wallet", "marketplace", "system"];
// Whatever a step finds, its Home ends with it, or this script never does.
const homes = [];
async function visit(size, options = {}, change = () => {}) {
  const server = await serve();
  homes.push(server);
  server.home.state.layout = { taskbar: APPS, homeDock: APPS.slice(0, 4), desktop: {}, desktopHidden: [], firstWishDue: false };
  change(server);
  const me = await open(server, { viewport: size, reducedMotion: "reduce", ...options });
  await until("the apps are there", async () => await me.desk.locator(".taskbar-item").count() > 0);
  return { ...me, server };
}

/** The buttons that are too small for a finger, the texts that are too small to read, and whether the page scrolls sideways. */
const measure = (page) => page.evaluate(([target, text]) => {
  const seen = (node) => {
    if (node.closest("[hidden], [aria-hidden='true'], [inert]") || !node.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
    const box = node.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0 || box.bottom <= 0 || box.right <= 0 || box.top >= innerHeight || box.left >= innerWidth) return false;
    // What lies under something else is not there for a finger.
    const at = document.elementFromPoint(Math.min(innerWidth - 1, Math.max(0, box.x + box.width / 2)), Math.min(innerHeight - 1, Math.max(0, box.y + box.height / 2)));
    return !at || node.contains(at) || at.contains(node);
  };
  const named = (node) => node.closest("[data-id]")?.dataset.id || node.className || node.tagName;
  // The handles at the edges of a window are for a mouse, and the page of an app is its own.
  // The handle that brings the Dock back over an app is a low strip at the lower edge, by design.
  const own = (node) => !node.closest("[data-frame], iframe, .window-resize-handle, .phone-dock-handle");
  const root = document.querySelector("#home-desktop");
  const targets = [...root.querySelectorAll("button, a[href], [role='button'], [role='tab'], [role='option'], [role='menuitem'], [role='switch'], input, select, textarea")]
    .filter((node) => own(node) && seen(node));
  const small = targets.map((node) => [node, node.getBoundingClientRect()]).filter(([, box]) => Math.min(box.width, box.height) < target - 0.5)
    .map(([node, box]) => `${named(node)} ${Math.round(box.width)}x${Math.round(box.height)}`);
  const words = [];
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walk.nextNode(); node; node = walk.nextNode()) {
    const parent = node.parentElement;
    if (node.textContent.trim() && own(parent) && seen(parent) && parseFloat(getComputedStyle(parent).fontSize) < text) {
      words.push(`${named(parent)} ${getComputedStyle(parent).fontSize}: ${node.textContent.trim().slice(0, 30)}`);
    }
  }
  return { count: targets.length, small: [...new Set(small)], words: [...new Set(words)],
    sideways: document.documentElement.scrollWidth - document.documentElement.clientWidth };
}, [TARGET, TEXT]);

let failed = 0;
async function step(name, run) {
  try {
    await run();
    console.log(`ok ${ENGINE}: ${name}`);
  } catch (error) {
    failed += 1;
    console.log(`not ok ${ENGINE}: ${name}\n${error.stack}`);
  } finally {
    for (const server of homes.splice(0)) await server.close();
  }
}

for (const [where, size] of Object.entries(PHONES)) {
  await step(`on ${where} each button takes a finger and each word can be read`, async () => {
    const me = await visit(size, finger);
    const wrong = [];
    const look = async (what) => {
      await me.page.waitForTimeout(250);
      const { count, small, words, sideways } = await measure(me.page);
      await me.shot(`${what}-${size.width}`);
      if (count === 0) wrong.push(`${what}: nothing to press`);
      for (const one of small) wrong.push(`${what}: ${one}`);
      for (const one of words) wrong.push(`${what}: ${one}`);
      if (sideways > 0) wrong.push(`${what}: ${sideways} px too wide`);
    };
    const shut = async (panel) => {
      await me.page.keyboard.press("Escape");
      await me.desk.locator(panel).waitFor({ state: "detached" });
    };
    await look("the start screen");
    for (const cell of ["bar.home", "bar.search", "bar.status", "bar.clock"]) {
      await me.cell(cell).tap();
      await me.desk.locator(".desk-panel").waitFor();
      await look(cell);
      if (cell === "bar.status") {
        await me.cell("status.accent.custom").tap();
        await me.cell("status.accent-hex").waitFor();
        await look("the own colour");
      }
      if (cell === "bar.search") {
        await me.page.keyboard.type("l");
        await me.desk.locator('.desk-panel [role="option"]').first().waitFor();
        await look("what a search finds");
      }
      await shut(".desk-panel");
    }
    await me.desk.locator(".phone-home-app", { hasText: "System" }).or(me.dock("dock.app.wallet")).first().tap();
    await me.desk.locator(".window").first().waitFor();
    await look("an app");
    await me.cell("bar.wallet").tap();
    await me.desk.locator('.desk-rail[data-rail="wallet"][data-shown="true"]').waitFor();
    await look("Wallet beside the windows");
    await me.close();
    assert.deepEqual(wrong, []);
  });
}

// The page of this stage has no relay for the keyboard yet. It gets Home's own.
const glass = async (page, height) => {
  await page.evaluate(async () => {
    window.unbindGlass ??= (await import("/apps/home/home-keyboard-inset.js")).bindKeyboardInsetRelay({ post: window.tellDesk });
  });
  await glassKeyboard(page, height);
};

// The WebKit of a test takes no finger for one, so there only the width makes a phone.
const SIDEWAYS = ENGINE === "webkit" ? { width: 640, height: 390 } : PHONES["a phone held sideways"];
// The height of the keyboard of a phone, and what is left above it.
for (const [where, size, keyboard] of [["a phone", PHONES["a phone"], 336], ["a phone held sideways", SIDEWAYS, 200]]) {
  await step(`the keyboard of ${where} covers nothing that a person writes in`, async () => {
    const me = await visit(size, finger);
    const above = size.height - keyboard;
    const wrong = [];
    const comes = async (inset) => {
      await glass(me.page, inset);
      await until(`the desktop knows of ${inset} px`, () => me.page.evaluate((height) =>
        getComputedStyle(document.querySelector(".home-gui-shell")).getPropertyValue("--keyboard-inset").trim() === `${height}px`, inset));
    };
    // What stands there ends above the keyboard while it is up, with its field, and is as before when it is gone.
    const look = async (what, place, field) => {
      await place.waitFor();
      const before = await rect(place);
      if (before.y + before.h <= above) wrong.push(`${what} proves nothing: it ends at ${before.y + before.h}`);
      if (field) await field.focus();
      await comes(keyboard);
      const box = await rect(place);
      if (box.y + box.h > above) wrong.push(`${what} ends at ${box.y + box.h}, the keyboard begins at ${above}`);
      if (box.h < 44) wrong.push(`${what} is ${box.h} px high`);
      // What an app has at its lower edge is cut off where the app is higher than its place.
      for (const app of await place.locator(".window-body").all()) {
        const { y, h } = await rect(app);
        if (y + h > box.y + box.h) wrong.push(`the app in ${what} ends at ${y + h}, and its place at ${box.y + box.h}`);
      }
      const bar = await rect(me.desk.locator(".toolbar"));
      if (box.y < bar.y + bar.h) wrong.push(`${what} begins at ${box.y}, over the bar, which ends at ${bar.y + bar.h}`);
      if (field) {
        const at = await rect(field);
        if (at.y < box.y || at.y + at.h > box.y + box.h) wrong.push(`${what}: its field stands at ${JSON.stringify(at)}, and the place at ${JSON.stringify(box)}`);
      }
      await me.shot(`${what}-keyboard-${size.width}`);
      await comes(0);
      assert.deepEqual(await rect(place), before, `${what} is as before`);
    };
    const start = me.desk.locator(".desk-home");
    const tiles = await rect(start);
    await comes(keyboard);
    assert.deepEqual(await rect(start), tiles, "the start screen keeps its rows");
    await comes(0);

    await me.cell("bar.search").tap();
    // More answers than there is room for.
    me.server.files = Array.from({ length: 30 }, (_, at) => ({ uri: `localhost://Users/ann/Documents/letter ${at}.md`, name: `letter ${at}.md`, kind: "file", mime: "text/markdown" }));
    const search = me.desk.locator('.desk-panel[data-kind="search"]');
    await search.locator("input").fill("e");
    await until("the answers reach below the edge of the keyboard", async () => {
      const { y, h } = await rect(search);
      return y + h > above;
    });
    await look("Search", search, search.locator("input"));
    // A long list is gone through with the arrow keys, and the field stays where it is.
    await comes(keyboard);
    const place = await rect(search.locator("input"));
    const lines = search.locator('[role="option"]'), chosen = search.locator('[role="option"][aria-selected="true"]');
    const last = await lines.count() - 1;
    const at = () => lines.evaluateAll((all) => all.findIndex((one) => one.getAttribute("aria-selected") === "true"));
    for (let next = await at() + 1; next <= last; next += 1) {
      await me.page.keyboard.press("ArrowDown");
      await until(`line ${next} of ${last} is chosen`, async () => await at() === next);
    }
    assert.deepEqual(await rect(search.locator("input")), place, "the field stays in place");
    const [line, list] = [await rect(chosen), await rect(search.locator(".desk-panel-parts"))];
    if (line.y < list.y || line.y + line.h > Math.min(above, list.y + list.h)) wrong.push(`the chosen line at ${JSON.stringify(line)}, its list at ${JSON.stringify(list)}`);
    if (place.y + place.h > list.y) wrong.push(`the list at ${JSON.stringify(list)} lies over the field at ${JSON.stringify(place)}`);
    await comes(0);
    await me.page.keyboard.press("Escape");
    await search.waitFor({ state: "detached" });

    await me.cell("bar.status").tap();
    const status = me.desk.locator('.desk-panel[data-kind="status"]');
    await me.cell("status.accent.custom").tap();
    await look("Status", status, status.locator('[data-id="status.accent-hex"]'));
    await me.page.keyboard.press("Escape");
    await status.waitFor({ state: "detached" });

    await me.dock("dock.app.library").tap();
    await look("the window of an app", me.window("library"));
    await me.cell("bar.wallet").tap();
    await look("Wallet", me.desk.locator('.desk-rail[data-rail="wallet"][data-shown="true"]'));
    await me.close();
    assert.deepEqual(wrong, []);
  });
}

// A tablet that lies on its side, or shares its screen: the desktop of a computer, with a keyboard of glass.
await step("the keyboard of a tablet covers nothing that Search and the list of apps have found", async () => {
  const size = { width: 820, height: 600 }, keyboard = 300, above = size.height - keyboard;
  const me = await visit(size, finger);
  await me.dock("dock.app.library").tap();
  const window = me.window("library");
  const stands = await rect(window);
  me.server.files = Array.from({ length: 30 }, (_, at) => ({ uri: `localhost://Users/ann/Documents/letter ${at}.md`, name: `letter ${at}.md`, kind: "file", mime: "text/markdown" }));
  const wrong = [];
  for (const [kind, button] of [["search", me.cell("bar.search")], ["apps", me.dock("dock.apps")]]) {
    await button.tap();
    const panel = me.desk.locator(`.desk-panel[data-kind="${kind}"]`), field = panel.locator("input");
    await field.tap();
    if (kind === "search") {
      await field.fill("e");
      await panel.locator('[role="option"]', { hasText: "letter" }).first().waitFor();
    }
    await until(`${kind} reaches below the edge of the keyboard`, async () => {
      const { y, h } = await rect(panel);
      return y + h > above;
    });
    // The WebKit of a test takes no finger for one.
    if (await me.page.evaluate(() => document.body.dataset.pointer === "coarse")) {
      const [high, letters] = [(await rect(field)).h, await field.evaluate((node) => parseFloat(getComputedStyle(node).fontSize))];
      if (high < TARGET || letters < 16) wrong.push(`the field of ${kind}: ${high} px high, letters of ${letters} px`);
    }
    const before = await rect(panel);
    await glass(me.page, keyboard);
    await until("Home's page knows of the keyboard", () => me.page.evaluate((height) =>
      document.documentElement.style.getPropertyValue("--home-keyboard-inset") === `${height}px`, keyboard));
    const inSight = async () => {
      const [box, at, list] = [await rect(panel), await rect(field), await rect(panel.locator(".desk-panel-parts"))];
      return box.y + box.h <= above && at.y >= box.y && at.y + at.h <= list.y && list.h >= 44 && list.y + list.h <= above;
    };
    await until(`${kind} ends above the keyboard`, inSight).catch(async (error) => wrong.push(`${error.message}: ${JSON.stringify(await rect(panel))}`));
    await me.shot(`${kind}-keyboard-tablet`);
    assert.deepEqual(await rect(window), stands, "the window behind it stays as it is");
    await glass(me.page, 0);
    // The button of the Dock gave way under the finger while the list opened. The list stands above the button at rest.
    const back = kind === "apps" ? { ...before, y: (await rect(button)).y - before.h - 8 } : before;
    await until(`${kind} is as before`, async () => JSON.stringify(await rect(panel)) === JSON.stringify(back), { seen: async () => [back, await rect(panel)] });
    await me.page.keyboard.press("Escape");
    await panel.waitFor({ state: "detached" });
  }
  await me.close();
  assert.deepEqual(wrong, []);
});

for (const [where, size, options] of [["a computer", { width: 1440, height: 900 }, {}], ["a tablet", TABLET, finger]]) {
  await step(`the buttons of a window can be seen and met on ${where}`, async () => {
    const me = await visit(size, options);
    await me.dock("dock.app.library").click();
    const window = me.window("library");
    await window.waitFor();
    await me.page.mouse.move(5, size.height - 5);
    await rect(window);
    await me.page.waitForTimeout(400);
    const buttons = await window.locator(".window-action-btn").evaluateAll((all) => all.map((button) => {
      const { left, right, top, bottom } = button.getBoundingClientRect();
      const x = (left + right) / 2, y = (top + bottom) / 2;
      const mine = (dx, dy) => document.elementFromPoint(x + dx, y + dy)?.closest(".window-action-btn") === button;
      const reach = (dx, dy) => { let far = 0; while (far < 60 && mine(dx * (far + 0.5), dy * (far + 0.5))) far += 0.5; return far; };
      return { name: button.getAttribute("aria-label"), wide: reach(-1, 0) + reach(1, 0), high: reach(0, -1) + reach(0, 1),
        sign: Number(getComputedStyle(button.querySelector("img")).opacity) * Number(getComputedStyle(button).opacity) };
    }));
    await me.close();
    assert.deepEqual(buttons.map(({ name }) => name), ["Close", "Put away", "Full screen"]);
    for (const { name, sign, wide, high } of buttons) {
      assert.ok(sign >= 0.8, `${name} shows its sign: ${sign}`);
      // One pixel for the rounding at both edges.
      if (options.hasTouch) assert.ok(wide >= 43 && high >= 43, `${name} takes a finger: ${wide} x ${high}`);
      else assert.ok(wide <= 13, `${name} keeps its size with a mouse: ${wide}`);
    }
  });
}

for (const [where, size, options] of [["a computer", { width: 1440, height: 900 }, {}], ["a phone", PHONES["a phone"], finger]]) {
  await step(`each icon of the Dock has its whole name under it on ${where}`, async () => {
    const me = await visit(size, options);
    const items = await me.desk.locator(".taskbar .taskbar-item").evaluateAll((all) => all.filter((item) => item.getClientRects().length > 0).map((item) => {
      const name = item.querySelector(".taskbar-item-name");
      const [place, icon, pill] = [name, item.querySelector(".taskbar-icon"), item.closest(".taskbar")].map((node) => node?.getBoundingClientRect());
      return { name: name?.textContent, spoken: item.getAttribute("aria-label"), size: name && parseFloat(getComputedStyle(name).fontSize),
        whole: name && name.scrollWidth <= name.clientWidth && place.height > 0,
        place: name && place.top >= icon.bottom && place.left >= pill.left && place.right <= pill.right && place.bottom <= pill.bottom };
    }));
    await me.close();
    assert.ok(items.length >= 4, "the Dock has its apps");
    for (const item of items) {
      assert.ok(item.name && item.whole && item.place && item.size >= 11, JSON.stringify(item));
      assert.ok(item.spoken?.includes(item.name), `a screen reader says it: ${JSON.stringify(item)}`);
    }
  });
}

await step("a mouse and keyboard keep Dock names inside their columns at 640px", async () => {
  const me = await visit({ width: 640, height: 844 }, { reducedMotion: "no-preference" });
  try {
    assert.ok(await me.page.evaluate(() => matchMedia("(hover: hover) and (pointer: fine)").matches));
    const item = me.dock("dock.app.library");
    const check = async (state) => {
      assert.ok(await item.evaluate((button, state) => button.matches(state), state), state);
      assert.equal(await item.locator(".taskbar-item-name").evaluate((name) => getComputedStyle(name).overflow), "hidden", state);
    };
    await item.hover();
    await check(":hover");
    const icons = await me.desk.locator(".taskbar-item[data-target] .taskbar-icon").all();
    assert.equal(icons.length, 4);
    for (const icon of icons) {
      await rect(icon);
      assert.equal(await icon.evaluate((node) => getComputedStyle(node).transform), "none");
    }
    await me.page.mouse.move(0, 0);
    await me.page.keyboard.press("Tab");
    await item.focus();
    await check(":focus-visible:not(:hover)");
  } finally {
    await me.close();
  }
});

// Rotate all four pins so that each app appears both in the Dock and on the
// start screen. Assistant stays in the Dock. File-only apps have no phone tile
// (capsules/home-desk/src/places.rs).
const pins = [
  APPS.slice(0, 4), ["system", "people", "browser", "inbox"],
  ["media-viewer", "gba-emulator", "gba-nonogram", "creator"], ["custody", "helper", "agent-host", "gba-ucity"],
];
const names = (language) => {
  const words = JSON.parse(readFileSync(new URL(`../words/${language}/home-gui.json`, import.meta.url)));
  const given = { helper: "Helper", "agent-host": "Agent Host", "gba-ucity": "uCity Advance" };
  return Object.fromEntries(["assistant", ...pins.flat()].map((id) =>
    [id, given[id] || words[`home-gui.app_${id.replaceAll("-", "_")}`]]));
};
const english = names("en");
for (const language of ["en", "de"]) for (const group of pins) {
  await step(`whole phone names in ${language} with ${group.join(", ")} pinned`, async () => {
    const me = await visit(PHONES["a phone"], finger, ({ home }) => {
      home.state.layout.homeDock = group;
      home.summary.appearance.language = language;
      const app = home.summary.targets.find(({ target }) => target === "marketplace");
      for (const [target, title] of Object.entries(english)) {
        if (!home.summary.targets.some((entry) => entry.target === target)) home.summary.targets.push({ ...app, target, title });
      }
    });
    const titles = names(language);
    try {
      const sizes = [[320, 844], [360, 844], [390, 844], [844, 390]];
      // With Marketplace pinned, larger letters take the fourth row away.
      // All twelve tiles must then fit in the three remaining rows.
      if (group === pins[0]) sizes.push([320, 622]);
      for (const [width, height] of sizes) {
        await me.page.setViewportSize({ width, height });
        let normalHeight;
        for (const large of [false, true]) {
          const where = `${width}×${height} ${language} ${large ? "large" : "normal"}`;
          await me.page.evaluate(async (large) => {
            // Use the host's system letters on both Mac and Linux.
            document.querySelector(".home-gui-shell").style.setProperty("--el-font", "system-ui, sans-serif");
            document.documentElement.style.fontSize = large ? "130%" : "100%";
            await document.fonts.ready;
          }, large);
          // The observer changes the space for the grid. The view returns its
          // new rows in a later turn (home-desk/src/desk/keys.rs, phone_grid).
          const grid = await until(`${where} Dock height and painted grid`, () => me.page.evaluate(() => {
            const dock = document.querySelector(".taskbar");
            const pages = document.querySelector(".desk-home-pages");
            const height = document.querySelector(".home-gui-shell").style.getPropertyValue("--phone-dock-height");
            const rows = Math.max(1, Math.floor((pages.clientHeight - 12) / 100));
            const columns = innerWidth > innerHeight ? 6 : 4;
            if (height !== `${dock.offsetHeight}px` || Number(pages.style.getPropertyValue("--rows")) !== rows ||
              Number(pages.style.getPropertyValue("--columns")) !== columns) return false;
            return { rows, height: dock.offsetHeight, count: pages.childElementCount,
              clear: pages.closest(".desk-home").getBoundingClientRect().bottom <= dock.getBoundingClientRect().top };
          }));
          assert.ok(grid.clear, `${where} the start screen ends above the Dock`);
          if (!large) normalHeight = grid.height;
          else assert.ok(grid.height > normalHeight, `${where} Dock grew`);
          if (height === 622) assert.equal(grid.rows, large ? 3 : 4, where);
          const read = (first) => me.page.evaluate((first) => {
            const dock = document.querySelector(".taskbar").getBoundingClientRect();
            // The row within the pill cuts what is wider than itself.
            const row = document.querySelector(".desk-dock-row").getBoundingClientRect();
            const tiles = ".desk-home-page:not([inert]) .phone-home-app";
            return [...document.querySelectorAll(first ? ".taskbar-item, " + tiles : tiles)].map((button) => {
              const pin = button.matches(".taskbar-item");
              const label = button.querySelector(".taskbar-item-name, .phone-home-title");
              const box = label.getBoundingClientRect(), cell = button.getBoundingClientRect();
              const icon = button.querySelector(".taskbar-icon, .phone-home-icon").getBoundingClientRect();
              const range = document.createRange();
              range.selectNodeContents(label);
              const lines = [...range.getClientRects()];
              return { id: button.dataset.id, name: label.textContent, spoken: button.getAttribute("aria-label"),
                size: parseFloat(getComputedStyle(label).fontSize),
                whole: getComputedStyle(label).webkitLineClamp !== "1" &&
                  label.scrollWidth <= label.clientWidth && label.scrollHeight <= label.clientHeight &&
                  lines.length > 0 && lines.every((line) => line.left >= cell.left && line.right <= cell.right &&
                    line.top >= box.top - 1 && line.bottom <= box.bottom + 1),
                place: icon.height > 0 && box.top >= icon.bottom && box.bottom <= cell.bottom &&
                  cell.left >= 0 && cell.right <= innerWidth && cell.bottom <= innerHeight &&
                  (pin ? cell.left >= row.left - 0.01 && cell.right <= row.right + 0.01 && cell.bottom <= dock.bottom : cell.bottom <= dock.top) };
            });
          }, first);
          const items = [];
          for (let at = 0; at < grid.count; at++) {
            const page = me.desk.locator(`.desk-home-page[data-page="${at}"]:not([inert])`);
            if (await page.count() === 0) await me.cell(`page.${at}`).tap();
            await page.waitFor();
            items.push(...await read(at === 0));
          }
          assert.equal(items.length, Object.keys(titles).length, where);
          for (const [app, title] of Object.entries(titles)) {
            const id = app === "assistant" ? "dock.assistant" : (group.includes(app) ? "dock.app." : "tile.") + app;
            const item = items.find((one) => one.id === id);
            assert.equal(item?.name, title, `${where} ${id}`);
            // WebKit keeps a size in single precision and says 15.599999.
            assert.ok(item.whole && item.place && Math.abs(item.size - (large ? 15.6 : TEXT)) < 0.001, `${where} ${JSON.stringify(item)}`);
            if (id.startsWith("dock.")) assert.ok(item.spoken?.includes(title), `${where} ${id}`);
          }
        }
      }
    } finally {
      await me.close();
    }
  });
}

await step("the chosen line of a menu and a notice can be read in both looks with every accent", async () => {
  const me = await visit({ width: 1280, height: 800 }, {}, (server) => {
    server.home.summary.notifications = { unread_count: 0, attention_count: 0, entries: [] };
  });
  const read = async (what, selector, least) => {
    for (const [theme, accent] of LOOKS) {
      await me.page.evaluate(([light, colour]) => {
        const { documentElement: html } = document;
        if (light) html.dataset.elTheme = "light"; else delete html.dataset.elTheme;
        html.dataset.elAccent = colour;
        for (const motion of document.getAnimations()) motion.finish();
      }, [theme === "light", accent]);
      const { count, lowest, worst } = await me.page.evaluate(lowestContrast, selector);
      assert.ok(count > 0, `${what} is there`);
      assert.ok(lowest >= least, `${what}, ${theme}, ${accent}: "${worst}" has ${lowest.toFixed(2)} : 1`);
    }
  };
  const chosen = ':is([aria-selected="true"], .on, :hover, :focus-visible)';
  await me.cell("bar.home").click();
  const first = me.desk.locator(".desk-panel button").first();
  await first.waitFor();
  await first.hover();
  await read("the ElastOS menu", `.desk-panel .desk-cell${chosen} .desk-cell-label`, 3);
  await me.page.keyboard.press("Escape");
  await me.page.keyboard.press("Control+Space");
  await me.page.keyboard.type("mark");
  await me.desk.locator('.desk-panel [aria-selected="true"]').waitFor();
  await read("the first answer of Search", '.desk-panel [aria-selected="true"] :is(.desk-cell-label, .desk-cell-detail)', 3);
  await me.page.keyboard.press("Escape");
  me.server.home.summary.notifications = { unread_count: 1, attention_count: 1, entries: [
    { id: "w1", source_app: "wallet", kind: "wallet_approval_request", title: "Pay?", body: "Marketplace asks for a payment.",
      created_at: Math.floor(Date.now() / 1000), read: false, action_ref: { app: "wallet", action_id: "wallet-review-request:1" } }] };
  await me.page.evaluate(() => window.refresh());
  await me.desk.locator(".desk-toast").waitFor();
  await me.page.mouse.move(5, 795);
  await read("a notice", ".desk-toast-words :is(strong, p)", 4.5);
  await me.close();
});

await endBrowser();
console.log(failed === 0 ? "home-desk-sizes-smoke: PASS" : `home-desk-sizes-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
