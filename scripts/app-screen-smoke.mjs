// The larger screen of an app (docs/UI_V03.md) as a person meets it: every
// element with its role, its name, its keys and its place on a phone, in
// Home's own page and inside a frame as the desktop makes it. A small Home of
// this file answers in place of the real one.
//   APP_SCREEN_ENGINES=chromium  tries one engine; the default is both
//   APP_SCREEN_SHOTS=<folder>    keeps a picture of each size
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  button, commandKey, createHome, element, field, group, kit, rowOf, rowsOf, serve, soon, words,
} from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

// -- the app --------------------------------------------------------------------

const split = (shown) => [
  element("split", "split", { side_label: "Rooms", main_label: "Room", main_shown: shown }),
  element("side", "group", group("column"), { parent: "split" }),
  element("rooms", "rows", rowsOf("Rooms", "list", 3), { parent: "side" }),
  element("main", "group", group("column"), { parent: "split" }),
  element("room", "text", { role: { heading: 2 }, spans: words("Room one") }, { parent: "main" }),
];
const dialog = [
  element("ask", "dialog", { title: "Rename the file", confirm: "Rename", cancel: "Cancel", danger: false, enabled: true }),
  element("new-name", "field", field("New name", { value: "a.txt" }), { parent: "ask" }),
];
// A page that stands where the desktop does and notes what it hears.
const DESKTOP = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>body{margin:0}iframe{border:0;width:100vw;height:100vh;display:block}</style>
<iframe id="app" title="Kit" sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts" allow="autoplay; fullscreen *"></iframe>
<script>
  window.heard = [];
  addEventListener("message", (event) => {
    heard.push(event.data);
    if (event.data.type === "elastos.home.passkey-step-up.request/v1") {
      event.source.postMessage({ type: "elastos.home.passkey-step-up.result/v1", requestId: event.data.requestId, stepUpToken: "proof-1" }, "*");
    }
  });
  document.querySelector("#app").src = "${SCREEN_PAGE}?app=kit&title=Kit&run=r1&home_origin=" + encodeURIComponent(location.origin) + location.search.replace("?", "&") + "#home_token=t1";
</script>`;

// -- what a person does and meets ------------------------------------------------

async function open(engine, origin, current, size) {
  const home = createHome();
  current.home = home;
  home.present(kit());
  const context = await engine.newContext(size);
  context.setDefaultTimeout(5_000);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("dialog", (dialog) => { errors.push(`a dialog: ${dialog.message()}`); dialog.dismiss(); });
  const app = page.frameLocator("#app");
  const met = [];
  page.on("console", (message) => {
    met.push(message.text());
    if (message.type() === "error" && message.text().includes("could not be drawn")) errors.push(message.text());
  });
  await page.goto(origin);
  await app.getByRole("heading", { name: "The kit" }).waitFor({ timeout: 10_000 })
    .catch((error) => { throw new Error([error.message, ...errors, ...met].join("\n")); });
  const frame = page.frames().find((one) => one.url().includes("screen.html"));
  const heard = (type) => page.evaluate((type) => window.heard.filter((said) => said.type === type), type);
  return { home, context, page, app, frame, errors, heard };
}

/** The person writes X, and perhaps more while X is on its way; the app writes
    in front of it meanwhile, and the page hears of that first. */
async function bothWrite({ app, page, home }, held, more) {
  const draft = app.getByRole("textbox", { name: "Draft" });
  const atHome = () => home.texts.get("draft").text;
  home.write("draft", "one two");
  await soon("a new text", async () => await draft.inputValue() === "one two");
  await draft.focus();
  await draft.evaluate((node) => node.setSelectionRange(3, 3));
  try {
    await page.keyboard.type("X");
    await soon("the change is on its way", () => held.here);
    if (more) await page.keyboard.type(more);
    home.write("draft", `app ${atHome()}`, [{ from: 0, to: 3, tone: "warning" }]);
    const { revision } = home;
    await soon("the page heard of the app's words", () => home.seen >= revision);
  } finally {
    held.go();
  }
  await soon("each word once at Home", () => {
    if (atHome() !== `app oneX${more} two`) throw new Error(atHome());
    return true;
  });
  await soon("and on the page", async () => await draft.inputValue() === `app oneX${more} two`);
  await page.keyboard.type("Z");
  await soon("the next letter behind it", () => atHome() === `app oneX${more}Z two`);
  assert.equal(await draft.inputValue(), atHome());
  assert.equal(await app.locator(".s-editor-marks mark").textContent(), "app");
}

/** A section that is chosen beside another one begins at its top. News of the same one moves nobody. */
async function aChosenPartBeginsAtItsTop({ frame, home }) {
  const long = (label, said) => [
    element("split", "split", { side_label: "Parts", main_label: label, main_shown: true }),
    element("side", "group", group("column"), { parent: "split" }),
    element("main", "group", group("column"), { parent: "split" }),
    ...Array.from({ length: 80 }, (_, at) => element(`line-${at}`, "text", { role: "paragraph", spans: words(`${said} ${at}`) }, { parent: "main" })),
  ];
  const place = (to) => frame.evaluate((to) => {
    const screen = document.querySelector("#screen");
    if (to !== undefined) screen.scrollTop = to;
    return screen.scrollTop;
  }, to);
  const shows = (text) => frame.waitForFunction((text) => document.querySelector("#screen").textContent.includes(text), text);
  home.present(long("One", "First"));
  await shows("First 79");
  assert.equal(await place(500), 500);
  home.present(long("One", "News"));
  await shows("News 79");
  assert.equal(await place(), 500);
  home.present(long("Two", "Second"));
  await shows("Second 79");
  assert.equal(await place(), 0);
  home.present(kit());
}

/** A list that moves on, and what Home hears of the presses meanwhile. Each of
    these steps begins with File 0 chosen and no sentence on the page. */
async function movingList({ app, page, home }) {
  const files = (places, name = (at) => `File ${at}`) => places.map((at) => [at, rowOf(`f${at}`, [name(at), `${at} KB`])]);
  const first = Array.from({ length: 100 }, (_, at) => at);
  const late = app.getByText("That changed just now. Please press again.");
  const save = app.getByRole("button", { name: "Save", exact: true });
  const list = {
    save, late, files, first, from: 0,
    view: app.locator(".s-rows-view").first(),
    row: (at) => app.getByRole("row", { name: new RegExp(`File ${at} `) }).first(),
    put: (rows) => home.put("files", rows),
    heard: () => home.said.flatMap((what) => (what.pressed ? [what.pressed]
      : what.rows_chosen ? [what.rows_chosen[1].join()] : what.row_opened ? [`open ${what.row_opened[1]}`] : [])).slice(list.from),
    /** A new list stands there, and nobody knows its rows yet. */
    async movesOn(total = 50_000) {
      const version = home.rows.files.version + 1;
      home.answersRows = false;
      home.rows.files = { version, rows: new Map() };
      home.change("files", { version, total });
      await soon("the new rows are asked for", () => home.of("rows_wanted").some(([id, of]) => id === "files" && of === version));
    },
    asked: () => soon("Home asks for the press again", async () => await late.count() > 0, 3_000),
    /** The person reads the sentence, and presses again. */
    async again() {
      await page.waitForTimeout(1_100);
      await save.click();
      await soon("the sentence goes with the next press", async () => await late.count() === 0);
    },
    /** What is still on its way comes, and the person goes there. */
    async allComes() {
      list.put(files([...first, 49_999]));
      await page.waitForTimeout(200);
      for (const place of [1e9, 0]) {
        await list.view.evaluate((view, place) => { view.scrollTop = place; }, place);
        await page.waitForTimeout(200);
      }
    },
  };
  await list.movesOn();
  list.put(files(first));
  await list.view.evaluate((view) => { view.scrollTop = 0; });
  await list.again();
  await list.row(0).click();
  await soon("the choice before", () => list.heard().at(-1) === "f0");
  list.from += list.heard().length;
  return list;
}

// What may happen while a press waits for its row: nothing goes to another row, and nothing comes later.
const WAITS = {
  async "scrolled away after End, and then a button"(list, { page }) {
    await list.view.focus();
    await page.keyboard.press("End");
    await list.view.hover();
    await page.mouse.wheel(0, -4_000);
    await list.save.click();
    await list.asked();
    assert.deepEqual(list.heard(), [], "it would count for the row chosen before");
    await list.again();
    await soon("the buttons are free again", () => list.heard().join() === "save");
    await list.allComes();
    assert.deepEqual(list.heard(), ["save"]);
  },
  async "scrolled away with a button that waits"(list, { page }) {
    for (const press of [() => page.keyboard.press("End"), async () => { await list.movesOn(); await list.row(2).click(); }]) {
      await list.view.focus();
      await press();
      await list.save.click();
      await list.view.hover();
      await page.mouse.wheel(0, await list.view.evaluate((view) => view.scrollTop) > 0 ? -4_000 : 4_000);
      await list.asked();
      await list.allComes();
      assert.deepEqual(list.heard(), []);
      await list.again();
      list.from += list.heard().length;
    }
  },
  async "the row goes, also just before the button"(list) {
    await list.movesOn();
    await list.row(2).click();
    list.put(list.files(list.first, (at) => at === 2 ? "Another one" : `File ${at}`));
    await list.asked();
    await list.save.click();
    await list.allComes();
    assert.deepEqual(list.heard(), [], "nobody can have read the sentence yet");
    await list.asked();
  },
  async "the row comes back switched off, just before the button"(list) {
    const grey = list.files(list.first).map(([at, row]) => [at, at === 2 ? { ...row, enabled: false } : row]);
    await list.movesOn();
    await list.row(2).click();
    list.put(grey);
    await list.asked();
    await list.save.click();
    await list.allComes();
    assert.deepEqual(list.heard(), [], "the button would count for the row chosen before");
    list.put(grey);
    await list.again();
    await list.row(2).click({ force: true });
    await list.save.click();
    await soon("a grey row holds up no button", () => list.heard().join() === "save,save");
    assert.equal(await list.late.count(), 0);
  },
  async "the list is drawn anew"(list) {
    await list.movesOn();
    await list.row(2).click();
    await list.save.click();
    await list.movesOn();
    await list.asked();
    await list.allComes();
    assert.deepEqual(list.heard(), ["f2"], "the row is chosen, and the press is over");
  },
  async "the app goes to another place of its list"(list, { home, page }) {
    await list.row(0).waitFor();
    await list.view.evaluate((view) => { view.scrollTop = 3_000; });
    await soon("row 80 is in sight", () => list.row(80).scrollIntoViewIfNeeded().then(() => true));
    await page.waitForTimeout(200);
    await list.movesOn();
    await list.row(80).click();
    home.change("files", { show: 0 });
    list.put(list.files(list.first.slice(0, 20)));
    await list.asked();
    await list.again();
    await soon("no button waits for a row that nobody brings", () => list.heard().join() === "save");
    home.change("files", { show: null });
  },
  async "the list leaves the page"(list, { home }) {
    await list.movesOn();
    await list.row(2).click();
    await list.save.click();
    const { elements } = home;
    home.present(elements.filter(({ id }) => id !== "files"));
    await list.asked();
    home.present(elements);
    await list.view.waitFor();
    await list.allComes();
    assert.deepEqual(list.heard(), []);
  },
  async "two quick rows and then a button"(list) {
    await list.movesOn();
    await list.row(2).click();
    await list.row(1).click();
    await list.save.click();
    list.put(list.files(list.first));
    await soon("the last row, and then the button", () => list.heard().length === 2);
    await list.allComes();
    assert.deepEqual(list.heard(), ["f1", "save"]);
  },
  async "the same button twice"(list) {
    await list.movesOn();
    await list.row(2).click();
    await list.save.click();
    await list.save.click();
    await list.asked();
    await list.allComes();
    assert.deepEqual(list.heard(), ["f2"]);
  },
  async "a slow Home"(list, { page }) {
    await list.movesOn();
    await list.row(2).click();
    await list.save.click();
    await list.asked();
    await list.movesOn();
    await list.row(3).dblclick();
    await page.waitForTimeout(1_100);
    // The row still waits, so a button pressed now would count for the one before.
    await list.save.click();
    await list.asked();
    await list.allComes();
    assert.deepEqual(list.heard(), ["f3"], "the row is chosen, and no file opens by itself");
  },
  async "a slow Home, and the button once more"(list, { page }) {
    await list.movesOn();
    await list.row(2).click();
    await list.save.click();
    await list.asked();
    await page.waitForTimeout(1_100);
    await list.save.click();
    list.put(list.files(list.first));
    await soon("the row, and then the button", () => list.heard().length === 2);
    await list.allComes();
    assert.deepEqual(list.heard(), ["f2", "save"]);
  },
  async "the keyboard goes to a row, and Enter opens that one"(list, { page }) {
    await list.movesOn();
    await list.view.focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(100);
    assert.deepEqual(list.heard(), []);
    // File 1 has gone to another place.
    list.put([[0, rowOf("f9", ["File 9", "9 KB"])], [1, rowOf("f0", ["File 0", "0 KB"])], [2, rowOf("f1", ["File 1", "1 KB"])]]);
    await soon("the row that the person read", () => list.heard().join() === "f1,open f1");
  },
};

const STEPS = {
  async "every element has its role and its name"({ app, frame, home }) {
    const there = [
      ["heading", "The kit"], ["link", "Read more"], ["toolbar", "Tools"], ["button", "Save"], ["button", "Not now"],
      ["button", "More"], ["button", "Copy the id"], ["list", ""], ["listitem", ""], ["separator", ""],
      ["img", "A red square"], ["form", "A note"], ["textbox", "Name"], ["switch", "Agree"], ["group", "Size"],
      ["radio", "Large"], ["searchbox", "Find"], ["textbox", "Number"], ["combobox", /^Country/], ["slider", "Volume"],
      ["textbox", "Draft"], ["tablist", "Views"], ["tab", "Files"], ["tabpanel", "Files"], ["grid", "Files"],
      ["columnheader", "Name"], ["group", "Bin"], ["progressbar", "Copying"], ["button", "Stop: Copying"],
      ["status", ""], ["button", "Add a file"], ["application", "Game"],
    ];
    for (const [role, name] of there) {
      const found = app.getByRole(role, name ? { name } : {});
      await soon(`${role} ${name}`, async () => await found.count() > 0);
    }
    assert.equal(await app.getByRole("button", { name: "Not now" }).isDisabled(), true);
    assert.equal(await app.getByRole("textbox", { name: "Number" }).getAttribute("aria-invalid"), "true");
    assert.match(await app.locator("[id$='-problem']:not([hidden])").textContent(), /no number/);
    assert.match(await app.locator(".s-badge-box").textContent(), /Late \(problem\)/);
    assert.match(await app.locator("time").textContent(), /3 minutes ago/);
    assert.equal(await app.locator("#screen .s-paragraph").first().locator("bdi").count(), 3, "each span has its own direction");
    const texts = await app.locator("#screen .s-paragraph").first().textContent();
    assert.ok(texts.includes("<img src=x onerror=alert(1)>"), "an app's text is text");
    const nameless = await frame.evaluate(() => [...document.querySelectorAll("button, input, textarea, [role]")]
      .filter((node) => node.checkVisibility() && !node.closest("[aria-hidden='true']"))
      .filter((node) => !["presentation", "listitem", "list", "alert", "status", "row", "gridcell"].includes(node.getAttribute("role")))
      .filter((node) => !(node.getAttribute("aria-label") || node.getAttribute("aria-labelledby") || node.labels?.length || node.textContent.trim()))
      .map((node) => node.outerHTML.slice(0, 160)));
    assert.deepEqual(nameless, []);
    await soon("the app hears that somebody looks", () => home.shown);
    // The same run on another page, a phone for example, which is put away now.
    home.hear({ did: { window: 0, what: "window_hidden" } });
    await soon("this page is still in front of the person", () => home.shown);
  },

  async "buttons, menus and copies"({ app, page, home }) {
    await app.getByRole("button", { name: "Save" }).click();
    await soon("pressed", () => home.of("pressed").includes("save"));
    const more = app.getByRole("button", { name: "More" });
    await more.focus();
    await page.keyboard.press("ArrowDown");
    const menu = app.getByRole("menu", { name: "More" });
    await menu.waitFor();
    assert.equal(await more.getAttribute("aria-expanded"), "true");
    assert.equal(await app.getByRole("menuitemcheckbox", { name: "Star" }).getAttribute("aria-checked"), "true");
    await page.keyboard.press("ArrowDown");
    assert.equal(await app.getByRole("menuitemcheckbox", { name: "Star" }).evaluate((node) => node === document.activeElement), true,
      "an item that is off is passed over");
    await page.keyboard.press("s");
    await page.keyboard.press("ArrowRight");
    await app.getByRole("menuitem", { name: "Ann" }).waitFor();
    await page.keyboard.press("Enter");
    await soon("an item of the menu below", () => home.of("pressed").includes("to-ann"));
    await more.press("Enter");
    await page.keyboard.press("Escape");
    await menu.waitFor({ state: "detached" });
    assert.equal(await more.evaluate((node) => node === document.activeElement), true, "the focus is back");
    await app.getByRole("button", { name: "Copy the id" }).click();
    await soon("it says that it copied", async () => /Copied/.test(await app.locator("#screen-said").textContent()));
    await soon("the app hears of the press", () => home.of("pressed").includes("copy"));
  },

  async "a form goes with its values, and not without what it needs"({ app, page, home }) {
    const name = app.getByRole("textbox", { name: "Name" });
    await name.press("Enter");
    await soon("it says what is missing", async () => /Name is empty/.test(await app.locator("#screen-said").textContent()));
    assert.deepEqual(home.of("form_sent"), []);
    await name.fill("Ann");
    await app.getByRole("switch", { name: "Agree" }).press("Space");
    await app.getByRole("radio", { name: "Large" }).check();
    await soon("the choice", () => home.of("chosen").length > 0);
    assert.deepEqual(home.of("toggled"), [["agree", true]]);
    await name.press("Enter");
    const [[id, values]] = await soon("the form", () => home.of("form_sent").length > 0 && home.of("form_sent"));
    assert.equal(id, "form");
    assert.deepEqual(values, [
      { id: "name", value: { text: "Ann" } }, { id: "agree", value: { on: true } }, { id: "size", value: { chosen: ["l"] } },
    ]);
    await page.keyboard.press("Tab");
  },

  async "fields, a long choice and a slider"({ app, page, home }) {
    const find = app.getByRole("searchbox", { name: "Find" });
    await find.pressSequentially("tea", { delay: 20 });
    await soon("what was typed", () => home.of("typed").some(([id, text]) => id === "find" && text === "tea"));
    assert.ok(home.of("typed").filter(([id]) => id === "find").length < 3, "not one event for each letter");
    await find.press("Escape");
    await soon("an empty search", () => home.of("typed").at(-1)[1] === "");
    const country = app.getByRole("combobox", { name: /Country/ });
    await country.focus();
    await page.keyboard.press("ArrowDown");
    await app.getByRole("listbox", { name: "Country" }).waitFor();
    await page.keyboard.type("Country 1");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await soon("the chosen country", () => home.of("chosen").some(([id, [key]]) => id === "country" && key === "c10"));
    const volume = app.getByRole("slider", { name: "Volume" });
    await volume.focus();
    await page.keyboard.press("ArrowRight");
    await soon("the slider", () => home.of("slid").at(-1)?.[1] === 50);
  },

  async "a text is written by the person and by the app, and nothing is lost"({ app, page, home }) {
    const draft = app.getByRole("textbox", { name: "Draft" });
    await soon("the text of Home", async () => await draft.inputValue() === "Hello world");
    await draft.focus();
    await draft.evaluate((node) => node.setSelectionRange(5, 5));
    await page.keyboard.type(" big");
    await soon("the words at Home", () => home.texts.get("draft").text === "Hello big world");
    const first = home.said.find((said) => said.wrote).wrote;
    assert.ok(first.text === " " && first.from === first.to, "only what is new goes to Home");
    home.write("draft", "Oh, Hello big world", [{ from: 0, to: 2, tone: "warning" }]);
    await soon("the app's words", async () => await draft.inputValue() === "Oh, Hello big world");
    assert.equal(await draft.evaluate((node) => node.selectionStart), 13, "the place of the person moves along");
    assert.equal(await app.locator(".s-editor-marks mark").textContent(), "Oh");
    await page.keyboard.type("!");
    await soon("both", () => home.texts.get("draft").text === "Oh, Hello big! world");
    const before = await draft.evaluate((node) => { node.selectionStart = node.selectionEnd = 0; return node.value; });
    await page.keyboard.press("Tab");
    assert.equal(await draft.inputValue(), before, "Tab moves on");
  },

  "the app writes before the page knows that Home has a change": (desk) =>
    bothWrite(desk, desk.home.hold("answer"), "Y"),
  "the app writes before Home has a change": (desk) => bothWrite(desk, desk.home.hold("question"), ""),
  async "the app writes so much that Home cannot place a change"(desk) {
    desk.home.forgets = true;
    await bothWrite(desk, desk.home.hold("question"), "Y");
    assert.equal(desk.home.forgets, false);
  },

  async "tabs, and a list of 50,000 rows"({ app, page, frame, home }) {
    const grid = app.getByRole("grid", { name: "Files" });
    await app.getByRole("row", { name: /File 1/ }).first().waitFor();
    const drawn = await frame.evaluate(() => document.querySelectorAll(".s-rows-space > *").length);
    assert.ok(drawn < 200, `${drawn} rows stand on the page`);
    assert.equal(await grid.getAttribute("aria-rowcount"), "50001");
    await grid.focus();
    await page.keyboard.press("ArrowDown");
    await soon("the row with the keyboard", () => home.of("rows_chosen").at(-1)?.[1][0] === "f1");
    await page.keyboard.press("Shift+ArrowDown");
    await soon("two rows", () => home.of("rows_chosen").at(-1)?.[1].join() === "f1,f2");
    await page.keyboard.press("Enter");
    await soon("a row opens", () => home.of("row_opened").at(-1)?.[1] === "f2");
    const once = home.of("row_opened").length + 1;
    await app.getByRole("row", { name: /File 3 / }).first().dblclick();
    await soon("a double press opens", () => home.of("row_opened").at(-1)?.[1] === "f3");
    await page.waitForTimeout(300);
    assert.equal(home.of("row_opened").length, once, "a double press opens the row more than once");
    await app.getByRole("row", { name: /File 1 / }).first().click();
    await page.keyboard.press("Shift+ArrowDown");
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Shift+F10");
    await app.getByRole("menuitem", { name: "Share" }).waitFor();
    await page.keyboard.press("Enter");
    await soon("a button of the row", () => home.of("row_pressed").some((said) => said.join() === "files,f1,share"));
    await page.keyboard.press("End");
    await app.getByRole("row", { name: /File 49999/ }).waitFor();
    const { active, shown } = await frame.evaluate(() => {
      const view = document.querySelector(".s-rows-view");
      return { active: view.getAttribute("aria-activedescendant"), shown: Boolean(document.getElementById(view.getAttribute("aria-activedescendant"))) };
    });
    assert.ok(shown, `${active} is on the page`);
    // With the keyboard: a press with the mouse does not give it in every browser.
    await app.getByRole("columnheader", { name: "Size" }).getByRole("button").focus();
    await page.keyboard.press("Enter");
    await soon("another order", () => home.of("sorted").some((said) => said.join() === "files,size,false"));
    home.change("files", { sort: { column: "size", down: false } });
    const size = app.getByRole("columnheader", { name: "Size" });
    await soon("the new order is said", async () => await size.getAttribute("aria-sort") === "ascending");
    assert.equal(await size.getByRole("button").evaluate((node) => node === document.activeElement), true, "the keyboard stays there");
    // Taken with the keyboard, and put down with it.
    await grid.focus();
    await page.keyboard.press("Home");
    await app.getByRole("row", { name: /File 0/ }).first().waitFor();
    await page.keyboard.press(`${await commandKey(page)}+x`);
    const bin = app.getByRole("group", { name: "Bin" });
    await bin.focus();
    await page.keyboard.press("Enter");
    const dropped = await soon("a drop", () => home.of("dropped_on").at(-1));
    assert.deepEqual(dropped, ["bin", null, { rows: ["files", ["f0"]] }]);
    const files = app.getByRole("tab", { name: /Files/ });
    await files.focus();
    await page.keyboard.press("ArrowRight");
    await app.getByRole("log", { name: "Messages" }).waitFor();
    await app.getByRole("article", { name: /Message 1/ }).waitFor();
    await soon("the page of the tab", () => home.of("page_shown").at(-1)?.[1] === "page-b");
    assert.equal(await app.getByRole("tab", { name: /Chat/ }).getAttribute("aria-selected"), "true");
    // A message more: it alone is spoken, and nothing flickers meanwhile.
    home.answersRows = false;
    home.rows.chat = { version: 2, rows: new Map() };
    home.change("chat", { version: 2, total: 3 });
    await soon("the rows are asked for", () => home.of("rows_wanted").some(([id, version]) => id === "chat" && version === 2));
    assert.equal(await app.getByRole("article", { name: /Message 1/ }).count(), 1, "what was there stays until then");
    home.answersRows = true;
    home.put("chat", [0, 1, 2].map((at) => [at, rowOf(`m${at}`, [`Message ${at}`, "Ann", "12:00"])]));
    await app.getByRole("article", { name: /Message 2/ }).waitFor();
    assert.equal(await app.locator(".s-rows[data-look=messages] > [aria-live=polite]").textContent(), "Ann: Message 2");
    await page.keyboard.press("Home");
    await soon("back", () => home.of("page_shown").at(-1)?.[1] === "page-a");
  },

  // The app brings a new version of its list while a person presses. What they read there counts, and only that.
  async "a press on a row is not lost while its list moves on"({ app, page, home }) {
    const files = (names) => names.map((name, at) => [at, rowOf(...name)]);
    const file = (at, words = `File ${at}`) => [`f${at}`, [words, `${at} KB`], at === 1 ? { buttons: [{ id: "share", label: "Share", icon: "share" }] } : {}];
    const row = (at) => app.getByRole("row", { name: new RegExp(`File ${at} `) }).first();
    let version = 1;
    const opened = home.of("row_opened").length;
    const movesOn = async () => {
      version += 1;
      home.answersRows = false;
      home.rows.files = { version, rows: new Map() };
      home.change("files", { version, total: 5 });
      await soon("the new rows are asked for", () => home.of("rows_wanted").some(([id, of]) => id === "files" && of === version));
    };
    const said = () => home.of("rows_chosen").length + home.of("row_opened").length + home.of("row_pressed").length;
    await row(2).waitFor();
    let before = said();
    await movesOn();
    await row(2).click();
    await page.waitForTimeout(200);
    assert.equal(said(), before, "nobody knows yet whether this row is still there");
    home.put("files", files([file(0), file(2), file(1), file(3), file(4)]));
    await soon("the row is chosen where it stands now", () => home.of("rows_chosen").at(-1)?.[1].join() === "f2");
    await movesOn();
    await row(3).dblclick();
    home.put("files", files([file(3), file(2), file(1), file(0), file(4)]));
    await soon("the row opens", () => home.of("row_opened").slice(opened).join() === "files,f3");
    assert.equal(home.of("rows_chosen").at(-1)[1].join(), "f3");
    await movesOn();
    await row(1).click({ button: "right" });
    home.put("files", files([file(0), file(1), file(2), file(3), file(4)]));
    const pressed = home.of("row_pressed").length;
    await app.getByRole("menuitem", { name: "Share" }).click();
    await soon("the menu of that row", () => home.of("row_pressed").slice(pressed).join() === "files,f1,share");
    before = said();
    await movesOn();
    await row(2).dblclick();
    home.put("files", files([file(0), file(1), file(2, "Another one"), file(3), file(4)]));
    await app.getByRole("row", { name: /Another one/ }).waitFor();
    await page.waitForTimeout(200);
    assert.equal(said(), before, "a press goes to no other row than the one that a person read");
    assert.equal(home.of("row_opened").length, opened + 1);
    home.answersRows = true;
    home.rows.files = { version: version + 1, rows: new Map() };
    home.change("files", { version: version + 1, total: 50_000 });
    await app.getByRole("row", { name: /File 4 / }).waitFor();
  },

  async "a press on a button goes after the row that was pressed before it, while the list moves on"({ app, page, home }) {
    const put = (names) => home.put("files", names.map((name, at) => [at, rowOf(`f${name}`, [`File ${name}`, `${name} KB`])]));
    const row = (at) => app.getByRole("row", { name: new RegExp(`File ${at} `) }).first();
    const save = app.getByRole("button", { name: "Save", exact: true });
    const late = app.getByText("That changed just now. Please press again.");
    const did = () => home.said.flatMap((what) => (what.pressed ? [what.pressed] : what.rows_chosen ? [what.rows_chosen[1].join()] : []));
    let { version } = home.rows.files;
    const movesOn = async () => {
      version += 1;
      home.answersRows = false;
      home.rows.files = { version, rows: new Map() };
      home.change("files", { version, total: 5 });
      await soon("the new rows are asked for", () => home.of("rows_wanted").some(([id, of]) => id === "files" && of === version));
    };
    await movesOn();
    put([0, 1, 2, 3, 4]);
    await row(0).click();
    await soon("the choice before", () => did().at(-1) === "f0");

    await movesOn();
    let from = did().length;
    await row(2).click();
    await save.click();
    await page.waitForTimeout(200);
    assert.deepEqual(did().slice(from), [], "the button waits for the row, or it would count for the one chosen before");
    put([3, 2, 1, 0, 4]);
    await soon("first the row and then the button", () => did().slice(from).join() === "f2,save");

    await movesOn();
    from = did().length;
    await row(1).click();
    await save.click();
    put([3, 2, 7, 0, 4]);
    await late.waitFor();
    assert.deepEqual(did().slice(from), [], "the row is gone, so the button does nothing");
    // A person reads the sentence first. What is pressed at once still belongs to the row that went.
    const read = () => page.waitForTimeout(1_100);
    await read();
    await save.click();
    await soon("the next press takes the sentence away", async () => await late.count() === 0);

    await movesOn();
    from = did().length;
    await row(3).click();
    await save.click();
    await soon("a list that does not come holds no press", async () => await late.count() > 0, 9_000);
    put([3, 2, 1, 0, 4]);
    await soon("the row is chosen when it is here", () => did().at(-1) === "f3");
    assert.deepEqual(did().slice(from), ["f3"], "and the press of that time is over");

    // Somebody replaces a file: its key and its name stay, and its size is another one.
    const replaced = (size, name = "File 1") => [[0, rowOf("f0", ["File 0", "0 KB"])], [1, rowOf("f1", [name, size])], [2, rowOf("f2", ["File 2", "2 KB"])]];
    const moves = async () => { await movesOn(); from = did().length; await row(1).click(); await save.click(); };
    await moves();
    home.put("files", replaced("6 KB"));
    await soon("the replaced file is chosen, and then the button", () => did().slice(from).join() === "f1,save");
    assert.equal(await row(1).getAttribute("aria-selected"), "true", "its mark stands on it at the end");
    await moves();
    home.put("files", replaced("6 KB", "Another one"));
    await late.waitFor();
    assert.deepEqual(did().slice(from), [], "a file of another name is not the one that was pressed");
    // A click whose row has gone is said too, without a button behind it.
    home.put("files", replaced("6 KB"));
    await read();
    await save.click();
    await soon("the sentence goes with the next press", async () => await late.count() === 0);
    await movesOn();
    from = did().length;
    await row(1).click();
    home.put("files", replaced("7 KB", "Another one"));
    await late.waitFor();
    assert.deepEqual(did().slice(from), [], "nothing was chosen");
    await read();
    await save.click();
    await soon("the sentence goes", async () => await late.count() === 0);

    // A row that is switched off by then takes no press, and no button counts for the one chosen before.
    await movesOn();
    from = did().length;
    await row(0).click();
    await save.click();
    home.put("files", [[0, rowOf("f0", ["File 0", "0 KB"], { enabled: false })]]);
    await late.waitFor();
    assert.deepEqual(did().slice(from), [], "the row is switched off, so the button does nothing");

    // The keyboard goes to a row that Home never gives: after the last try the buttons are free again.
    await movesOn();
    home.change("files", { version, total: 50_000 });
    await app.getByRole("button", { name: "Try again", exact: true }).waitFor({ state: "hidden" });
    await app.locator(".s-rows-view").first().focus();
    await page.keyboard.press("End");
    await app.getByRole("button", { name: "Try again", exact: true }).first().waitFor({ timeout: 40_000 });
    assert.ok(await late.count() > 0, "the row was not chosen, and that is said");
    await read();
    from = did().length;
    await save.click();
    await soon("a button does what it says", () => did().slice(from).join() === "save");

    // That row comes together with other news of its list.
    version += 1;
    home.rows.files = { version, rows: new Map() };
    home.change("files", { version, total: 50_000 });
    await soon("the new rows are asked for", () => home.of("rows_wanted").some(([id, of]) => id === "files" && of === version));
    await app.locator(".s-rows-view").first().focus();
    await page.keyboard.press("End");
    from = did().length;
    await save.click();
    home.change("files", { label: "All files" });
    home.put("files", [[49_999, rowOf("f49999", ["File 49999", "1 KB"])]]);
    await soon("the last row, and then the button", () => did().slice(from).join() === "f49999,save");
    home.change("files", { label: "Files" });

    // The open menu of a row is for what was chosen when it opened.
    home.change("files", { chosen: ["f49999"] });
    await app.getByRole("row", { name: /File 49999/ }).first().click({ button: "right" });
    const item = app.getByRole("menuitem").first();
    await item.waitFor();
    home.change("files", { chosen: ["f49998", "f49999"] });
    await item.waitFor({ state: "hidden" });
    home.change("files", { chosen: [] });
    home.answersRows = true;
    home.rows.files = { version: version + 1, rows: new Map() };
    home.change("files", { version: version + 1, total: 50_000 });
    await app.locator(".s-rows-view").first().focus();
    await page.keyboard.press("Home");
    await app.getByRole("row", { name: /File 4 / }).waitFor();
  },

  ...Object.fromEntries(Object.entries(WAITS).map(([what, run]) => [`a press that waits: ${what}`, async (desk) => {
    try {
      await run(await movingList(desk), desk);
    } finally {
      const { home } = desk;
      home.answersRows = true;
      home.rows.files = { version: home.rows.files.version + 1, rows: new Map() };
      home.change("files", { version: home.rows.files.version, total: 50_000 });
    }
  }])),

  async "a dialog holds the focus and gives it back"({ app, page, frame, home }) {
    const save = app.getByRole("button", { name: "Save" });
    await save.focus();
    home.present([...kit(), ...dialog]);
    const box = app.getByRole("dialog", { name: "Rename the file" });
    await box.waitFor();
    const inside = () => frame.evaluate(() => Boolean(document.activeElement.closest("dialog")));
    assert.equal(await inside(), true);
    for (let at = 0; at < 5; at += 1) {
      await page.keyboard.press("Tab");
      const where = await frame.evaluate(() => document.activeElement === document.body || Boolean(document.activeElement.closest("dialog")));
      assert.ok(where, "Tab stays inside");
    }
    await app.getByRole("textbox", { name: "New name" }).fill("b.txt");
    await page.keyboard.press("Escape");
    await soon("the way out", () => home.of("left").includes("ask"));
    await box.waitFor();
    await app.getByRole("button", { name: "Rename", exact: true }).click();
    await soon("the yes", () => home.of("confirmed").includes("ask"));
    assert.ok(home.of("typed").some(([id, text]) => id === "new-name" && text === "b.txt"));
    home.present(kit());
    await box.waitFor({ state: "detached" });
    assert.equal(await save.evaluate((node) => node === document.activeElement), true);
  },

  async "Open waits for the choice before it"({ app, home, page }) {
    // A list with its rows, whatever the steps before left of it.
    home.rows.files = { version: 90, rows: new Map() };
    home.change("files", { version: 90, total: 50_000 });
    await soon("its rows", () => home.rows.files.rows.size > 0);
    await page.waitForTimeout(200);
    const said = app.locator("#screen-said"), chosen = home.of("rows_chosen").length, saved = home.of("pressed").length;
    home.refuse = (what) => what.rows_chosen ? { why: "unavailable", said: "The app is busy. Try again." } : null;
    // The choice is still on its way to Home when the person presses the button.
    let arrive;
    const way = new Promise((done) => { arrive = done; });
    await page.route("**/screen/say?*", async (route) => { await way; await route.continue(); });
    await app.getByRole("row", { name: /File 4 / }).first().click();
    await app.getByRole("button", { name: "Save" }).click();
    arrive();
    await soon("the choice is refused", () => home.of("rows_chosen").length > chosen);
    await soon("the sentence", async () => /Please press again/.test(await said.textContent()));
    await page.waitForTimeout(200);
    assert.equal(home.of("pressed").length, saved, "the press did not go");
    await page.unroute("**/screen/say?*");
    home.refuse = null;
  },

  async "a picture that moves, its keys, and the way out"({ app, page, home }) {
    const game = app.getByRole("application", { name: "Game" });
    await soon("the green picture", () => game.evaluate((canvas) => {
      const [red, green, blue] = canvas.getContext("2d").getImageData(3, 1, 1, 1).data;
      return red === 0 && green === 255 && blue === 0;
    }));
    await game.focus();
    await soon("it has the keyboard", () => home.of("surface_active").at(-1)?.[1] === true);
    await page.keyboard.press("w");
    const keys = await soon("two keys", () => home.of("key").length >= 2 && home.of("key"));
    assert.deepEqual(keys.map(([, key]) => [key.code, key.text, key.down]), [["KeyW", "w", true], ["KeyW", "", false]]);
    await page.keyboard.press("Tab");
    await soon("Tab is the app's too", () => home.of("key").some(([, key]) => key.code === "Tab"));
    await game.scrollIntoViewIfNeeded();
    const box = await game.boundingBox();
    assert.ok(Math.abs(box.width / box.height - 2) < 0.02, "it keeps its shape");
    // One browser gives the very last point to the scroll bar beside it.
    await page.mouse.click(box.x + box.width - 2, box.y + box.height - 2);
    const down = await soon("the pointer", () => home.of("pointer").find(([, pointer]) => pointer.kind === "down"));
    assert.deepEqual([down[1].x, down[1].y], [3, 1]);
    const fill = app.getByRole("button", { name: "Fill the display" });
    const can = await game.evaluate(() => document.fullscreenEnabled);
    assert.equal(await fill.isVisible(), can, "it is offered where the browser can");
    if (can) {
      await fill.click();
      await soon("the whole display", () => game.evaluate(() => document.fullscreenElement?.className === "s-stage"));
      await soon("it still has the keyboard", () => game.evaluate((canvas) => canvas === document.activeElement));
      const whole = await game.boundingBox();
      // The picture is twice as wide as high, so there is room above it.
      const each = Math.min(whole.width / 4, whole.height / 2);
      const before = home.of("pointer").length;
      await page.mouse.click(whole.x + whole.width / 2 - each * 1.5, whole.y + whole.height / 2 + each * 0.5);
      const next = await soon("the pointer there", () => home.of("pointer").slice(before).find(([, pointer]) => pointer.kind === "down"));
      assert.deepEqual([next[1].x, next[1].y], [0, 1]);
      await app.getByRole("button", { name: "Leave the whole display" }).click();
      await soon("it is back in its place", () => game.evaluate(() => document.fullscreenElement === null));
      await game.focus();
    }
    assert.equal(await app.getByText("Press F6 to leave").isVisible(), true);
    assert.equal(await app.getByRole("button", { name: "Leave the picture" }).count(), 0, "a keyboard has F6");
    await page.keyboard.press("F6");
    await soon("it lets go", () => home.of("surface_active").at(-1)?.[1] === false);
    assert.ok(!home.of("key").some(([, key]) => key.code === "F6"), "F6 is Home's");
  },

  async "files come from the device in parts, or from Library"({ app, page, home }) {
    const add = app.getByRole("button", { name: "Add a file" });
    await add.click();
    const chooser = page.waitForEvent("filechooser");
    await app.getByRole("button", { name: "From this device…" }).click();
    const text = Buffer.alloc(2_500_000, 97);
    await (await chooser).setFiles({ name: "big.txt", mimeType: "text/plain", buffer: text });
    await soon("the file", () => home.given.length === 1);
    // Each names the screen on which the person began.
    const began = home.revision;
    assert.deepEqual(home.given[0], { window: 0, seen: began, id: "open", row: null, uploads: ["up-1"] });
    assert.deepEqual(home.uploads.get("up-1").parts, [[0, 1048576], [1048576, 1048576], [2097152, 402848]]);
    await add.click();
    await app.getByRole("button", { name: "Documents" }).first().click();
    await app.getByRole("button", { name: "a.txt" }).click();
    assert.equal(await app.getByRole("button", { name: "b.pdf" }).count(), 0, "only what the button takes");
    await app.getByRole("button", { name: "Choose", exact: true }).click();
    await soon("a file of Library", () => home.given.length === 2);
    assert.deepEqual(home.given[1], { window: 0, seen: began, id: "open", library: ["Documents/a.txt"] });
    // An app that may save over the file says so before the person chooses it.
    const warns = app.getByText("may also change the file that you choose here");
    await add.click();
    assert.equal(await warns.count(), 0, "this button only reads");
    await app.getByRole("button", { name: "Cancel", exact: true }).click();
    home.change("open", { may_change: true });
    await soon("the sheet that says it", async () => {
      await add.click();
      if (await warns.isVisible()) return true;
      await app.getByRole("button", { name: "Cancel", exact: true }).click();
      return false;
    });
    await app.getByRole("button", { name: "Cancel", exact: true }).click();
  },

  async "a file goes to the device whole, also when its last part was lost once"({ page, home }) {
    const bytes = Buffer.from(Array.from({ length: 2_500_000 }, (_, at) => at % 251));
    home.saves.set(5, { bytes, lose: 1 });
    const saved = page.waitForEvent("download");
    home.notice({ download: { save: 5, name: "notes.bin", media_type: "application/octet-stream", size: bytes.length } });
    const file = await saved;
    assert.equal(file.suggestedFilename(), "notes.bin");
    assert.ok(bytes.equals(await readFile(await file.path())), "every byte is there");
    await soon("Home hears that it is", () => !home.saves.has(5));
    home.saves.set(6, { bytes: Buffer.alloc(0), lose: 0 });
    const empty = page.waitForEvent("download");
    home.notice({ download: { save: 6, name: "empty.txt", media_type: "text/plain", size: 0 } });
    assert.equal((await readFile(await (await empty).path())).length, 0);
    await soon("an empty one, too", () => !home.saves.has(6));
  },

  async "what the app copies is one press away in a browser that copies only in one"({ app, frame, home }) {
    await frame.evaluate(() => {
      window.pressed = false;
      Clipboard.prototype.writeText = () => Promise.reject(new Error("not in a press"));
      document.execCommand = () => {
        if (window.pressed) window.copied = document.activeElement.value;
        return window.pressed;
      };
      for (const [type, on] of [["click", true], ["click", false]]) {
        window.addEventListener(type, () => { window.pressed = on; }, on);
      }
    });
    home.notice({ copy: "elastos://cid1" });
    const box = app.getByRole("dialog", { name: "Copy this" });
    await box.waitFor();
    assert.match(await box.textContent(), /elastos:\/\/cid1/);
    assert.equal(await frame.evaluate(() => window.copied), undefined);
    await box.getByRole("button", { name: "Copy" }).click();
    await box.waitFor({ state: "detached" });
    await soon("the clipboard", async () => await frame.evaluate(() => window.copied) === "elastos://cid1");
    await soon("it says so", async () => /^Copied/.test(await app.locator("#screen-said").textContent()));
  },

  async "Home asks in its own words, with a passkey when it needs one"({ app, home, heard }) {
    home.question({ number: 7, title: "Delete “a.txt” for good?", text: "It cannot come back.", yes: "Delete", danger: true,
      passkey: { operation: "inbox.approve", request: { action_id: "x" } } });
    const box = app.getByRole("dialog", { name: /Delete/ });
    await box.waitFor();
    assert.match(await box.textContent(), /Home asks/);
    assert.match(await box.textContent(), /“Kit” asked for this/);
    await app.getByRole("button", { name: "Delete with passkey" }).click();
    const [answer] = await soon("the answer", () => home.answers.length === 1 && home.answers);
    assert.deepEqual(answer, { question: { number: 7, consent: { yes: true, step_up_token: "proof-1" } } });
    const [asked] = await heard("elastos.home.passkey-step-up.request/v1");
    assert.equal(asked.homeToken, "t1");
    home.question({ number: 8, title: "Empty Trash?", text: "All of it.", yes: "Empty", danger: true, passkey: null });
    await app.getByRole("dialog", { name: /Trash/ }).waitFor();
    await app.getByRole("button", { name: "Cancel" }).click();
    await soon("the no", () => home.answers.length === 2);
    assert.deepEqual(home.answers[1], { question: { number: 8 } });
    // A name from outside cannot turn round Home's words.
    const spoof = `invoice_${String.fromCodePoint(0x202e)}fdp.exe`;
    home.question({ number: 9, title: `Delete “${spoof}” for good?`, text: `${spoof} goes.`, yes: "Delete", danger: true, passkey: null });
    const last = app.getByRole("dialog", { name: /Delete/ });
    await last.waitFor();
    assert.ok(!(await last.textContent()).includes(String.fromCodePoint(0x202e)));
    assert.equal((await last.textContent()).split("invoice_\ufffdfdp.exe").length, 3);
    // Nobody waits for this answer any more: the question goes by itself.
    home.question({ number: 10, title: "Another?", text: "", yes: "Yes", danger: false, passkey: null });
    await last.waitFor({ state: "detached" });
    await app.getByRole("dialog", { name: "Another?" }).waitFor();
    await app.getByRole("button", { name: "Cancel" }).click();
    await soon("the last no", () => home.answers.length === 3);
    assert.deepEqual(home.answers[2], { question: { number: 10 } }, "no answer to the one that ended");
    home.answers.length = 2;
  },

  async "a save finds its place, and never over a file unasked"({ app, home }) {
    home.notice({ place: { save: 3, name: "note.txt", media_type: "text/plain", size: 1200, problem: "There is a file with this name." } });
    const box = app.getByRole("dialog", { name: "Save to your Library" });
    await box.waitFor();
    await soon("the problem", async () => /There is a file/.test(await box.textContent()));
    const name = app.getByRole("textbox", { name: "Name" }).last();
    await name.fill("a/b");
    await box.getByRole("button", { name: "Save", exact: true }).or(box.getByRole("button", { name: "Replace" })).click();
    await soon("a wrong name", async () => /without/.test(await box.textContent()));
    await name.fill("other.txt");
    await box.getByRole("button", { name: "Save", exact: true }).click();
    await soon("the place", () => home.answers.length === 3);
    assert.deepEqual(home.answers[2], { place: { save: 3, place: { folder: "Documents", name: "other.txt", replace: false } } });
  },

  async "a file reaches the device, also when an answer gets lost"({ app, page, home }) {
    const bytes = Buffer.from("a file for this device");
    home.saves.set(5, bytes);
    home.loses = new Set([16, bytes.length]);
    const coming = page.waitForEvent("download");
    home.notice({ download: { save: 5, name: "kit.txt", media_type: "text/plain", size: bytes.length } });
    const file = await coming;
    assert.equal(file.suggestedFilename(), "kit.txt");
    const parts = [];
    for await (const part of await file.createReadStream()) parts.push(part);
    assert.deepEqual(Buffer.concat(parts), bytes);
    await soon("Home hears that it is there, also at the second time", () => home.asked.length === 6);
    assert.deepEqual(home.asked, [0, 8, 16, 16, 22, 22]);
    assert.deepEqual(home.ended, [5]);
    assert.doesNotMatch(await app.locator("#screen-said").textContent(), /not there|could not|not on this device/);
  },

  async "links, other apps and windows go through the desktop"({ app, page, home, heard }) {
    await app.getByRole("link", { name: "Read more" }).click();
    const [link] = await soon("the link", async () => {
      const said = await heard("home:open-external");
      return said.length > 0 && said;
    });
    assert.deepEqual(link, { type: "home:open-external", url: "https://example.org/a", homeToken: "t1" });
    assert.equal(page.url().split("/").at(-1), "", "the page stays");
    home.notice({ open_app: { app: "notes", start: { file: 1 } } });
    await soon("another app", async () => (await heard("home:screen")).some(({ ask }) =>
      JSON.stringify(ask.open_app) === '{"app":"notes","start":{"file":1}}'));
    // Home's own sheet asks with whom a file is shared. The desktop hears no more than which file.
    home.notice({ home_opens: { share: "localhost://Users/me/a.txt" } });
    const [share] = await soon("Home's sheet", async () => {
      const said = await heard("home:share-file");
      return said.length > 0 && said;
    });
    assert.deepEqual(share, { type: "home:share-file", uri: "localhost://Users/me/a.txt", homeToken: "t1" });
    const said = await heard("home:screen");
    assert.deepEqual(said.find(({ ask }) => ask.window).ask.window, { window: 0, title: "Kit window" });
  },

  async "a mouse and the keyboard hold the buttons of a console, which come when asked for"({ app, frame, home, page }) {
    home.present([CONSOLE]);
    await app.getByRole("button", { name: "Show the buttons" }).click();
    assert.deepEqual(await whereButtonsAre(frame), BUTTONS_FREE);
    const right = app.getByRole("button", { name: "right" });
    await right.hover();
    await page.mouse.down();
    await soon("Right is held", () => home.of("pad").at(-1)?.[1].buttons === 1 << 15);
    await page.mouse.up();
    await soon("Right is let go", () => home.of("pad").at(-1)?.[1].buttons === 0);
    await app.getByRole("button", { name: "start" }).focus();
    await page.keyboard.down("Enter");
    await soon("Start is held", () => home.of("pad").at(-1)?.[1].buttons === 1 << 9);
    await page.keyboard.up("Enter");
    await soon("Start is let go", () => home.of("pad").at(-1)?.[1].buttons === 0);
    await app.getByRole("button", { name: "Hide the buttons" }).click();
    assert.equal(await right.count(), 0);
    home.present(kit());
    await app.getByText("Wide only").waitFor();
  },
  async "what was refused is said, and a control that left is not"({ app, home }) {
    home.refuse = (what) => what.pressed === "save" ? { why: "unavailable", said: "The app is busy. Try again." } : null;
    await app.getByRole("button", { name: "Save" }).click();
    await soon("the reason", async () => /busy/.test(await app.locator("#screen-said").textContent()));
    home.refuse = null;
  },
  async "a press that came too late is said until the next one is taken"({ app, home, page }) {
    const said = app.locator("#screen-said"), late = "That changed just now. Please press again.";
    home.notice({ late: true });
    await soon("Home's word", async () => await said.textContent() === late);
    // Nothing that goes by itself takes it away, and Home refusing the next press does not either.
    home.change("save", {});
    home.refuse = (what) => what.pressed === "save" ? { why: "conflict", said: "this is no longer on the screen" } : null;
    await app.getByRole("button", { name: "Save" }).click();
    await page.waitForTimeout(200);
    assert.equal(await said.textContent(), late);
    home.refuse = null;
    await app.getByRole("button", { name: "Save" }).click();
    // By itself it stays for four seconds.
    await soon("it goes with the next press", async () => await said.textContent() === "", 1_000);
  },
  "a chosen part begins at its top": aChosenPartBeginsAtItsTop,
};

const CONSOLE = element("console", "surface", { label: "Console", width: 240, height: 160, inputs: 1 | 8, sound: true });
/** Ten buttons with room for a finger, none on the picture or on another. */
const BUTTONS_FREE = { count: 10, onThePicture: 0, onEachOther: [], outside: 0, small: 0 };
const whereButtonsAre = (frame) => frame.evaluate(() => {
  const box = (node) => node.getBoundingClientRect();
  const over = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
  const buttons = [...document.querySelectorAll(".s-pad-button")];
  const pairs = buttons.flatMap((one, at) => buttons.slice(at + 1).map((other) => [one, other]));
  return {
    count: buttons.length,
    onThePicture: buttons.filter((node) => over(box(node), box(document.querySelector(".s-stage")))).length,
    onEachOther: pairs.filter(([a, b]) => over(box(a), box(b))).map((two) => two.map((node) => node.ariaLabel).join()),
    outside: buttons.filter((node) => box(node).left < 0 || box(node).right > innerWidth).length,
    small: buttons.filter((node) => box(node).width < 44 || box(node).height < 44).length,
  };
});

/** A console's buttons lie under the picture on a phone held upright, with
    room between them, and beside it when the phone is turned. */
async function buttonsOfAGame({ app, frame, home, page }) {
  home.present([CONSOLE]);
  await app.locator(".s-pad-button").first().waitFor();
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 700 });
    await soon("a screen of this width", () => frame.evaluate((width) => innerWidth === width, width));
    assert.deepEqual(await whereButtonsAre(frame), BUTTONS_FREE, `${width} wide`);
  }
  await app.getByRole("button", { name: "start" }).dispatchEvent("pointerdown", { pointerType: "touch" });
  await soon("Start is held", () => home.of("pad").at(-1)?.[1].buttons === 1 << 9);
  await app.getByRole("button", { name: "start" }).dispatchEvent("pointerup", { pointerType: "touch" });
  await soon("Start is let go", () => home.of("pad").at(-1)?.[1].buttons === 0);
  await page.setViewportSize({ width: 844, height: 390 });
  await soon("a phone that is turned", () => frame.evaluate(() => innerWidth === 844));
  assert.deepEqual(await whereButtonsAre(frame), BUTTONS_FREE, "beside the picture");
  await page.setViewportSize({ width: 390, height: 844 });
  await soon("a phone held upright again", () => frame.evaluate(() => innerWidth === 390));
  home.present(kit());
  await app.getByText("Phone only").waitFor();
}

/** What a person meets with a finger: room, letters that are read, no page
    wider than the phone. */
/** A phone has no F6: a finger finds a button that lets go of the picture. */
async function leftWithAFinger({ app, home }) {
  const game = app.getByRole("application", { name: "Game" });
  const out = app.getByRole("button", { name: "Leave the picture" });
  await game.scrollIntoViewIfNeeded();
  await game.tap();
  await soon("the picture has the keys", () => home.of("surface_active").at(-1)?.[1] === true);
  assert.equal(await app.getByText("Press F6").isVisible(), false, "nobody has to press a key that is not there");
  assert.equal(await game.getAttribute("aria-description"), "Leave the picture");
  assert.ok((await out.boundingBox()).height >= 44, "a finger finds it");
  await out.tap();
  await soon("it lets go", () => home.of("surface_active").at(-1)?.[1] === false);
  await out.waitFor({ state: "hidden" });
}

async function onAPhone({ app, frame, home, page }) {
  await leftWithAFinger({ app, home });
  await buttonsOfAGame({ app, frame, home, page });
  assert.equal(await app.getByText("Phone only").isVisible(), true);
  assert.equal(await app.getByText("Wide only").isVisible(), false);
  const met = () => frame.evaluate(() => {
    const seen = (node) => node.checkVisibility({ opacityProperty: true }) && !node.closest("canvas, .s-image, .s-hidden");
    const small = [...document.querySelectorAll("#screen :is(button, input, textarea, select)")]
      .filter(seen).filter((node) => !node.closest(".s-surface, .s-head, .s-fold"))
      .map((node) => [node, (["checkbox", "radio"].includes(node.type) ? node.closest("label") : node).getBoundingClientRect()])
      .filter(([, box]) => box.width > 0 && box.height < 43.5)
      .map(([node, box]) => `${node.outerHTML.slice(0, 90)} ${box.height}`);
    const fields = [...document.querySelectorAll("#screen :is(input:not([type=range], [type=radio], [type=checkbox]), textarea)")]
      .filter(seen).map((node) => parseFloat(getComputedStyle(node).fontSize)).filter((size) => size < 16);
    return { wide: document.documentElement.scrollWidth - innerWidth, screen: document.querySelector("#screen").scrollWidth - document.querySelector("#screen").clientWidth, small, fields };
  });
  assert.deepEqual(await met(), { wide: 0, screen: 0, small: [], fields: [] });
  await soon("a narrow window", () => home.of("window_shown").at(-1) === "compact");
  assert.equal(await app.getByRole("columnheader", { name: "Size" }).count(), 0, "a table shows what matters");
  const row = app.getByRole("row", { name: /File 1/ }).first();
  // The list may draw its rows anew in this moment, as it has just got its width.
  await soon("the row is in view", () => row.scrollIntoViewIfNeeded().then(() => true));
  const finger = async (type) => row.evaluate((node, type) => {
    const { x, y } = node.getBoundingClientRect();
    const about = { bubbles: true, cancelable: true, pointerType: "touch", clientX: x + 20, clientY: y + 10 };
    node.dispatchEvent(type === "click" ? new MouseEvent(type, about) : new PointerEvent(type, about));
  }, type);
  const opened = home.of("row_opened").length;
  await finger("pointerdown");
  await app.getByRole("menuitem", { name: "Share" }).waitFor();
  await finger("pointerup");
  await finger("click");
  assert.equal(home.of("row_opened").length, opened, "a finger that rests opens the menu, not the row");
  await app.getByRole("menuitem", { name: "Move" }).click();
  await app.getByRole("group", { name: "Bin" }).click();
  await soon("a row is moved without dragging", () => home.of("dropped_on").at(-1)?.[0] === "bin");
  await app.getByRole("button", { name: "More" }).click();
  const box = await app.getByRole("menu", { name: "More" }).boundingBox();
  const { height, width } = page.viewportSize();
  assert.ok(box.y + box.height >= height - 1 && box.width >= width - 1, "a menu comes from the bottom");
  await page.keyboard.press("Escape");

  home.present(split(false));
  home.change("rooms", { chosen: ["r2"] });
  await app.getByRole("listbox", { name: "Rooms" }).waitFor();
  assert.equal(await app.getByRole("heading", { name: "Room one" }).isVisible(), false);
  await app.getByRole("option", { name: /Room 1/ }).click();
  await soon("one press opens", () => home.of("row_opened").at(-1)?.[1] === "r1");
  // Who presses twice by habit opens it once too, and not what lies under the finger by then.
  const once = home.of("row_opened").length + 1;
  await app.getByRole("option", { name: /Room 2/ }).dblclick();
  await soon("a double press opens", () => home.of("row_opened").at(-1)?.[1] === "r2");
  await page.waitForTimeout(300);
  assert.equal(home.of("row_opened").length, once, "a double press on a phone opens the row more than once");
  home.present(split(true));
  await app.getByRole("heading", { name: "Room one" }).waitFor();
  assert.equal(await app.getByRole("listbox", { name: "Rooms" }).isVisible(), false);
  await app.getByRole("button", { name: "Rooms" }).click();
  await soon("the way back", () => home.of("left").at(-1) === "split");
  await app.getByRole("listbox", { name: "Rooms" }).waitFor();
  assert.equal(await app.getByRole("heading", { name: "Room one" }).isVisible(), false, "the list is there without a word of Home");
  home.refuse = (what) => what.left && { why: "unavailable", said: "Not now." };
  home.present(split(false));
  home.present(split(true));
  await app.getByRole("heading", { name: "Room one" }).waitFor();
  await app.getByRole("button", { name: "Rooms" }).click();
  await soon("the way back is refused", () => home.of("left").length === 2);
  await app.getByRole("heading", { name: "Room one" }).waitFor();
  assert.equal(await app.getByRole("listbox", { name: "Rooms" }).isVisible(), false, "a step that Home did not take");
  home.refuse = null;
}

async function theEnd({ app, home, heard }) {
  home.stopped = true;
  home.newer();
  await app.getByText("This app has stopped.").waitFor();
  await app.getByRole("button", { name: "Open again" }).click();
  await soon("a new start", async () => (await heard("home:screen")).some(({ ask }) => ask.again));
}

/** Home gives a further window its new launch. When none comes the person
    reads that, and one that comes later goes on. */
async function aLaunchThatComesLate(engine, origin, current) {
  const home = createHome();
  current.home = home;
  const second = (title) => home.openWindow(1, "Second", [
    element("title", "text", { role: { heading: 1 }, spans: words(title) }), element("name", "field", field("Name")),
  ]);
  second("The second");
  const context = await engine.newContext({ viewport: { width: 800, height: 600 } });
  try {
    context.setDefaultTimeout(5_000);
    const page = await context.newPage();
    await page.clock.install();
    await page.goto(`${origin}/?window=1`);
    const app = page.frameLocator("#app");
    await app.getByRole("heading", { name: "The second" }).waitFor();
    await app.getByRole("textbox", { name: "Name" }).fill("half a na");
    home.tokens.clear();
    home.newer();
    const signIn = app.getByText("Sign in to Home to go on.");
    await soon("nobody gave it a launch", async () => {
      await page.clock.fastForward(60_000);
      return await signIn.count() === 1;
    });
    home.tokens.add("t2");
    second("It goes on");
    await page.evaluate(() => document.querySelector("#app").contentWindow
      .postMessage({ type: "home:screen-token", homeToken: "t2" }, "*"));
    await app.getByRole("heading", { name: "It goes on" }).waitFor();
    assert.equal(await signIn.count(), 0);
    assert.equal(await app.getByRole("textbox", { name: "Name" }).inputValue(), "half a na");
  } finally {
    await context.close();
  }
}

const playwright = await importProductSmokePlaywright();
const engines = (process.env.APP_SCREEN_ENGINES || "chromium,webkit").split(",");
const { server, current, origin } = await serve(async ({ url, send }) => {
  if (url.pathname !== "/") return false;
  send(200, DESKTOP, "text/html; charset=utf-8");
  return true;
});
const shots = process.env.APP_SCREEN_SHOTS;
let failed = 0;
try {
  for (const name of engines) {
    const engine = await playwright[name].launch(name === "chromium" ? productSmokeLaunchOptions() : { headless: true })
      .catch((error) => { console.log(`not ok ${name}: it does not start here: ${error.message.split("\n")[0]}`); });
    if (!engine) {
      failed += 1;
      continue;
    }
    try {
      let shown = { errors: [] };
      const step = async (what, run) => {
        try {
          await run();
          console.log(`ok ${name}: ${what}`);
        } catch (error) {
          failed += 1;
          console.log(`not ok ${name}: ${what}\n${error.stack}\n${shown.errors.splice(0).join("\n")}`);
        }
      };
      const only = process.env.APP_SCREEN_ONLY;
      const desk = await open(engine, origin, current, { viewport: { width: 1200, height: 900 } });
      shown = desk;
      if (shots) await desk.page.screenshot({ path: join(shots, `${name}-desktop.png`), fullPage: true });
      for (const [what, run] of Object.entries(STEPS)) if (!only || what.includes(only)) await step(what, () => run(desk));
      await step("a stopped app says so and can be opened again", () => theEnd(desk));
      await step("no error on the page", () => assert.deepEqual(desk.errors, []));
      await desk.context.close();
      const phone = await open(engine, origin, current, {
        viewport: { width: 390, height: 844 }, hasTouch: true, ...(name === "chromium" ? { isMobile: true } : {}),
      });
      shown = phone;
      if (shots) await phone.page.screenshot({ path: join(shots, `${name}-phone.png`), fullPage: true });
      await step("the same on a phone", () => onAPhone(phone));
      await step("no error on the phone", () => assert.deepEqual(phone.errors, []));
      await phone.context.close();
      await step("a further window goes on when its launch comes late", () => aLaunchThatComesLate(engine, origin, current));
    } finally {
      await engine.close();
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
console.log(failed === 0 ? "app-screen-smoke: PASS" : `app-screen-smoke: ${failed} FAILED`);
process.exitCode = failed === 0 ? 0 : 1;
