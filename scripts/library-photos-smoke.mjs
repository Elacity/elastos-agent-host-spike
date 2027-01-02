#!/usr/bin/env node
// The place "Photos" of Library in a real browser: 20,000 photos by month, one
// large with the next and the one before, turning, deleting, a damaged file, a
// locked Home, a phone, the keyboard.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createPhotosHome, pictureUri } from "./lib/library-photos-fixture.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const { chromium } = requireProductSmokePlaywright();
const file = (name) => readFile(new URL(`../elastos/crates/elastos-photo/tests/files/${name}`, import.meta.url));
const [photo, other, broken] = [await file("one-go.jpg"), await file("grey.jpg"), Buffer.from("no photo at all")];

const DAY = 86_400;
const CHRISTMAS = Date.UTC(2026, 11, 24, 11, 10) / 1000;
// The page's day, so that the photos are of its own year whenever this runs. Its timers go on as always.
const TODAY = Date.UTC(2026, 11, 28, 9);

function library(count) {
  return Array.from({ length: count }, (_, nth) => ({
    name: `IMG_${String(count - nth).padStart(5, "0")}.jpg`,
    at: CHRISTMAS - Math.floor(nth / 10) * DAY,
    small: nth % 2 ? photo : other,
    large: nth % 2 ? photo : other,
  }));
}

const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
let failed = false;
let journeys = 0;

async function on(size, photos, work, { phone = false, place = "photos", query = "", today = TODAY } = {}) {
  const home = createPhotosHome(photos, { phone });
  const context = await browser.newContext({ viewport: size, hasTouch: phone, locale: "en-GB" });
  const page = await context.newPage();
  await page.clock.setFixedTime(today);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto((await home.listen()).replace("#", `${query}#`));
    await page.click(`.place[data-root-id="${place}"]`);
    await work(page, home);
    assert.deepEqual(errors, [], "the page has no error of its own");
    journeys += 1;
  } catch (error) {
    failed = true;
    console.error(`FAILED ${work.name} at ${size.width}x${size.height}\n${error.stack}`);
  } finally {
    await context.close();
    home.close();
  }
}

const tile = (nth) => `.photo-tile[data-index="${nth}"]`;
const drawn = (page, nth) => page.waitForFunction((where) => {
  const picture = document.querySelector(where)?.querySelector("img");
  return picture && !picture.hidden && picture.complete && picture.naturalWidth > 0;
}, tile(nth));
const large = (page) => page.waitForFunction(() => {
  const picture = document.querySelector(".photo-large[open] .photo-large-picture");
  return picture?.complete && picture.naturalWidth && !picture.classList.contains("photo-large-small");
});
const says = (page, where, text) => page.waitForFunction(([one, want]) => document.querySelector(one)?.textContent === want, [where, text]);
const words = (page, where) => page.locator(where).innerText();

async function twentyThousandPhotosAreThereAtOnce(page, home) {
  await drawn(page, 0);
  assert.equal(await words(page, ".photos-head >> nth=0"), "December\n240");
  assert.equal(await words(page, "#footer-left"), "20,000 photos");
  assert.equal(await page.getByRole("button", { name: /^(\+ )?Add/ }).filter({ visible: true }).count(), 1, "one button adds photos");
  const tiles = () => page.locator(".photo-tile").count();
  assert.ok(await tiles() < 200, `${await tiles()} tiles for one screen`);
  // To the very end of the list, and to the middle: only what is seen is asked for.
  const before = home.asked.length;
  await page.evaluate(() => { const list = document.querySelector(".photos-scroll"); list.scrollTop = list.scrollHeight; });
  await drawn(page, 19_999);
  assert.ok(await tiles() < 200);
  await page.evaluate(() => { const list = document.querySelector(".photos-scroll"); list.scrollTop = list.scrollHeight / 2; });
  // The photos of the end are still there until the page draws again.
  await page.waitForFunction(() => {
    const first = Number(document.querySelector(".photo-tile")?.dataset.index);
    return first > 8_000 && first < 12_000;
  });
  const middle = await page.evaluate(() => {
    const there = [...document.querySelectorAll(".photo-tile")].map((one) => Number(one.dataset.index)).sort((one, two) => one - two);
    return there[there.length >> 1];
  });
  await drawn(page, middle);
  assert.ok(home.asked.length - before < 16, `${home.asked.length - before} questions for two jumps`);
  assert.match(await words(page, ".photos-month"), /^\w+ 20(1|2)\d$/);
}

async function aMonthOfAnotherYearSaysItsYear(page) {
  await drawn(page, 0);
  assert.equal(await words(page, ".photos-head >> nth=0"), "December 2026\n240");
}

async function onePhotoLargeWithTheNextAndTheOneBefore(page, home) {
  await drawn(page, 0);
  await page.click(tile(1));
  await large(page);
  assert.equal(await words(page, ".photo-large-place"), "2 of 30");
  assert.equal(await words(page, ".photo-large-words strong"), "24 December 2026 at 11:10");
  await page.keyboard.press("ArrowRight");
  await page.waitForFunction(() => document.querySelector(".photo-large-place").textContent === "3 of 30");
  await large(page);
  await page.click('[data-do="left"]');
  await page.click('[data-do="left"]');
  await page.waitForFunction(() => document.querySelector(".photo-large-place").textContent === "1 of 30");
  assert.ok(await page.locator('[data-do="left"]').isDisabled(), "nothing stands before the first photo");

  // Turned to the right: Home changes the file, and the tile shows it.
  const old = await page.locator(`${tile(0)} img`).getAttribute("src");
  // A turn is over when the whole photo stands there. Until then the page takes no other one.
  const shape = (want) => page.waitForFunction((one) => {
    const picture = document.querySelector(".photo-large-picture");
    return picture.style.getPropertyValue("--photo-shape") === one
      && !picture.classList.contains("photo-large-small") && !document.querySelector(".photo-large-stage").dataset.busy;
  }, want);
  const turns = () => home.asked.filter((one) => one === "/turn").length;
  await page.click('[data-do="turn"]');
  await shape("3000 / 4000");
  assert.equal(turns(), 1);
  // The keyboard goes on after a press on the button.
  await page.keyboard.press("r");
  await shape("4000 / 3000");
  assert.equal(turns(), 2);
  await page.keyboard.press("r");
  await shape("3000 / 4000");
  assert.equal(turns(), 3);

  // To Trash: the next photo takes its place, and everything moves up.
  await page.keyboard.press("Delete");
  await page.waitForFunction(() => document.querySelector(".photo-large-place").textContent === "1 of 29");
  assert.ok(home.asked.includes(`trash ${pictureUri("IMG_00030.jpg")}`));
  await page.keyboard.press("End");
  for (let nth = 2; nth <= 12; nth += 1) {
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction((place) => document.querySelector(".photo-large-place").textContent === place, `${nth} of 29`);
  }
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".photo-large[open]"));
  // Back at the photo that was seen last.
  await page.waitForFunction(() => document.activeElement?.dataset.index === "11");
  await drawn(page, 0);
  assert.notEqual(await page.locator(`${tile(0)} img`).getAttribute("src"), old);
  assert.equal(await words(page, "#footer-left"), "29 photos");
}

async function theKeyboardStaysWhenAButtonGoes(page) {
  await drawn(page, 0);
  await page.click(tile(0));
  await large(page);
  // The next photo cannot be turned, and the last one has none after it.
  await page.click('[data-do="turn"]');
  await page.keyboard.press("ArrowRight");
  await page.waitForSelector('[data-do="turn"]', { state: "hidden" });
  await page.keyboard.press("ArrowRight");
  await says(page, ".photo-large-place", "3 of 3");
  await page.click('[data-do="left"]');
  await page.click('[data-do="left"]');
  await says(page, ".photo-large-place", "1 of 3");
  await page.keyboard.press("ArrowRight");
  await says(page, ".photo-large-place", "2 of 3");
}

async function theOpenPhotoStaysWhileOthersComeAndGo(page, home) {
  await drawn(page, 0);
  await page.click(tile(2));
  await large(page);
  const name = () => words(page, ".photo-large-words span");
  const place = (text) => says(page, ".photo-large-place", text);
  assert.equal(await name(), "IMG_00028.jpg");
  home.bring({ name: "new.jpg", at: CHRISTMAS + 60, small: photo, large: photo });
  await place("4 of 31");
  assert.equal(await name(), "IMG_00028.jpg");
  await page.keyboard.press("ArrowRight");
  await place("5 of 31");
  assert.equal(await name(), "IMG_00027.jpg");
  // Deleted from another device: the next one takes its place.
  home.photos.splice(4, 1);
  home.tell();
  await place("5 of 30");
  await large(page);
  assert.equal(await name(), "IMG_00026.jpg");
}

async function manyAreChosenAlsoWhereNobodyScrolled(page, home) {
  await drawn(page, 0);
  await page.click(tile(1), { modifiers: ["ControlOrMeta"] });
  await page.evaluate(() => { const list = document.querySelector(".photos-scroll"); list.scrollTop = list.scrollHeight; });
  await drawn(page, 399);
  await page.click(tile(399), { modifiers: ["Shift"] });
  await says(page, ".photos-chosen span", "399 chosen");
  await page.click('.photos-chosen [data-photos="leave"]');
  await page.waitForSelector(".photos-chosen", { state: "hidden" });

  // One is refused: what went before it is gone, and the rest stays chosen.
  await page.evaluate(() => { document.querySelector(".photos-scroll").scrollTop = 0; });
  for (const nth of [1, 2, 3]) await page.click(tile(nth), { modifiers: ["ControlOrMeta"] });
  home.refused = pictureUri("IMG_00398.jpg");
  await page.click('.photos-chosen [data-photos="trash"]');
  await says(page, ".photos-chosen span", "2 chosen");
  await page.waitForFunction(() => document.querySelector("#status-text").textContent === "This photo is in use.");
  assert.equal(home.photos.length, 399);
}

async function anAppThatAsksForAPhotoChangesNothing(page, home) {
  await drawn(page, 0);
  await page.click(tile(1));
  await page.waitForFunction(() => document.querySelector("#status-text").textContent === "IMG_00029.jpg is chosen.");
  await page.keyboard.press("Delete");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.querySelector("#status-text").textContent === "IMG_00028.jpg is chosen.");
  assert.equal(await page.locator('.photo-tile[aria-pressed="true"]').count(), 1);
  assert.deepEqual(home.asked.filter((one) => one.startsWith("trash")), []);
  assert.ok(await page.locator(".photos-chosen").isHidden());
}

async function theKeyboardGoesThroughTheMonths(page) {
  await drawn(page, 0);
  await page.focus(tile(0));
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowDown");
  const columns = await page.evaluate(() => {
    const tops = [...document.querySelectorAll(".photo-tile")].map((one) => one.getBoundingClientRect().top);
    return tops.filter((top) => top === Math.min(...tops)).length;
  });
  assert.equal(await page.evaluate(() => document.activeElement.dataset.index), String(1 + columns));
  // Shift and an arrow choose from the photo where the keyboard stood.
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("Shift+ArrowRight");
  await says(page, ".photos-chosen span", "3 chosen");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Enter");
  await large(page);
  await page.keyboard.press("Escape");
  // One way in with Tab, and a name for every photo.
  assert.equal(await page.locator('.photo-tile[tabindex="0"]').count(), 1);
  assert.match(await page.locator(tile(0)).getAttribute("aria-label"), /^IMG_\d+\.jpg, 24 December 2026 at 11:10$/);
}

async function severalPhotosAreChosenAndGoToTrash(page, home) {
  await drawn(page, 0);
  await page.click(tile(1), { modifiers: ["ControlOrMeta"] });
  await page.click(tile(4), { modifiers: ["Shift"] });
  await says(page, ".photos-chosen span", "4 chosen");
  await page.click(tile(2));
  await says(page, ".photos-chosen span", "3 chosen");
  await page.click('.photos-chosen [data-photos="trash"]');
  await page.waitForFunction(() => document.querySelector("#footer-left").textContent === "27 photos");
  assert.equal(home.asked.filter((one) => one.startsWith("trash")).length, 3);
  assert.ok(await page.locator(".photos-chosen").isHidden());
  // The menu is the one that every file has.
  await page.click(tile(0), { button: "right" });
  await page.waitForSelector(".context-menu:not(.hidden) >> text=Download");
  assert.equal(await page.locator(".context-menu >> text=Rename").count(), 0);
  await page.click(".context-menu >> text=Open");
  await large(page);
}

async function aDamagedFileSaysSoAndStaysWhereItIs(page) {
  await drawn(page, 0);
  assert.equal(await words(page, `${tile(2)} .photo-tile-words`), "broken.jpg");
  assert.match(await page.locator(tile(2)).getAttribute("aria-label"), /Home cannot draw it/);
  await page.click(tile(2));
  await page.waitForFunction(() => /still here as it is/.test(document.querySelector(".photo-large-trouble").textContent));
  assert.ok(await page.locator(".photo-large-picture").isHidden());
  const [download] = await Promise.all([page.waitForEvent("download"), page.click('[data-do="download"]')]);
  assert.equal(download.suggestedFilename(), "broken.jpg");
  // One that was cut off shows the part that is there.
  await page.keyboard.press("ArrowLeft");
  await page.waitForFunction(() => /A part of this photo is missing/.test(document.querySelector(".photo-large-trouble").textContent));
  await large(page);
}

async function picturesComeWhileHomeMakesThem(page, home) {
  await page.waitForSelector(`${tile(0)}[data-shown="waiting"]`);
  assert.equal(await words(page, "#footer-right"), "Making small pictures: 0 of 30");
  home.photos.slice(0, 12).forEach((one) => { one.shown = "whole"; });
  home.tell({ order: false });
  await drawn(page, 11);
  assert.equal(await words(page, "#footer-right"), "Making small pictures: 12 of 30");
}

async function aLockedHomeLeavesNoPictureInThePage(page, home) {
  await drawn(page, 0);
  await page.click(tile(0));
  await large(page);
  home.lock();
  await noPhotoIsLeft(page);
  await says(page, "#status-text", "Unlock Home first.");
}

const noPhotoIsLeft = (page) => page.waitForFunction(() => !document.querySelector(
  ".photo-tile, .photo-large[open], .file-photo, img[src^='blob:']",
));

async function aLockedHomeEmptiesAPageThatNobodySees(page, home) {
  await drawn(page, 0);
  // As in a tab behind another one: the page is hidden, and nothing is drawn.
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { value: true });
    window.requestAnimationFrame = () => 1;
    document.dispatchEvent(new Event("visibilitychange"));
  });
  home.lock();
  await noPhotoIsLeft(page);
}

async function newsFromBeforeTheLockBringNothingBack(page, home) {
  await drawn(page, 0);
  const news = (status) => page.waitForResponse((one) => new URL(one.url()).pathname.endsWith("/photos") && one.status() === status);
  home.late = [];
  const begun = news(200);
  home.tell({ order: false });
  await begun;
  home.lock();
  await noPhotoIsLeft(page);
  await page.evaluate(() => {
    window.back = [];
    new MutationObserver(() => {
      const floor = document.querySelector(".photos-floor");
      if (!floor.hidden || floor.childElementCount) window.back.push(floor.childElementCount);
    }).observe(document.querySelector("#photos"), { attributes: true, childList: true, subtree: true });
  });
  // The page has read the news when it asks for the next ones.
  const next = news(423);
  home.late.forEach((end) => end());
  await next;
  assert.deepEqual(await page.evaluate(() => window.back), []);
  await says(page, "#status-text", "Unlock Home first.");
  await noPhotoIsLeft(page);
}

const photosInTheFolder = (page) => page.waitForFunction(() => document.querySelectorAll(".item .file-photo img[src^='blob:']").length >= 10);

async function aLockedHomeLeavesNoPictureInAFolder(page, home) {
  await photosInTheFolder(page);
  const signs = () => page.locator(".item .file-icon img:not([src^='blob:'])").count();
  await page.dblclick(".item >> nth=0");
  await large(page);
  home.lock();
  await noPhotoIsLeft(page);
  // The files keep their places, each with the sign of its kind.
  assert.equal(await signs(), 30);

  // Unlocked again, the folder shows its photos as before.
  home.locked = false;
  await page.click('.place[data-root-id="documents"]');
  await page.waitForFunction(() => !document.querySelector(".item"));
  await page.click('.place[data-root-id="pictures"]');
  await photosInTheFolder(page);
}

// The folder stays open from one lock to the next, and more photos come into
// sight between the two.
async function everyLockLeavesNoPictureInAnOpenFolder(page, home) {
  await photosInTheFolder(page);
  const last = page.locator(".item").last();
  assert.equal(await last.locator(".file-photo").count(), 0, "the last photo was not in sight yet");
  home.lock();
  await noPhotoIsLeft(page);
  home.locked = false;
  await last.scrollIntoViewIfNeeded();
  await last.locator(".file-photo img[src^='blob:']").waitFor();
  home.lock();
  await noPhotoIsLeft(page);
  assert.equal(await page.locator(".item .file-icon img").count(), 100);
}

// A file that is no photo for Home opens in a window of its own.
async function aLockedHomeClosesAPreview(page, home) {
  await photosInTheFolder(page);
  for (const [name, what] of [["plan.svg", ".preview-frame img"], ["notes.txt", ".preview-text"]]) {
    const file = page.locator(`.item[data-uri$="/${name}"]`);
    await file.dblclick();
    await page.waitForSelector(what);
    home.lock();
    await page.waitForSelector(".preview-frame", { state: "detached" });
    await noPhotoIsLeft(page);

    // One that is on its way when Home locks does not open any more.
    home.locked = false;
    await page.click('.place[data-root-id="documents"]');
    await page.waitForFunction(() => !document.querySelector(".item"));
    await page.click('.place[data-root-id="pictures"]');
    await photosInTheFolder(page);
    home.late = [];
    // It is on its way when Home has the question, which is later than the page's sending it.
    const reads = () => home.asked.filter((one) => one === `read ${pictureUri(name)}`).length;
    const before = reads();
    await file.dblclick();
    for (const end = Date.now() + 30_000; reads() === before && Date.now() < end;) await page.waitForTimeout(10);
    assert.equal(reads(), before + 1);
    home.lock();
    await noPhotoIsLeft(page);
    home.late.forEach((send) => send());
    await says(page, "#status-text", "The preview was closed. Open the file again.");
    assert.equal(await page.locator(".preview-frame").count(), 0);
    home.late = null;
    home.locked = false;
    await page.click('.place[data-root-id="documents"]');
    await page.waitForFunction(() => !document.querySelector(".item"));
    await page.click('.place[data-root-id="pictures"]');
    await photosInTheFolder(page);
  }
}

// Shown in a folder that was left: the page keeps its files for the way back.
async function aLockedHomeLeavesNoPictureBehindAFolder(page, home) {
  await page.click('.place[data-root-id="pictures"]');
  await photosInTheFolder(page);
  await page.evaluate(() => { window.left = [...document.querySelectorAll(".item")]; });
  await page.click('.place[data-root-id="documents"]');
  await page.waitForFunction(() => !document.querySelector(".item"));
  home.lock();
  await page.waitForFunction(() => !window.left.some((item) => item.querySelector("img[src^='blob:']")));
}

async function anEmptyPlaceHasOneThingToDo(page, home) {
  await page.waitForSelector(".photos-empty >> text=No photos yet");
  const [chooser] = await Promise.all([page.waitForEvent("filechooser"), page.click('.photos-empty [data-photos="add"]')]);
  await chooser.setFiles([{ name: "cat.jpg", mimeType: "image/jpeg", buffer: photo }]);
  await page.waitForFunction(() => /Uploaded 1 file/.test(document.querySelector("#status-text").textContent));
  assert.deepEqual(home.uploads, [pictureUri("cat.jpg")]);
  assert.ok(home.asked.includes(`stat ${pictureUri("cat.jpg")}`), "it looks whether the name is taken");
  await page.locator("#photo-input").setInputFiles(["a", "b", "c"].map((name) => ({ name: `${name}.jpg`, mimeType: "image/jpeg", buffer: photo })));
  await page.waitForFunction(() => [...document.querySelectorAll(".upload-row")].map((one) => one.innerText.trim().split(/\n+/).join("|")).join() === "Adding 3 photos|3 of 3");
  // What is no photo would not show up here, so it is not taken in silently.
  await page.locator("#photo-input").setInputFiles([{ name: "plan.svg", mimeType: "image/svg+xml", buffer: Buffer.from("<svg/>") }]);
  await page.waitForFunction(() => /^plan\.svg is no photo that Home knows/.test(document.querySelector("#status-text").textContent));
  assert.equal(home.uploads.length, 4);
}

async function onAPhoneALongPressChooses(page) {
  await drawn(page, 0);
  const touch = (nth, type) => page.locator(tile(nth)).dispatchEvent(type, { pointerId: 3, pointerType: "touch", button: 0, clientX: 60, clientY: 300 });
  await touch(1, "pointerdown");
  await page.waitForSelector(".photos-chosen:not([hidden])");
  await touch(1, "pointerup");
  await touch(1, "click");
  await page.tap(tile(2));
  await says(page, "#footer-left", "2 chosen");
  // One row for the thumb, and every button is large enough for it.
  const boxes = await page.locator(".photos-chosen .btn").evaluateAll((all) => all.map((one) => one.getBoundingClientRect().toJSON()));
  assert.equal(new Set(boxes.map(({ top }) => top)).size, 1, "one row");
  for (const { width, height } of boxes) assert.ok(width >= 44 && height >= 44, `${width}x${height}`);
  await page.tap('.photos-chosen [aria-label="Cancel"]');
  await says(page, "#footer-left", "30 photos");
}

async function aPhoneShowsThreeBesideEachOther(page) {
  await drawn(page, 0);
  const box = await page.locator(tile(0)).boundingBox();
  assert.ok(box.width > 120 && box.width < 130, `a tile is ${box.width} wide`);
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert.ok(wide <= 0, "nothing is wider than the phone");
  assert.ok(await page.locator(".photos-add-phone").isVisible());
  await page.tap(tile(1));
  await large(page);
  // A finger to the left brings the next one, a short one does not.
  const swipe = (from, to) => page.evaluate(([start, end]) => {
    const stage = document.querySelector(".photo-large-stage");
    const send = (type, x) => stage.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 7, pointerType: "touch", clientX: x, clientY: 400 }));
    send("pointerdown", start);
    send("pointermove", (start + end) / 2);
    send("pointerup", end);
  }, [from, to]);
  await swipe(300, 280);
  assert.equal(await words(page, ".photo-large-place"), "2 of 30");
  await swipe(300, 100);
  await page.waitForFunction(() => document.querySelector(".photo-large-place").textContent === "3 of 30");
  await swipe(100, 300);
  await page.waitForFunction(() => document.querySelector(".photo-large-place").textContent === "2 of 30");
}

async function aFolderShowsItsPhotos(page, home) {
  await drawn(page, 0);
  await page.click('.place[data-root-id="pictures"]');
  await page.waitForFunction(() => document.querySelectorAll(".item .file-photo img[src^='blob:']").length >= 10);
  assert.ok(await page.locator("#photos").isHidden());
  assert.ok(home.asked.some((one) => one.startsWith("/part?id=")));
  // Opened here, a photo has the others of its folder beside it.
  await page.dblclick(".item >> nth=0");
  await large(page);
  assert.equal(await words(page, ".photo-large-place"), "1 of 30");
  assert.equal(await words(page, ".photo-large-words span"), "IMG_00001.jpg");
  await page.keyboard.press("ArrowRight");
  await page.waitForFunction(() => document.querySelector(".photo-large-words span").textContent === "IMG_00002.jpg");
  await page.keyboard.press("Escape");
  await page.click("#back-button");
  await drawn(page, 0);
}

async function aFolderWaitsForPicturesThatHomeMakes(page, home) {
  const asked = () => home.asked.filter((one) => one.startsWith("/part?id=")).length;
  await Promise.all([page.waitForResponse(/\/photos\/part\?id=/), page.click('.place[data-root-id="pictures"]')]);
  assert.equal(await page.locator(".item .file-photo").count(), 0);
  for (const one of home.photos) one.shown = "whole";
  await page.waitForFunction(() => document.querySelectorAll(".item .file-photo img[src^='blob:']").length === 6);
  // And then it is quiet.
  const before = asked();
  await page.click('.place[data-root-id="photos"]');
  await drawn(page, 0);
  assert.equal(asked(), before);
}

const desk = { width: 1040, height: 700 };
await on(desk, library(20_000), twentyThousandPhotosAreThereAtOnce);
await on(desk, library(240), aMonthOfAnotherYearSaysItsYear, { today: Date.UTC(2027, 0, 1, 9) });
await on(desk, library(30), onePhotoLargeWithTheNextAndTheOneBefore);
await on(desk, library(3).map((one, nth) => ({ ...one, can_turn: nth !== 1 })), theKeyboardStaysWhenAButtonGoes);
await on(desk, library(30), theOpenPhotoStaysWhileOthersComeAndGo);
await on(desk, library(30), theKeyboardGoesThroughTheMonths);
await on(desk, library(400), manyAreChosenAlsoWhereNobodyScrolled);
await on(desk, library(30), anAppThatAsksForAPhotoChangesNothing, { query: "?mode=attach&returnTarget=chat-room" });
await on(desk, library(30), severalPhotosAreChosenAndGoToTrash);
const damaged = library(5);
Object.assign(damaged[1], { shown: "part" });
Object.assign(damaged[2], { name: "broken.jpg", shown: "damaged", small: null, large: broken, width: 0, height: 0, can_turn: false });
await on(desk, damaged, aDamagedFileSaysSoAndStaysWhereItIs);
await on(desk, library(30).map((one) => ({ ...one, shown: "waiting" })), picturesComeWhileHomeMakesThem);
await on(desk, library(30), aLockedHomeLeavesNoPictureInThePage);
await on(desk, library(30), aLockedHomeEmptiesAPageThatNobodySees);
await on(desk, library(30), newsFromBeforeTheLockBringNothingBack);
await on(desk, library(30), aLockedHomeLeavesNoPictureInAFolder, { place: "pictures" });
await on(desk, library(100), everyLockLeavesNoPictureInAnOpenFolder, { place: "pictures" });
const drawing = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>');
await on(desk, [
  ...library(12),
  { name: "plan.svg", at: CHRISTMAS, media_type: "image/svg+xml", shown: "other-kind", small: null, large: drawing },
  { name: "notes.txt", at: CHRISTMAS, media_type: "text/plain", size: 5, shown: "other-kind", small: null, large: Buffer.from("notes") },
], aLockedHomeClosesAPreview, { place: "pictures" });
await on(desk, library(30), aLockedHomeLeavesNoPictureBehindAFolder);
await on(desk, [], anEmptyPlaceHasOneThingToDo);
await on(desk, library(30), aFolderShowsItsPhotos);
await on(desk, library(6).map((one) => ({ ...one, shown: "waiting" })), aFolderWaitsForPicturesThatHomeMakes);
await on({ width: 390, height: 844 }, library(30), aPhoneShowsThreeBesideEachOther, { phone: true });
await on({ width: 390, height: 844 }, library(30), onAPhoneALongPressChooses, { phone: true });
await on({ width: 320, height: 568 }, library(30), onAPhoneALongPressChooses, { phone: true });
await on({ width: 320, height: 568 }, library(9), async function theSmallestPhone(page) {
  await drawn(page, 8);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
}, { phone: true });
await browser.close();
if (failed) process.exit(1);
console.log(`photos: ${journeys} journeys, all green`);
