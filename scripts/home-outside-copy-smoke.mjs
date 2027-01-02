#!/usr/bin/env node
//
// Home's question before a copy of a file leaves it ("Open in another
// program"), in a real browser: what it says on a computer and on a phone, that
// only the person's own press answers it, and what then happens to the file.
//
// PICTURES=<folder> keeps pictures of the question.

import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const home = resolve(fileURLToPath(new URL("../capsules/home/browser/", import.meta.url)));
const pictures = process.env.PICTURES || "";
const { chromium } = requireProductSmokePlaywright();
const TYPES = { ".js": "text/javascript", ".css": "text/css" };
const server = createServer(async (request, response) => {
  const path = new URL(request.url, "http://localhost").pathname;
  if (path === "/") {
    response.writeHead(200, { "content-type": "text/html" }).end(`<!doctype html><html lang="en"><head>
      <meta name="viewport" content="width=device-width, initial-scale=1"><link rel="icon" href="data:,">
      <link rel="stylesheet" href="/elastos-ui.css"><link rel="stylesheet" href="/style.css"></head>
      <body style="background:#5d86b8"><script type="module">
        import { createHomeOutsideCopy, OUTSIDE_COPY_GUARD_MS } from "/home-outside-copy.js";
        window.GUARD = OUTSIDE_COPY_GUARD_MS;
        window.other = false;
        window.outside = createHomeOutsideCopy({ otherSheetShown: () => window.other });
      </script></body></html>`);
    return;
  }
  try {
    const body = await readFile(join(home, path.slice(1)));
    response.writeHead(200, { "content-type": TYPES[extname(path)] || "application/octet-stream" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready) => { server.listen(0, "127.0.0.1", ready); });
const base = `http://localhost:${server.address().port}/`;
const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });

async function open(options = {}) {
  const context = await browser.newContext({ viewport: { width: 1040, height: 720 }, acceptDownloads: true, ...options });
  context.setDefaultTimeout(15_000);
  const page = await context.newPage();
  await page.goto(base);
  await page.waitForFunction(() => window.outside);
  const offer = (name, bytes = "the file") => page.evaluate(([one, words]) => window.outside.offer({
    name: one, owner: "window-1", load: async () => new Blob([words], { type: "application/pdf" }),
  }), [name, bytes]);
  // The question takes a press only after a moment; the page's clock says when.
  const settled = () => page.evaluate(() => new Promise((done) => { setTimeout(done, window.GUARD + 20); }));
  const picture = async (label) => {
    if (!pictures) return;
    await mkdir(pictures, { recursive: true });
    await writeFile(join(pictures, `${label}.png`), await page.screenshot());
  };
  return { context, page, offer, settled, picture, dialog: page.locator("dialog") };
}

try {
  {
    const { context, page, offer, settled, picture, dialog } = await open();
    assert.equal(await offer("Budget 2027.xls", "seven words of a file"), true);
    await dialog.getByRole("heading", { name: "Open Budget 2027.xls in another program?" }).waitFor();
    const words = await dialog.innerText();
    assert.match(words, /A copy is saved on this computer/);
    assert.match(words, /Home does not lock the copy/);
    assert.match(words, /until you add the file to Library again/);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), "Cancel", "a blind Enter gives nothing away");
    assert.equal(await offer("Second.pdf"), false, "one question at a time");
    await picture("pdf-12-another-program");

    // A press that was under way when the question came is no answer, and a script's press is none.
    const early = [];
    page.on("download", (file) => early.push(file));
    await dialog.getByRole("button", { name: "Save a copy" }).evaluate((button) => button.click());
    await settled();
    await dialog.getByRole("button", { name: "Save a copy" }).evaluate((button) => button.click());
    assert.equal(await dialog.getByRole("button", { name: "Save a copy" }).isVisible(), true);
    assert.equal(early.length, 0);

    const [saved] = await Promise.all([page.waitForEvent("download"), dialog.getByRole("button", { name: "Save a copy" }).click()]);
    assert.equal(saved.suggestedFilename(), "Budget 2027.xls");
    assert.equal(await readFile(await saved.path(), "utf8"), "seven words of a file");
    await dialog.getByText("Your browser is saving the copy now.").waitFor();
    assert.match(await dialog.innerText(), /saved on this computer, usually in Downloads/);
    assert.equal(await dialog.getByRole("button").count(), 1);
    await picture("pdf-13-copy-saved");
    await dialog.getByRole("button", { name: "Done" }).click();
    assert.equal(await dialog.count(), 0);

    // Escape, Cancel, a lock of Home and the end of the asking window end it.
    for (const end of [
      () => page.keyboard.press("Escape"),
      () => dialog.getByRole("button", { name: "Cancel" }).click(),
      () => page.evaluate(() => document.querySelector("dialog").close()),
      () => page.evaluate(() => window.outside.retire("window-1")),
    ]) {
      assert.equal(await offer("a.pdf"), true);
      await dialog.waitFor();
      await end();
      await page.waitForFunction(() => !document.querySelector("dialog"));
      assert.equal(await page.evaluate(() => window.outside.shown), false);
    }
    assert.equal(await offer("a.pdf"), true);
    await page.evaluate(() => {
      window.outside.transfer("window-1", "window-3");
      window.outside.retire("window-1");
      window.outside.retire("window-2");
    });
    assert.equal(await dialog.count(), 1, "another window's end is not this one's");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await page.evaluate(() => { window.other = true; });
    assert.equal(await offer("a.pdf"), false, "it does not stand over another question of Home");
    await page.evaluate(() => { window.other = false; });

    // Names are a stranger's words.
    for (const [name, shown, file] of [
      ["Rent‮fdp.exe", "Open Rent�fdp.exe in another program?", undefined],
      ["../../.bash_profile", "Open File in another program?", "File"],
      ["<b>a</b>.pdf", "Open File in another program?", "File"],
    ]) {
      assert.equal(await offer(name), true);
      assert.equal(await dialog.locator("h1").textContent(), shown);
      if (file) {
        await settled();
        const [copy] = await Promise.all([page.waitForEvent("download"), dialog.getByRole("button", { name: "Save a copy" }).click()]);
        // The browser itself may add the ending of the file's kind.
        assert.match(copy.suggestedFilename(), new RegExp(`^${file}(\\.pdf)?$`));
        await dialog.getByRole("button", { name: "Done" }).click();
      } else await dialog.getByRole("button", { name: "Cancel" }).click();
    }

    // A file that does not come gives no empty copy.
    await page.evaluate(() => window.outside.offer({ name: "a.pdf", load: async () => { throw new Error("gone"); } }));
    await dialog.getByText("The file could not be loaded. Close this and try again.").waitFor();
    assert.equal(await dialog.getByRole("button", { name: "Save a copy" }).isDisabled(), true);
    await context.close();
    console.log("ok - on a computer the copy is saved, once, by the person's press");
  }
  {
    const { context, page, offer, settled, picture, dialog } = await open({
      viewport: { width: 390, height: 780 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true,
    });
    await page.evaluate(() => {
      window.shared = [];
      window.answer = async () => {};
      navigator.canShare = ({ files }) => files[0].type === "application/pdf";
      navigator.share = async ({ files }) => {
        window.shared.push([files[0].name, await files[0].text(), navigator.userActivation.isActive]);
        return window.answer();
      };
    });
    assert.equal(await offer("Rent contract 2027.pdf", "all of it"), true);
    await dialog.getByRole("heading", { name: "Open Rent contract 2027.pdf in another app?" }).waitFor();
    assert.match(await dialog.innerText(), /The app you choose gets a copy of the file/);
    await picture("pdf-12-another-app-phone");
    await settled();
    // Closing the phone's list of apps is no choice: the question stays.
    await page.evaluate(() => { window.answer = async () => { throw new DOMException("closed", "AbortError"); }; });
    await dialog.getByRole("button", { name: "Choose an app" }).tap();
    await page.waitForFunction(() => window.shared.length === 1);
    assert.equal(await dialog.getByRole("button", { name: "Choose an app" }).isVisible(), true);
    await page.evaluate(() => { window.answer = async () => {}; });
    await dialog.getByRole("button", { name: "Choose an app" }).tap();
    await page.waitForFunction(() => !document.querySelector("dialog"));
    assert.deepEqual(await page.evaluate(() => window.shared[1]), ["Rent contract 2027.pdf", "all of it", true]);

    // A phone that cannot hand the file on saves it instead, and says so.
    await page.evaluate(() => { navigator.canShare = () => false; });
    assert.equal(await offer("a.pdf"), true);
    await settled();
    const [saved] = await Promise.all([page.waitForEvent("download"), dialog.getByRole("button", { name: "Choose an app" }).tap()]);
    assert.equal(saved.suggestedFilename(), "a.pdf");
    await dialog.getByText("A copy is saved on this device.", { exact: false }).waitFor();
    await context.close();
    console.log("ok - on a phone the person's own apps are offered");
  }
  console.log("home-outside-copy-smoke: OK");
} finally {
  await browser.close();
  server.close();
}
