// The first step in Library is a button that can be seen: on the empty page,
// in the bar of a computer, and under the thumb on a phone.
import assert from "node:assert/strict";
import test from "node:test";
import { DOCUMENTS, libraryItem, startHomePages } from "./lib/home-pages-fixture.mjs";

const photo = { name: "sea.jpg", mimeType: "image/jpeg", buffer: Buffer.from("waves") };

/** Presses with the finger or the mouse, or with Enter, and gives the file that Home then asks for. */
async function choose(visit, button, press) {
  const chooser = visit.page.waitForEvent("filechooser", { timeout: 10_000 });
  await (press === "Enter" ? button.press("Enter") : button.click());
  await (await chooser).setFiles(photo);
}

for (const phone of [false, true]) {
  const place = phone ? "a phone" : "a computer";
  test(`an empty folder on ${place} starts with one large button`, { timeout: 90_000 }, async (t) => {
    const home = await startHomePages(t);
    const visit = await home.visit({ phone });
    const library = await visit.openLibrary();
    const button = library.getByRole("button", { name: "Add photos and files" }).filter({ hasText: "Add photos and files" });
    await button.waitFor();
    const text = (await library.locator(".empty").innerText()).replace(/\s+/g, " ").trim();
    assert.equal(text, phone
      ? "Bring in your photos and files Pick them on this phone. They stay in your Home. Add photos and files New folder"
      : "Bring in your photos and files Drag them into this window, or choose them. They stay in your Home. Add photos and files New folder");
    const size = await button.boundingBox();
    assert.ok(size.height >= 44 && size.width >= 180, JSON.stringify(size));
    await choose(visit, button, "Enter");
    await library.locator(".item").filter({ hasText: "sea.jpg" }).waitFor();
    assert.deepEqual(home.uploads, [[`${DOCUMENTS}/sea.jpg`, "waves"]]);
    assert.deepEqual(home.errors, []);
  });

  test(`Add is always in sight on ${place}, and Trash has none`, { timeout: 90_000 }, async (t) => {
    const home = await startHomePages(t);
    home.items = [libraryItem("Birthday list.txt", "text/plain")];
    const visit = await home.visit({ phone });
    const library = await visit.openLibrary();
    const add = library.locator("#upload-button");
    assert.equal((await add.innerText()).trim(), "Add");
    assert.equal(await library.getByRole("button", { name: "Add photos and files" }).count(), 1, "a screen reader finds it by its whole name");
    if (phone) {
      const spot = await add.boundingBox();
      assert.ok(spot.y > 844 / 2 && spot.x > 390 / 2 && spot.height >= 44, `under the thumb: ${JSON.stringify(spot)}`);
    }
    await choose(visit, add, "press");
    await library.locator(".item").filter({ hasText: "sea.jpg" }).waitFor();
    await library.locator(".place").filter({ hasText: "Trash" }).click();
    await library.getByText("Trash is empty", { exact: true }).waitFor();
    assert.equal(await library.locator(".empty").innerText(), "Trash is empty");
    assert.equal(await add.isVisible(), false);
    assert.deepEqual(home.errors, []);
  });
}

test("New folder stands below the large button", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const visit = await home.visit();
  const library = await visit.openLibrary();
  await library.getByRole("button", { name: "New folder" }).filter({ visible: true }).click();
  await library.locator(".rename-input").fill("Holidays");
  await library.locator(".rename-input").press("Enter");
  await library.locator('.item[data-kind="directory"]').filter({ hasText: "Holidays" }).waitFor();
});

test("the whole window takes a file, and a place in it takes it for itself", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const visit = await home.visit();
  const library = await visit.openLibrary();
  // Holds a file over a part of the page; true when the page says it takes it.
  const drag = (selector, kind, name) => library.locator(selector).first().evaluate((node, [kind, name]) => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([name], name, { type: "image/jpeg" }));
    return !node.dispatchEvent(new DragEvent(kind, { bubbles: true, cancelable: true, dataTransfer }));
  }, [kind, name]);
  assert.equal(await drag(".toolbar", "dragover", "x.jpg"), true);
  assert.equal(await library.locator("#library-shell").getAttribute("data-files-over"), "true");
  assert.equal(await drag(".toolbar", "drop", "bar.jpg"), true);
  assert.equal(await library.locator("#library-shell").getAttribute("data-files-over"), "false");
  await library.locator(".item").filter({ hasText: "bar.jpg" }).waitFor();
  const stored = visit.page.waitForResponse((answer) => answer.url().includes("place.jpg") && answer.request().method() !== "OPTIONS");
  await drag('.place[data-root-id="pictures"]', "drop", "place.jpg");
  await stored;
  await drag("#content", "drop", "page.jpg");
  await library.locator(".item").filter({ hasText: "page.jpg" }).waitFor();
  assert.deepEqual(home.uploads.map(([uri]) => uri), [`${DOCUMENTS}/bar.jpg`, "localhost://Users/fixture/Pictures/place.jpg", `${DOCUMENTS}/page.jpg`]);
  assert.deepEqual(home.errors, []);
});
