// The sealed Marketplace as a person meets it: its real screens, kept by the app's own tests in
// capsules/marketplace/sealed/screens.json, drawn by Home's own page at desk and phone size. A small Home of the
// fixture answers in place of the real one.
//   APP_SCREEN_SHOTS=<folder>  keeps a picture of each screen and size
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { inScreen } from "./ci-installed-home-navigation.mjs";
import { createHome, serve, soon } from "./lib/app-screen-fixture.mjs";
import { readable, visible } from "./lib/readable-words.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const screens = JSON.parse(readFileSync(new URL("../capsules/marketplace/sealed/screens.json", import.meta.url), "utf8"));
const SIZES = { desk: { width: 1280, height: 860 }, phone: { width: 360, height: 740 } };
const shots = process.env.APP_SCREEN_SHOTS || "";
let browser, host;

// A page that stands where the desktop does.
const DESKTOP = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>body{margin:0}iframe{border:0;width:100vw;height:100vh;display:block}</style>
<iframe id="app" title="Marketplace" sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts"></iframe>
<script>document.querySelector("#app").src = "${SCREEN_PAGE}?app=marketplace&title=Marketplace&run=r1&home_origin="
  + encodeURIComponent(location.origin) + "#home_token=t1";</script>`;

before(async () => {
  host = await serve(async ({ url, send }) => {
    if (url.pathname !== "/") return false;
    send(200, DESKTOP, "text/html; charset=utf-8");
    return true;
  });
  browser = await (await importProductSmokePlaywright()).chromium.launch(productSmokeLaunchOptions());
});
after(async () => {
  await browser?.close();
  host?.server.closeAllConnections();
  host?.server.close();
});

async function show(name, size) {
  const { elements, rows } = screens[name];
  const home = Object.assign(createHome(), { answersRows: false, title: "Marketplace" });
  home.present(elements);
  for (const [id, all] of Object.entries(rows)) home.put(id, all.map((row, place) => [place, row]));
  host.current.home = home;
  const page = await browser.newPage({ viewport: SIZES[size], hasTouch: size === "phone" });
  page.setDefaultTimeout(10_000);
  const faults = [];
  page.on("pageerror", (error) => faults.push(String(error)));
  await page.goto(host.origin);
  const app = page.frameLocator("#app");
  await app.locator("#screen > *").first().waitFor({ state: "attached" });
  const frame = page.frames().find((one) => one.url().includes("screen.html"));
  return { page, app, frame, home, faults };
}

const shot = async (page, name, size) => {
  if (shots) await page.screenshot({ path: join(shots, `marketplace-${name}-${size}.png`), fullPage: true });
};
const all = async (names, look) => {
  for (const name of names) {
    for (const size of Object.keys(SIZES)) {
      const { page, app, frame, home, faults } = await show(name, size);
      try {
        await look(app, home, size);
        const wide = await frame.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        assert.ok(wide <= 1, `${name} on a ${size} is ${wide}px too wide`);
        assert.deepEqual(faults, []);
        await shot(page, name, size);
      } finally {
        await page.close();
      }
    }
  }
};

// Path 9 of scripts/v3-acceptance reads this sentence the same way in an installed Home.
test("a person can read the whole sentence before they allow an address", async () => {
  for (const size of Object.keys(SIZES)) {
    const { page, frame } = await show("discover", size);
    try {
      const said = frame.getByRole("group", { name: "Permission", exact: true }).getByText(/^Marketplace needs your permission/);
      await said.waitFor();
      const words = await said.innerText();
      await readable(page, frame, words, { timeout: 10_000 });
      // Something that lies over the end of the sentence is found out.
      await said.evaluate((node) => {
        const lid = document.createElement("div");
        const { right, bottom } = node.getBoundingClientRect();
        lid.style.cssText = `position:fixed;z-index:9;left:0;top:${bottom - 24}px;width:${right}px;height:30px;background:#777`;
        node.closest("body").append(lid);
      });
      assert.equal(await visible(page, frame, words), false);
    } finally {
      await page.close();
    }
  }
});

test("Discover shows each shelf with its apps, and a press reaches the app", async () => {
  await all(["discover"], async (app, home, size) => {
    for (const name of ["Installed", "Published by other people", "Apps", "Viewers", "Models"]) {
      const shelf = app.getByRole("group", { name, exact: true });
      await shelf.waitFor();
      assert.equal(await app.getByRole("heading", { name, exact: true }).count(), 1, `${name} is written once`);
    }
    await app.getByText("Marketplace needs your permission to show other people's items").waitFor();
    await app.getByRole("button", { name: /^See all \d+ of Installed$/ }).click();
    await soon("the press arrives", () => home.of("pressed").includes("all-installed"));
    const installed = app.getByRole("group", { name: "Installed", exact: true });
    const row = installed.getByRole("option", { name: /^Library/ });
    await row.scrollIntoViewIfNeeded();
    await row.getByRole("button", { name: "Open", includeHidden: true }).click();
    await soon("the row's press arrives", () => home.of("row_pressed").some(([list, key, id]) => list === "installed" && key === "library" && id === "open"));
    const button = await row.getByRole("button", { name: "Open", includeHidden: true }).boundingBox();
    assert.ok(button.height >= (size === "phone" ? 32 : 24), `the button is ${button.height}px high`);
    const old = installed.getByRole("option", { name: /^Old notes, Withdrawn by its publisher, Withdrawn/ });
    await old.locator(".s-badge", { hasText: /^Withdrawn/ }).waitFor();
  });
});

test("an icon stands whole in its tile, and an empty list says why at its top", async () => {
  await all(["discover"], async (app, home) => {
    const icon = app.getByRole("group", { name: "Installed", exact: true }).locator(".s-row-picture img").first();
    await icon.waitFor();
    assert.equal(await icon.evaluate((it) => getComputedStyle(it).objectFit), "contain");
    const elements = screens.discover.elements.map((element) => element.id !== "installed" ? element
      : { ...element, body: { rows: { ...element.body.rows, total: 0, version: 99, empty: "No apps installed." } } });
    home.present(elements);
    const said = app.getByText("No apps installed.");
    await said.waitFor();
    const [line, list] = [await said.boundingBox(), await app.locator(".s-rows", { has: said }).boundingBox()];
    assert.ok(line.y - list.y < 40, `the sentence stands ${line.y - list.y}px below the top of its list`);
  });
});

test("on a phone Open stands under the name of its app, and never over the icon or the name", async () => {
  await all(["discover"], async (app, home, size) => {
    if (size !== "phone") return;
    const installed = app.getByRole("group", { name: "Installed", exact: true });
    await installed.locator(".s-row-picture img").first().waitFor();
    await soon("no tile has something over something else", () => installed.evaluate((list) => {
      const boxes = (tile, all) => [...tile.querySelectorAll(all)].map((node) => node.getBoundingClientRect());
      const tiles = [...list.querySelectorAll(".s-tiles-row")].filter((tile) => tile.querySelector(".s-row-button"));
      return tiles.length > 1 && tiles.every((tile) => {
        const [button] = boxes(tile, ".s-row-button");
        const whole = tile.getBoundingClientRect();
        return button.height >= 44 && button.bottom <= whole.bottom && button.left >= whole.left && button.right <= whole.right
          && boxes(tile, ".s-row-picture, .s-row-icon, .s-title, .s-second").every((box) => box.bottom <= button.top);
      });
    }));
  });
});

test("the sheet of a new app says what it asks, and Install and Close are both in reach", async () => {
  await all(["offer"], async (app, home, size) => {
    const sheet = app.getByRole("dialog", { name: "Notes" });
    for (const text of ["Publisher key aaaa-bbbb-cccc-dddd", "New publisher", "Save its own data."]) {
      await sheet.getByText(text, { exact: true }).waitFor();
    }
    await sheet.getByRole("heading", { name: "What it asks for" }).waitFor();
    for (const name of ["Install", "Close"]) {
      const box = await sheet.getByRole("button", { name, exact: true }).first().boundingBox();
      assert.ok(box && box.y + box.height <= SIZES[size].height, `${name} is in view`);
    }
    await sheet.getByRole("button", { name: "Install", exact: true }).click();
    await soon("the yes arrives", () => home.of("confirmed").includes("sheet"));
  });
});

test("the sheet of an installed app leads to Open and to Remove", async () => {
  await all(["app"], async (app, home) => {
    const sheet = app.getByRole("dialog", { name: "Notes" });
    // It is longer than the window, and a person begins to read it at its name.
    await sheet.getByRole("heading", { name: "Notes", exact: true }).waitFor();
    const at = await sheet.evaluate((it) => [it.scrollTop, it.scrollHeight > it.clientHeight, document.activeElement.textContent]);
    assert.deepEqual(at, [0, true, "Notes"]);
    await sheet.getByRole("button", { name: "Remove this app" }).click();
    await soon("the press arrives", () => home.of("pressed").includes("remove"));
    await sheet.getByRole("heading", { name: "What it may ask for" }).waitFor();
  });
});

test("a model on its way shows how far it is, and can be stopped", async () => {
  // GitHub's installed journey waits for the interrupted and for the resumed download by this bar.
  const journey = readFileSync(new URL("./ci-installed-home-journey.mjs", import.meta.url), "utf8");
  assert.equal(journey.match(/await downloadAt\(marketplace, /g).length, 2);
  const [, block] = journey.match(/const bar = inScreen\(marketplace, "([a-z-]+)"\)\.locator\("progress"\);/);
  await all(["model"], async (app, home) => {
    const sheet = app.getByRole("dialog", { name: "Qwen 3" });
    await sheet.getByText("1.00 GB of 4.00 GB · 25%").waitFor();
    await sheet.getByRole("progressbar").waitFor();
    assert.deepEqual(await inScreen(app, block).locator("progress").evaluateAll((all) => all.map((one) => [one.value, one.max])),
      [[1_000_000_000, 4_000_000_000]], "the installed journey reads this bar");
    await sheet.getByRole("button", { name: /^Stop/ }).click();
    await soon("the stop arrives", () => home.of("left").includes("getting"));
  });
});

test("Media has its tabs, its filter and each item with one thing to do", async () => {
  await all(["media"], async (app, home) => {
    await app.getByRole("tab", { name: "Explore", selected: true }).waitFor();
    await app.getByRole("tab", { name: "My listings" }).click();
    await soon("the tab arrives", () => home.of("page_shown").length > 0);
  });
  await all(["listing"], async (app, home) => {
    const sheet = app.getByRole("dialog", { name: "Item 4" });
    await sheet.getByRole("button", { name: /^Buy from 0x111111...111111 for \$1$/ }).click();
    await soon("the press arrives", () => home.of("pressed").some((id) => id.startsWith("buy-0x")));
  });
});

test("a paid app shows its price before anything can be installed", async () => {
  await all(["pass"], async (app, home) => {
    const sheet = app.getByRole("dialog", { name: "Notes" });
    await sheet.getByRole("heading", { name: "What you get" }).waitFor();
    assert.equal(await sheet.getByRole("button", { name: "Install", exact: true }).count(), 0);
    await sheet.getByRole("button", { name: "Buy for 0.01 ETH", exact: true }).click();
    await soon("the press names the look and the price", () => home.of("pressed").includes("pass-1-0"));
  });
});

test("numbered copies stand in their four lists, and one is passed on with a form", async () => {
  await all(["copies"], async (app, home) => {
    for (const name of ["For you", "Yours", "Lent to you", "For sale"]) {
      await app.getByRole("heading", { name, exact: true }).waitFor();
    }
    await app.getByRole("button", { name: "Buy for 5 test coins", includeHidden: true }).click();
    await soon("the press names the terms", () => home.of("row_pressed").some(([, , id]) => id === "take-sale-5"));
  });
  await all(["copy"], async (app, home) => {
    const sheet = app.getByRole("dialog", { name: "Game" });
    await sheet.getByRole("radio", { name: "Lend it" }).waitFor({ state: "attached" });
    await sheet.getByLabel("Price in test coins").fill("12");
    await sheet.getByRole("button", { name: "Offer it", exact: true }).click();
    await soon("the form arrives", () => home.of("form_sent").some(([id]) => id === "offer-copy"));
  });
});

test("a person who said no finds the way back", async () => {
  await all(["no-right"], async (app, home) => {
    await app.getByRole("button", { name: "Ask again" }).click();
    await soon("the press arrives", () => home.of("pressed").includes("ask-again"));
  });
});

// The words are Home's (gateway_catalog_service.rs, install_question): who made the app and each thing it asks for.
test("Home's own question before an installation has each ask on a line of its own", async () => {
  const lines = ["A new publisher made it. Key: aaaa-bbbb-cccc-dddd. Home asks you next if you trust it.",
    "What it asks for:", "Read the picture you choose.", "Save its own data."];
  await all(["offer"], async (app, home, size) => {
    home.question({ number: 1, title: "Install “Notes” 1.0.0?", text: lines.join("\n"), yes: "Install", danger: false, passkey: null });
    const question = app.getByRole("dialog", { name: "Install “Notes” 1.0.0?" });
    const text = question.locator("p", { hasText: lines[2] });
    await text.waitFor();
    assert.deepEqual((await text.innerText()).split("\n"), lines);
    for (const name of ["Cancel", "Install"]) {
      const box = await question.getByRole("button", { name, exact: true }).boundingBox();
      assert.ok(box && box.y + box.height <= SIZES[size].height, `${name} is in view`);
    }
    await question.getByRole("button", { name: "Install", exact: true }).click();
    await soon("the yes arrives", () => home.answers.length > 0);
    assert.deepEqual(home.answers.at(-1), { question: { number: 1, consent: { yes: true } } });
  });
});
