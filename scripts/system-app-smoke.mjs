// Every screen of the System app as a person meets it, in Home's own page at the
// width of a desk and of a phone. The screens come from the app's own tests
// (capsules/system/src/tests.rs), which keep the file below current.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each screen
//   APP_SCREEN_ONLY=<words>      tries the screens with these words in their name
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { createHome, serve, soon } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const SCREENS = Object.entries(JSON.parse(await readFile(new URL("./lib/system-app-screens.json", import.meta.url), "utf8")));
const only = process.env.APP_SCREEN_ONLY || "";
const wanted = SCREENS.filter(([name]) => name.includes(only));
assert.ok(wanted.length > 0, "there is a screen to draw");

const kindOf = (element) => typeof element.body === "string" ? element.body : Object.keys(element.body)[0];
const bodyOf = (element) => element.body[kindOf(element)];
const textOf = (spans) => spans.map((span) => span.text).join("");
/** What a person must be able to read: headings, buttons, switches and rows. */
function wordsOf({ elements, rows }) {
  const said = [];
  for (const element of elements) {
    const [kind, body] = [kindOf(element), bodyOf(element)];
    if (kind === "text") said.push(textOf(body.spans));
    if (["button", "toggle", "field", "choice", "slider", "file_button"].includes(kind)) said.push(body.label);
    if (kind === "button" && body.badge) said.push(body.badge.label);
    if (kind === "status") said.push(body.text);
    if (kind === "dialog") said.push(body.title, body.confirm, body.cancel);
  }
  for (const list of Object.values(rows)) for (const row of list.slice(0, 3)) said.push(textOf(row.cells[0]));
  return said.map((text) => text.replace(/\s+/g, " ").trim()).filter(Boolean);
}

async function open(engine, origin, current, size) {
  const home = createHome();
  home.answersRows = false;
  current.home = home;
  const context = await engine.newContext(size);
  context.setDefaultTimeout(8_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error" && message.text().includes("could not be drawn")) errors.push(message.text());
  });
  home.present([]);
  await page.goto(`${origin}${SCREEN_PAGE}?app=system&title=System&run=r1&home_origin=${encodeURIComponent(origin)}#home_token=t1`);
  return { home, page, context, errors };
}

/** What is wrong with the page as it stands, for a person who looks and presses. */
const wrong = (phone) => {
  const seen = (node) => node.checkVisibility({ opacityProperty: true });
  const screen = document.querySelector("#screen");
  const faults = [];
  const wide = Math.max(document.documentElement.scrollWidth - innerWidth, screen.scrollWidth - screen.clientWidth);
  if (wide > 0) faults.push(`the page is ${wide} px too wide`);
  // A question of the app stands above its screen, not in it.
  const all = (wanted) => [...document.querySelectorAll("#screen, [role=dialog], [role=alertdialog]")].flatMap((place) => [...place.querySelectorAll(wanted)]).filter(seen);
  const controls = all("button, input, textarea, select, [role=option], [role=row]");
  for (const node of controls) {
    const box = (["checkbox", "radio"].includes(node.type) ? node.closest("label") || node : node).getBoundingClientRect();
    const said = node.getAttribute("aria-label") || node.getAttribute("aria-labelledby") || node.labels?.length || node.textContent.trim();
    if (!said) faults.push(`it has no name: ${node.outerHTML.slice(0, 120)}`);
    if (box.right > innerWidth + 1 || box.left < -1) faults.push(`it stands beside the page: ${node.outerHTML.slice(0, 120)}`);
    if (phone && box.width > 0 && box.height < 43.5 && !node.closest(".s-head, .s-fold")) faults.push(`too small for a finger, ${box.height}: ${node.outerHTML.slice(0, 120)}`);
  }
  for (const node of all("button")) {
    if (node.scrollWidth > node.clientWidth + 1) faults.push(`its words are cut off: ${node.textContent}`);
  }
  return faults;
};

async function drawn({ home, page, errors }, name, screen, phone) {
  home.rows = {};
  home.present([]);
  home.present(screen.elements);
  for (const [id, rows] of Object.entries(screen.rows)) if (rows.length > 0) home.put(id, rows.map((row, place) => [place, row]));
  const everything = async () => (await page.locator("body").evaluate((node) =>
    [node.textContent, ...[...node.querySelectorAll("[aria-label], [placeholder]")].flatMap((it) => [it.getAttribute("aria-label"), it.placeholder])]
      .join(" ").replace(/\s+/g, " ")));
  const words = wordsOf(screen);
  let missing = words;
  await soon(`every word of ${name}`, async () => {
    const there = await everything();
    missing = words.filter((text) => !there.includes(text));
    return missing.length === 0;
  }).catch(() => assert.deepEqual(missing, [], "a person cannot read this"));
  assert.deepEqual(await page.evaluate(wrong, phone), []);
  assert.deepEqual(errors.splice(0), []);
}

/** The whole of a screen, also what a person would scroll to. */
async function photograph(page, viewport, path) {
  const high = await page.locator("#screen").evaluate((node) => node.scrollHeight);
  await page.setViewportSize({ ...viewport, height: Math.max(viewport.height, high) });
  await page.screenshot({ path });
  await page.setViewportSize(viewport);
}

/** What a person does on the page reaches the app as the app understands it. */
const DOES = {
  async "Home view"({ home, page }) {
    const first = home.of("pressed").length;
    const current = page.getByRole("button", { name: /^Desktop\s*Current$/ });
    const terminal = page.getByRole("button", { name: "Terminal", exact: true });
    await current.click();
    await current.press("Space");
    await current.press("Enter");
    await terminal.click();
    await terminal.click();
    const presses = () => home.of("pressed").slice(first);
    await soon("all five view presses", () => presses().length >= 5);
    assert.deepEqual(presses(), ["view.home-desk", "view.home-desk", "view.home-desk", "view.home-cli", "view.home-cli"]);
    assert.equal(await terminal.count(), 1, "a delivery receipt cannot mark Terminal");
    assert.equal(await page.getByRole("radio").count(), 0);
  },
  async "Home view waiting"({ home, page }) {
    const first = home.of("pressed").length;
    const desktop = page.getByRole("button", { name: "Desktop", exact: true });
    const current = page.getByRole("button", { name: /^Desktop\s*Current$/ });
    const terminal = page.getByRole("button", { name: "Terminal", exact: true });
    const expected = [];
    async function hold(button, screen, after, id) {
      await button.hover();
      const label = await button.locator(".s-word").boundingBox();
      await page.mouse.move(label.x + label.width / 2, label.y + label.height / 2);
      await page.mouse.down();
      try {
        home.present(SCREENS.find(([name]) => name === screen)[1].elements);
        await after.waitFor();
      } finally {
        await page.mouse.up();
      }
      expected.push(id);
      await soon(`release ${id} after ${screen}`, () => home.of("pressed").length >= first + expected.length);
      assert.deepEqual(home.of("pressed").slice(first), expected);
    }
    await hold(desktop, "Home view", current, "view.home-desk");
    await hold(current, "Home view waiting", desktop, "view.home-desk");
    await hold(terminal, "Home view", current, "view.home-cli");
  },
  async "Home view refused"({ home, page }) {
    const first = home.of("pressed").length;
    for (const name of ["Desktop", "Terminal", "Try again"]) {
      await page.getByRole("button", { name, exact: true }).click();
    }
    await soon("both views and retry", () => home.of("pressed").length >= first + 3);
    assert.deepEqual(home.of("pressed").slice(first), ["view.home-desk", "view.home-cli", "views.again"]);
  },
  async Appearance({ home, page }) {
    const { elements } = SCREENS.find(([name]) => name === "Appearance")[1];
    for (const control of ["dock", "sounds"]) {
      const { label, on } = elements.find(element => element.id === control).body.toggle;
      const toggle = page.getByRole("switch", { name: label, exact: true });
      assert.equal(await toggle.isChecked(), on);
      await toggle.click();
      await soon(label, () => home.of("toggled").some(([id, value]) => id === control && value === !on));
    }
    const choice = elements.find((element) => element.id === "theme").body.choice;
    const other = choice.options.find((option) => !choice.chosen.includes(option.key));
    await page.getByRole("radio", { name: other.label }).first().click()
      .catch(() => page.getByRole("button", { name: other.label }).first().click());
    await soon("the other colours", () => home.of("chosen").some(([id, [key]]) => id === "theme" && key === other.key));
    for (const [name, slider] of [["How dark, in percent", "strength"], ["How bright, in percent", "tint.bright"]]) {
      await page.getByRole("slider", { name }).focus();
      await page.keyboard.press("ArrowLeft");
      await soon(name, () => home.of("slid").some(([id]) => id === slider));
    }
  },
  async Security({ home, page }) {
    await page.locator("[data-id=guests]").getByRole("switch").or(page.getByRole("switch")).first().click();
    await soon("a switch", () => home.of("toggled").length > 0);
  },
  async "A question"({ home, page }) {
    const [name, screen] = SCREENS.find(([name]) => name === "A question");
    const dialog = screen.elements.find((element) => kindOf(element) === "dialog");
    await page.getByRole("dialog").getByRole("button", { name: bodyOf(dialog).cancel }).click();
    await soon(`${name} is answered with no`, () => home.of("left").includes(dialog.id));
    assert.equal(home.of("confirmed").length, 0);
  },
  async "Agents at work"({ home, page }) {
    // With the keyboard alone: each button of a card is one step of Tab.
    await page.getByRole("button", { name: "Task and documents" }).focus();
    await page.keyboard.press("Enter");
    await soon("the agent of the card", () => home.of("pressed").some((id) => id.startsWith("agents.open.")));
    // Safari goes to buttons with Option and Tab, as its people know.
    const webkit = page.context().browser().browserType().name() === "webkit";
    await page.keyboard.press(webkit ? "Shift+Alt+Tab" : "Shift+Tab");
    await page.keyboard.press("Space");
    await soon("the step before", () => home.of("pressed").some((id) => id.startsWith("agents.off.")));
  },
  async Accounts({ home, page }) {
    await page.getByRole("option", { name: /^Updates/ }).click();
    await soon("another section", () => home.of("rows_chosen").some(([id]) => id === "sections") || home.of("row_opened").some(([id]) => id === "sections"));
  },
};

const playwright = await importProductSmokePlaywright();
const { server, current, origin } = await serve();
const shots = process.env.APP_SCREEN_SHOTS;
let failed = 0;
try {
  for (const name of (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",")) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true })
      .catch((error) => { console.log(`not ok ${name}: it does not start here: ${error.message.split("\n")[0]}`); });
    if (!engine) {
      failed += 1;
      continue;
    }
    try {
      for (const [place, size] of [
        ["desk", { viewport: { width: 1000, height: 720 } }],
        ["phone", { viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}) }],
      ]) {
        const shown = await open(engine, origin, current, size);
        for (const [title, screen] of wanted) {
          try {
            await drawn(shown, title, screen, place === "phone");
            if (shots) await photograph(shown.page, size.viewport, join(shots, `${name}-${place}-${title.replaceAll(" ", "-")}.png`));
            if (title.startsWith("Home view")) {
              const html = shown.page.locator("html");
              const before = await html.getAttribute("data-el-theme");
              for (const theme of ["light", "dark"]) {
                await html.evaluate((node, value) => { node.dataset.elTheme = value; }, theme);
                assert.deepEqual(await shown.page.evaluate(wrong, place === "phone"), []);
              }
              await html.evaluate((node, value) => {
                if (value === null) node.removeAttribute("data-el-theme");
                else node.dataset.elTheme = value;
              }, before);
              await DOES[title]?.(shown);
            } else if (place === "desk") await DOES[title]?.(shown);
            console.log(`ok ${name} ${place}: ${title}`);
          } catch (error) {
            failed += 1;
            console.log(`not ok ${name} ${place}: ${title}\n${error.stack}`);
            if (shots) await shown.page.screenshot({ path: join(shots, `${name}-${place}-${title.replaceAll(" ", "-")}-failed.png`) });
          }
        }
        await shown.context.close();
      }
    } finally {
      await engine.close();
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
console.log(failed === 0 ? "system-app-smoke: PASS" : `system-app-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
