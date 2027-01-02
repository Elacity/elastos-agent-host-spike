// Every screen of Archive (capsules/archive-manager) in Home's own page, in a real browser at desktop and phone
// size: it is drawn whole, it fits, a person who hears it finds everything, and what they do reaches the app. The app's
// own test keeps its screens in screens.json; a small Home of this source shows them (lib/app-screen-fixture.mjs).
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each screen
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createHome, serve, soon } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const RECORDED = JSON.parse(readFileSync(new URL("../capsules/archive-manager/src/screens.json", import.meta.url), "utf8"));
const SIZES = { desktop: { viewport: { width: 1100, height: 760 } }, phone: { viewport: { width: 360, height: 700 }, hasTouch: true } };
const FRAME = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>body{margin:0}iframe{border:0;width:100vw;height:100vh;display:block}</style>
<iframe id="app" title="Archive" sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts"></iframe>
<script>document.querySelector("#app").src = "${SCREEN_PAGE}?app=archive&title=Archive&run=r1&home_origin=" + encodeURIComponent(location.origin) + "#home_token=t1";</script>`;

// What a person reads on each screen. A dialog is named by its title.
const READS = {
  "nothing is open": { sees: ["No archive is open", "Open an archive…", "New ZIP file…"] },
  "the archive is read": { sees: ["Holiday photos.zip", "Reading the archive…"] },
  "an archive cannot be opened": { sees: ["Archive opens ZIP, TAR, TAR.GZ and TGZ files.", "Try again", "Open another archive…"] },
  "an archive": { sees: ["10 items in this archive.", "Day one", "2 files", "Blocked", "Read me first.txt"] },
  "a search": { sees: ["6 of 10 items found.", "Photo 01.jpg"] },
  "a search without an answer": { sees: ["Nothing here has “nothing like it” in its name."] },
  "a file in the archive": { sees: ["Breakfast at eight.", "This is only the beginning of the file.", "Extract only this…"] },
  "two chosen files": { sees: ["You chose 2 files."] },
  "the question before a copy": { dialog: "Extract from Holiday photos.zip", sees: ["What you chose: 2 files", "Copy to", "Another folder…", "Into a new folder", "Keep both"], yes: "Extract" },
  "a name that is no folder's": { dialog: "Extract from Holiday photos.zip", sees: ["A folder's name has at most 255 bytes"], no: "Extract" },
  "Home asks whether Archive may see Library": { dialog: "Copy to which folder?", sees: ["Home asks you once whether Archive may see your Library."], no: "Choose this folder" },
  "the person's places": { dialog: "Copy to which folder?", sees: ["Documents", "Spaces"], no: "Choose this folder" },
  "a folder to copy to": { dialog: "Copy to which folder?", sees: ["Letters", "Trips", "Back"], yes: "Choose this folder" },
  "a copy that goes on": { sees: ["Copying to Documents: 40 of 120 items"] },
  "a copy that is done": { sees: ["120 items copied to Documents."] },
  "the person said no": { dialog: "Open an archive", sees: ["Archive may not see your Library.", "Go to Library"], no: "Open" },
  "what goes into a new ZIP file": { dialog: "Choose what goes into the new ZIP file", sees: ["1 item chosen", "Plan.txt"], yes: "Make the ZIP file" },
  "a new ZIP file": { sees: ["“Trips.zip” is in your Library.", "Open “Trips.zip”"] },
};

function show(home, { elements, rows }) {
  home.rows = {};
  home.said.length = 0;
  home.present(elements);
  for (const [id, { version, rows: all }] of Object.entries(rows)) {
    home.rows[id] = { version, rows: new Map() };
    home.put(id, all.map((row, at) => [at, row]));
  }
}

const heard = (home, kind, wanted) =>
  soon(`the app hears ${kind} ${JSON.stringify(wanted)}`, () => home.of(kind).some((said) => JSON.stringify(said) === JSON.stringify(wanted)));

// What a person does on some screens, and what the app hears of it.
const DOES = {
  async "nothing is open"({ app, home }) {
    await app.getByRole("button", { name: "Open an archive…" }).press("Enter");
    await heard(home, "pressed", "open");
  },
  async "an archive"({ app, home, page, phone, keys }) {
    const [listRole, rowRole] = phone ? ["listbox", "option"] : ["grid", "row"];
    const list = app.getByRole(listRole, { name: "Files" });
    const row = app.getByRole(rowRole, { name: /Read me first\.txt/ });
    if (phone) await row.tap();
    else await row.dblclick();
    await heard(home, "row_opened", ["items", keys("Read me first.txt")]);
    const blocked = app.getByRole(rowRole, { name: /way out\.txt/ });
    assert.equal(await blocked.getAttribute("aria-disabled"), "true", "a blocked item says that it cannot be used");
    // Folders fold and unfold with the arrows, as in every tree.
    await list.focus();
    await page.keyboard.press("Home");
    await page.keyboard.press("ArrowLeft");
    await heard(home, "row_unfolded", ["items", keys("Day one"), false]);
    await page.keyboard.press("Shift+F10");
    await app.getByRole("menuitem", { name: "Extract only this…" }).press("Enter");
    await heard(home, "row_pressed", ["items", keys("Day one"), "row.extract"]);
    await app.getByRole("searchbox", { name: "Search files" }).fill("plan");
    await heard(home, "typed", ["search", "plan"]);
    await app.getByRole("button", { name: "File" }).press("Enter");
    await app.getByRole("menuitem", { name: "New ZIP file…" }).press("Enter");
    await heard(home, "pressed", "new");
    await app.getByRole("button", { name: "Extract…" }).press("Enter");
    await heard(home, "pressed", "extract");
  },
  async "a file in the archive"({ app, home, phone }) {
    const list = app.getByRole("listbox", { name: "Files" });
    assert.equal(await list.isVisible(), !phone, "a phone shows one pane, a desk both");
    assert.equal(await app.getByRole("button", { name: "Extract…", exact: true }).isVisible(), !phone, "on a phone the file is alone");
    if (!phone) {
      await app.getByRole("button", { name: "Close the preview" }).press("Enter");
      await heard(home, "pressed", "look.close");
      return;
    }
    await app.getByRole("button", { name: "Items" }).tap();
    await heard(home, "left", "panes");
  },
  async "the question before a copy"({ app, home, page }) {
    await app.getByRole("combobox", { name: /^When a file with the same name is there/ }).press("ArrowDown");
    await app.getByRole("option", { name: /^Replace/ }).click();
    await heard(home, "chosen", ["extract.same-name", ["replace"]]);
    await app.getByRole("combobox", { name: /^Copy to/ }).press("ArrowDown");
    await app.getByRole("option", { name: "Documents" }).click();
    await heard(home, "chosen", ["extract.folder", ["documents"]]);
    await app.getByRole("textbox", { name: "Into a new folder" }).fill("2026");
    // The name is sent before the yes.
    await app.getByRole("dialog").getByRole("button", { name: "Extract", exact: true }).click();
    await heard(home, "confirmed", "archive.extract");
    const order = home.said.map((what) => Object.keys(what)[0]);
    assert(order.lastIndexOf("typed") < order.lastIndexOf("confirmed"), `in this order: ${order}`);
    await page.keyboard.press("Escape");
    await heard(home, "left", "archive.extract");
  },
  async "a copy that goes on"({ app, home }) {
    await app.getByRole("button", { name: /^Stop: Copying to Documents/ }).press("Enter");
    await heard(home, "left", "copying");
  },
  async "a folder to copy to"({ app, home }) {
    await app.getByRole("dialog").getByRole("button", { name: "Back" }).press("Enter");
    await heard(home, "pressed", "chooser.up");
  },
};

async function fits(frame, page, size, name) {
  const across = await frame.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert(across <= 1, `${name} scrolls sideways by ${across}`);
  const cut = await frame.evaluate(() => [...document.querySelectorAll("button, input, [role=combobox]")]
    .filter((node) => node.offsetParent !== null && !node.closest(".s-rows, .s-menu, [aria-hidden=true]"))
    .map((node) => [node.textContent || node.getAttribute("aria-label") || node.type, node.getBoundingClientRect()])
    .filter(([, box]) => box.width > 0 && (box.left < -1 || box.right > document.documentElement.clientWidth + 1))
    .map(([label]) => label));
  assert.deepEqual(cut, [], `${name} has something beside the window`);
  const nameless = await frame.evaluate(() => [...document.querySelectorAll("button")]
    .filter((node) => node.offsetParent !== null && !node.closest("[aria-hidden=true]") && node.getAttribute("aria-hidden") !== "true")
    .filter((node) => !(node.textContent.trim() || node.getAttribute("aria-label"))).length);
  assert.equal(nameless, 0, `${name} has a button without a name`);
}

async function trySize(engine, origin, current, label, size, shots) {
  const phone = label.endsWith("phone");
  const screens = phone ? RECORDED.phone : RECORDED.desk;
  const context = await engine.newContext(size);
  context.setDefaultTimeout(8_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error" && message.text().includes("could not be drawn")) errors.push(message.text());
  });
  const home = createHome();
  home.answersRows = false;
  current.home = home;
  show(home, screens[0]);
  await page.goto(origin);
  const app = page.frameLocator("#app");
  for (const screen of screens) {
    const { name } = screen;
    const { dialog, sees, yes, no } = READS[name];
    try {
      show(home, screen);
      const place = dialog ? app.getByRole("dialog", { name: dialog }) : app.locator("#screen");
      await place.waitFor({ state: "visible" });
      if (!dialog) await soon("no dialog of an earlier screen stays", async () => await app.locator("dialog[open]").count() === 0);
      for (const words of sees) await place.getByText(words).first().waitFor({ state: "attached" });
      for (const [button, enabled] of [[yes, true], [no, false]]) {
        if (button) assert.equal(await place.getByRole("button", { name: button, exact: true }).isEnabled(), enabled, `${button} can be used: ${enabled}`);
      }
      const frame = page.frames().find((one) => one.url().includes("screen.html"));
      await fits(frame, page, size, name);
      if (dialog) {
        const box = await place.boundingBox();
        assert(box.y >= -1 && box.y + box.height <= size.viewport.height + 1, `${name} stands inside the window: ${JSON.stringify(box)}`);
      }
      if (shots) await page.screenshot({ path: join(shots, `${label.replace(" ", "-")}-${String(screens.indexOf(screen)).padStart(2, "0")}.png`) });
      const keys = (words) => screen.rows.items.rows.find((row) => row.cells[0][0].text.includes(words)).key;
      await DOES[name]?.({ app, home, page, phone, keys });
      assert.deepEqual(errors, []);
    } catch (error) {
      const text = await app.locator("body").innerText().catch(() => "nothing");
      throw new Error(`${label}, ${name}: ${error.message}\n${errors.join("\n")}\n${text.slice(0, 1500)}`);
    }
  }
  await context.close();
  console.log(`[archive-screens] ${label}: ${screens.length} screens PASS`);
}

for (const screens of [RECORDED.desk, RECORDED.phone]) {
  assert.deepEqual(screens.map(({ name }) => name), Object.keys(READS), "every recorded screen is read here");
}
const { server, current, origin } = await serve(async ({ url, send }) => {
  if (url.pathname !== "/") return false;
  send(200, FRAME, "text/html; charset=utf-8");
  return true;
});
const playwright = await importProductSmokePlaywright();
const wanted = (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",");
try {
  for (const name of wanted) {
    const browser = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : {});
    try {
      for (const [label, size] of Object.entries(SIZES)) {
        const real = label === "phone" && name === "chromium" ? { ...size, isMobile: true } : size;
        await trySize(browser, origin, current, `${name} ${label}`, real, process.env.APP_SCREEN_SHOTS);
      }
    } finally {
      await browser.close();
    }
  }
  console.log("[archive-screens] PASS");
} finally {
  server.closeAllConnections();
  server.close();
}
