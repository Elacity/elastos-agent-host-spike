import assert from "node:assert/strict";
import test from "node:test";
import { openHomeSheets } from "./lib/home-sheets-fixture.mjs";

// Home's own window for choosing a file, opened by a button of an app. The
// button, the window and the browser are the real ones; the test is the server.
const PIXEL = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64");
const files = {
  "": [["Documents", true], ["Pictures", true], ["list.txt", false]],
  Documents: [],
  Pictures: [["bread.jpg", false], ["cake.png", false], ["honey.webp", false], ["notes.md", false], ["tea.png", false]],
};

const PAGE = `
  import { paintFrame } from "/home/home-frame.js";
  import { openFileChooser } from "/home/home-file-chooser.js";
  const root = document.querySelector("#home-v2-frame");
  const picker = async (body) => {
    const answer = await fetch("/api/picker", { method: "POST", body: JSON.stringify(body) });
    const text = await answer.text();
    if (!answer.ok) throw Object.assign(new Error("request failed: " + answer.status + " " + text), { status: answer.status });
    return JSON.parse(text);
  };
  picker.chooser = (choice) => openFileChooser({ ...choice, picture: async (uri) => {
    const answer = await fetch("/api/picture?uri=" + encodeURIComponent(uri));
    return answer.ok ? answer.blob() : null;
  } });
  window.paint = (revision) => paintFrame(root, { revision, nodes: [{ kind: "file-picker-intent", action: "photo", disabled: false,
    spans: [{ style: "plain", text: "Add a photo" }] }] }, undefined, undefined, undefined, undefined, undefined, picker);
  window.paint(7);
`;

async function openPage(t, home, view) {
  const fixture = await openHomeSheets(t, PAGE, {
    ...view,
    answer: ({ path, query, body }) => {
      if (path === "/api/picture") return query.uri.endsWith(".png") ? { bytes: PIXEL, type: "image/png" } : null;
      const { choice } = body;
      home.choices.push(choice);
      if (choice.kind !== "browse") {
        const refuse = choice.kind === "selected" && home.refuse.shift();
        return refuse ? { status: 409, text: refuse } : { json: { answered: true } };
      }
      const all = (home.files || files)[choice.directory || ""];
      const from = choice.start || 0;
      const page = all.slice(from, from + 4);
      const folder = choice.directory ? `${choice.directory}/` : "";
      return { json: { entries: page.map(([name, directory, uri = folder + name]) => ({ name, uri, directory })), next: from + 4 < all.length ? from + 4 : null } };
    },
  });
  await fixture.open();
  const { page } = fixture;
  await page.getByRole("button", { name: "Add a photo" }).click();
  const window = page.locator(".home-chooser");
  await window.waitFor();
  return { ...fixture, window, item: (name) => window.getByRole("option", { name, exact: true }), press: (name) => window.getByRole("button", { name, exact: true }) };
}

test("the choice is the permission: one photo, and nothing else is said to the app", async (t) => {
  const home = { choices: [], refuse: [] };
  const { page, window, item, press, errors } = await openPage(t, home);
  assert.equal(await window.locator("h1").innerText(), "Choose a file for recipes");
  assert.equal(await window.locator("p").first().innerText(), "recipes gets only the file you choose.");
  assert.equal(await press("Use this file").isDisabled(), true);
  await item("Open folder Pictures").click();
  await item("cake.png").click();
  assert.equal(await window.locator("h1").innerText(), "Choose a photo for recipes");
  assert.equal(await item("cake.png").getAttribute("aria-selected"), "true");
  await item("cake.png").locator("img").waitFor();
  assert.equal(await item("notes.md").locator("img").count(), 0);
  assert.deepEqual(home.choices.filter((choice) => choice.kind !== "browse"), [], "looking around is no choice");
  await press("Use this photo").click();
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices.at(-1), { kind: "selected", uri: "Pictures/cake.png" });
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Add a photo");
  assert.deepEqual(errors, []);
});

test("the keyboard walks the files, opens folders and leaves without a choice", async (t) => {
  const home = { choices: [], refuse: [] };
  const { page, window, item } = await openPage(t, home);
  const focused = (uri) => page.waitForFunction((uri) => document.activeElement.dataset.uri === uri, uri);
  await focused("Documents");
  await page.keyboard.press("ArrowRight");
  await focused("Pictures");
  await page.keyboard.press("Enter");
  await item("bread.jpg").waitFor();
  await focused("Pictures/bread.jpg");
  await page.keyboard.press("End");
  await focused("Pictures/notes.md");
  await page.keyboard.press("Backspace");
  await item("list.txt").waitFor();
  await page.keyboard.press("Escape");
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices.at(-1), { kind: "cancelled" });
  await page.getByRole("button", { name: "Add a photo" }).click();
  await item("Open folder Documents").click();
  await window.getByText("Nothing in this folder.").waitFor();
  await window.getByRole("button", { name: "Back" }).click();
  await item("list.txt").focus();
  await page.keyboard.press("Enter");
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices.at(-1), { kind: "selected", uri: "list.txt" });
});

test("files and folders without a usable name show how to rename them and leave the keyboard usable", async (t) => {
  const home = { choices: [], refuse: [], files: { "": [
    ["Old #1", true, null], ["a.txt", false], ["Invoice #12.png", false, null], ["b.txt", false],
  ] } };
  const { page, window, item, asked, errors } = await openPage(t, home, { width: 390, height: 844 });
  for (const name of ["Old #1", "Invoice #12.png"]) {
    const tile = window.getByRole("option").filter({ hasText: name });
    assert.equal(await tile.isDisabled(), true);
    assert.match(await tile.innerText(), /Rename it in Library first/);
  }
  assert.equal(await item("a.txt").evaluate((tile) => tile === document.activeElement), true);
  await page.keyboard.press("ArrowRight");
  assert.equal(await item("b.txt").evaluate((tile) => tile === document.activeElement), true);
  await page.keyboard.press("Enter");
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices, [{ kind: "browse" }, { kind: "selected", uri: "b.txt" }]);
  assert.equal(asked.some((call) => call.path === "/api/picture"), false);
  assert.deepEqual(errors, []);
});

test("a long folder comes in parts, and a refused file leaves the window open", async (t) => {
  const home = { choices: [], refuse: ["the selected file is not available"] };
  const { window, item, press } = await openPage(t, home, { width: 390, height: 844 });
  await item("Open folder Pictures").click();
  await press("Show more").click();
  await item("tea.png").click();
  const box = await press("Use this photo").boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 390 && box.y + box.height <= 844, JSON.stringify(box));
  await press("Use this photo").click();
  await window.getByText("Home could not share this file. Choose another file or cancel.").waitFor();
  await item("cake.png").click();
  await press("Use this photo").click();
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices.at(-1), { kind: "selected", uri: "Pictures/cake.png" });
});

test("the window closes with the screen of the app, and with the person", async (t) => {
  const home = { choices: [], refuse: [] };
  const { page, window, item } = await openPage(t, home);
  await item("list.txt").click();
  await page.evaluate(() => window.paint(8));
  await window.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Add a photo" }).click();
  await window.waitFor();
  await page.evaluate(() => elastosSheet.retireAll());
  await window.waitFor({ state: "detached" });
  assert.deepEqual(home.choices.filter((choice) => choice.kind !== "browse"), []);
});
