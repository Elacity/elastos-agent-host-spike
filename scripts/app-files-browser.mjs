#!/usr/bin/env node
// A person shares files with an app in Home's own page, in a real browser: the owner and a guest, each at desktop
// and phone size. scripts/v3-acceptance/path-15-files-and-images.py starts the installed Home and calls this.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { closeWindows, desktopOf, launchToken, openTarget, readyDesktop, smallScreen } from "./lib/home-place.mjs";

const [base, files] = process.argv.slice(2);
assert(base && files, "usage: app-files-browser.mjs <Home address> <folder with the files to share>");
const app = "files-demo";
const title = "Files Demo"; // what Home calls it everywhere
const people = JSON.parse(readFileSync(0, "utf8")); // from the test, which made their accounts
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}


async function signIn({ name, id, key, count }) {
  const context = await browser.newContext({ viewport: sizes.desktop });
  const page = await context.newPage();
  // Home makes the address of a picture itself. No page may read what lies there, so this notes it when it is made.
  await page.addInitScript(() => {
    const make = URL.createObjectURL.bind(URL);
    window.madePictures = new Map();
    URL.createObjectURL = (made) => {
      const url = make(made);
      const reader = Object.assign(new FileReader(), { onload: () => window.madePictures.set(url, reader.result) });
      if (made instanceof Blob) reader.readAsDataURL(made);
      return url;
    };
  });
  const answers = [];
  page.on("response", (r) => r.url().includes("/api/") && answers.push(`${r.status()} ${new URL(r.url()).pathname}`));
  page.on("framenavigated", (frame) => frame === page.mainFrame() && answers.push("(page loaded)"));
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount: count,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  const signedIn = page.waitForResponse((r) => r.url().endsWith("/api/auth/passkey/authenticate/complete"));
  await page.locator("#home-unlock-person").click();
  assert((await signedIn).ok(), `${name} can sign in`);
  return { name, context, page, answers };
}

// What Home's page says about itself.
const said = (page) => page.evaluate(() => ({
  status: document.body.dataset.homeStatus, signedIn: document.body.dataset.homeAuthority,
  lockScreen: !document.querySelector("#home-unlock").hidden, text: document.body.innerText.trim().slice(0, 200),
}));

// Home's desktop, and what its icons do.
async function desktop({ page, answers }) {
  try {
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
      && document.body.dataset.homeAuthority === "signed", null, wait);
  } catch (error) {
    const first = await said(page);
    await page.waitForTimeout(60000);
    throw new Error(`Home's desktop does not come. After 1 minute: ${JSON.stringify(first)}. After 2: ${
      JSON.stringify(await said(page))}. Last answers: ${answers.slice(-14).join(", ")}`, { cause: error });
  }
  const shell = await readyDesktop(page, wait);
  // A window of before is not the one that this test looks at.
  await closeWindows(shell, wait);
  return (target) => openTarget(page, target, {}, wait);
}

async function keepFiles({ page, context, name }, open) {
  const headers = { "x-elastos-home-token": launchToken(await open("library")), origin: "null",
    referer: `${base}/apps/library/` };
  const root = (await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return fetchJson("/api/apps/home/summary");
  })).browser_state.localhost_root;
  for (const file of readdirSync(files)) {
    const saved = await context.request.post(`${base}/api/provider/object/write`, { headers, data: {
      uri: `${root}/Documents/${file}`, data: readFileSync(join(files, file)).toString("base64"),
    } });
    assert.equal(saved.status(), 200, `${name} saves ${file}: ${await saved.text()}`);
  }
}

// The person gives the file. The words come in their usual time from the press on. Home's window has its 5 seconds from
// Home's answer on: the app may show the same words from the file before, so they say nothing about it.
async function gives(page, use, words, dialog) {
  const taken = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/apps/home/frame/picker"
    && response.request().method() === "POST", wait);
  const closed = taken.then(() => dialog.waitFor({ state: "hidden", timeout: 5000 }));
  closed.catch(() => {}); // told below, or the press failed first
  await use.click();
  await Promise.all([words.waitFor({ state: "visible", ...wait }), closed]);
}

async function shareFiles({ page, name }, size) {
  const screen = smallScreen(await desktopOf(page), app);
  // The window for choosing a file is Home's own, beside the app and not in it.
  const dialog = page.getByRole("dialog", { name: `Choose a file for ${title}`, exact: true })
    .or(page.getByRole("dialog", { name: `Choose a photo for ${title}`, exact: true }));
  const fits = async (part, what) => {
    const box = await part.boundingBox();
    assert(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= size.width + 1 && box.y + box.height <= size.height + 1,
      `${what} fits the window: ${JSON.stringify(box)}`);
  };
  const ask = async () => {
    await screen.getByRole("button", { name: "Choose a file", exact: true }).click();
    await dialog.waitFor({ state: "visible", ...wait });
    await fits(dialog, "the list of files");
    assert.equal(await screen.locator("dialog[open]").count(), 0, "the app's own screen shows the person's files");
    const use = dialog.getByRole("button", { name: "Use this file", exact: true });
    assert(await use.isDisabled(), "a file can be given before one is chosen");
  };
  const choose = async (file, words) => {
    await ask();
    await dialog.getByText(`${title} gets only the file you choose.`, { exact: true }).waitFor({ state: "visible", ...wait });
    await dialog.getByRole("option", { name: "Open folder Documents", exact: true }).click();
    const row = dialog.getByRole("option", { name: file, exact: true });
    await row.waitFor({ state: "visible", ...wait });
    await row.scrollIntoViewIfNeeded();
    await fits(row, file);
    await row.click();
    const use = dialog.getByRole("button", { name: file.endsWith(".txt") ? "Use this file" : "Use this photo", exact: true });
    await fits(use, "the button that gives the file");
    await gives(page, use, screen.getByText(words), dialog);
  };
  // The picture in its place: a picture of Home's own page, at an address that Home made, and no page in a page.
  const place = screen.getByRole("img", { name: "The picture you chose", exact: true });
  const holds = async (kind, file) => {
    const bytes = readFileSync(join(files, file)).toString("base64");
    await place.waitFor({ state: "visible", ...wait });
    for (const end = Date.now() + wait.timeout; ;) {
      const same = await place.evaluate((drawn, [kind, bytes]) =>
        window.madePictures.get(drawn.src) === `data:image/${kind};base64,${bytes}`, [kind, bytes]).catch(() => false);
      if (same) break;
      assert(Date.now() < end, `${file} is not the picture that stands there`);
      await page.waitForTimeout(100);
    }
    assert.equal(await screen.locator("iframe").count(), 0, "a page stands in the app's screen");
  };
  await screen.getByText("Shared file", { exact: true }).waitFor({ state: "visible", ...wait });
  // Escape answers the question and leaves the app open.
  await ask();
  await page.keyboard.press("Escape");
  await screen.getByText("You chose no file.").waitFor({ state: "visible", ...wait });
  await choose("note.txt", "The file says: seen in a browser");
  for (const [file, kind] of [["small.png", "png"], ["small.jpg", "jpeg"], ["small.webp", "webp"]]) {
    await choose(file, "The file is a picture.");
    await holds(kind, file);
    assert.equal(await place.evaluate((image) => image.decode().then(() => image.naturalWidth)), 24, file);
  }
  // Exactly 12 KiB is shown, and one byte more is not. The picture before has the same words, so look at the bytes.
  await choose("limit.png", "The file is a picture.");
  await holds("png", "limit.png");
  for (const file of ["over.png", "large.png"]) {
    // Both are refused with the same words, so other words stand there before each of them.
    await choose("note.txt", "The file says: seen in a browser");
    await choose(file, /Home refused: .*12288 bytes/);
    assert.equal(await place.count(), 0, `${file} is over the limit and not shown`);
  }
  // A picture wider than the window, while it is on the screen: nothing scrolls sideways, and all of it is seen.
  await choose("wide.png", "The file is a picture.");
  await holds("png", "wide.png");
  const drawn = await place.evaluate((image) => image.decode().then(() => {
    const { width, height } = image.getBoundingClientRect();
    return { width, height, own: [image.naturalWidth, image.naturalHeight] };
  }));
  assert.deepEqual(drawn.own, [1600, 600], "another picture is drawn");
  assert(Math.abs(drawn.width / drawn.height - 1600 / 600) < 0.05, `the picture keeps its shape: ${JSON.stringify(drawn)}`);
  await fits(place, "the picture");
  const wide = await screen.evaluate((frame) => frame.scrollWidth - frame.clientWidth);
  assert(wide <= 1, `the app's screen does not scroll sideways: ${wide}`);
  console.log(`PASS ${name} at ${size.width}x${size.height}`);
}

// The app with every kind of block, used with the keyboard alone: what a person does reaches the app, what they call
// off does not, and the app's answer is on the page.
async function useBlocks({ page, name, answers }, size) {
  const screen = smallScreen(await desktopOf(page), "every-block");
  const last = async (words) => {
    try {
      await screen.getByText(`Last: ${words}`).waitFor({ state: "visible", ...wait });
    } catch (error) {
      const shown = (await screen.innerText().catch(() => "no window")).slice(0, 300);
      throw new Error(`the app never showed ${words} but ${JSON.stringify(shown)}. Focus: ${
        await page.evaluate(() => document.activeElement?.outerHTML.slice(0, 160))}. Inputs: ${
        answers.filter((answer) => /frame\/|loaded/.test(answer)).join(", ")}`, { cause: error });
    }
  };
  const button = (label) => screen.getByRole("button", { name: label, exact: true });
  await screen.getByText("Every block", { exact: true }).waitFor({ state: "visible", ...wait });
  await last("Opened"); // the app's second screen; a press on the first one may come too late
  await button("Nested").press("Enter");
  await last("asked, refused");
  await screen.getByLabel("Write").fill("typed here");
  await screen.getByLabel("Write").press("Enter");
  await last('TextSubmitted { action: "note", text: "typed here" }');
  await screen.getByLabel("Alerts").press("Space");
  await last("ToggleChanged");
  assert(await screen.getByLabel("Alerts").isChecked(), "the app keeps the choice");
  await screen.getByLabel("Mode").selectOption("loud");
  await last("SelectChanged");
  const second = screen.getByRole("tab", { name: "Second", exact: true });
  await screen.getByRole("tab", { name: "First", exact: true }).press("ArrowRight");
  assert(await second.evaluate((tab) => tab.matches(":focus")), "an arrow key moves to the next tab");
  await second.press("Enter");
  await last('TabSelected("second")');
  // Called off, the question does nothing, and its button has the focus again.
  const dialog = screen.locator("dialog[open]");
  await button("Remove").press("Enter");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).press("Enter");
  await dialog.waitFor({ state: "hidden", ...wait });
  assert(await button("Remove").evaluate((opener) => opener.matches(":focus")), "the focus is back on its button");
  await last('TabSelected("second")');
  await button("Remove").press("Enter");
  await dialog.getByRole("button", { name: "Confirm", exact: true }).press("Enter");
  await last('Confirmed("remove")');
  console.log(`PASS ${name} uses every block at ${size.width}x${size.height}`);
}

// Two windows of one person show the same picture. The one that shared it signs out, and nobody touches the other.
async function signOut(first, known, running) {
  const second = await signIn({ ...known, count: known.count + 500 });
  const open = await desktop(second);
  // Each opening starts the app anew, and Home has no list of running apps yet. So the second window opens its own, and
  // from now on its page reads the first one's. Everything after that is Home's page, which reads and draws.
  const { capsule_id: capsule, opening } = await open(app);
  const own = opening || capsule;
  const screenOf = async ({ page }) => smallScreen(await desktopOf(page), app);
  const drawn = await screenOf(second);
  await drawn.getByText("Shared file", { exact: true }).waitFor(wait);
  let asked = false;
  await second.page.route((url) => url.pathname === "/api/apps/home/frame" && url.searchParams.get("app") === own, (route) => {
    const address = new URL(route.request().url());
    address.searchParams.set("app", running);
    // Until then this window has seen the pictures of its own app, which has numbers of its own.
    if (!asked) address.searchParams.delete("after");
    asked = true;
    return route.continue({ url: address.href });
  });
  for (const end = Date.now() + wait.timeout; !asked && Date.now() < end;) await new Promise((done) => setTimeout(done, 100));
  assert(asked, "the second window asks for no picture any more");
  // Named while both desktops are there: after Sign Out the first page has none to look in.
  const pictures = [];
  for (const window of [first, second]) pictures.push((await screenOf(window)).locator('img[alt="The picture you chose"]'));
  for (const [which, window, one] of [["first", first, pictures[0]], ["second", second, pictures[1]]]) {
    try {
      await one.waitFor({ state: "visible", ...wait });
    } catch (error) {
      const shown = await (await screenOf(window)).innerText().catch(() => "no window");
      throw new Error(`the ${which} window shows no picture. The first one's app is ${running}, the second one's was ${own}: ${
        JSON.stringify(shown)}. Last answers: ${window.answers.slice(-10).join(", ")}`, { cause: error });
    }
  }
  const { page } = first;
  const shell = await desktopOf(page);
  await shell.locator('[data-id="bar.home"]').click(wait);
  await shell.locator('[data-id="home.leave"]').click(wait);
  await page.getByRole("dialog", { name: "Sign Out?" }).getByRole("button", { name: "Sign Out" }).click(wait);
  await page.locator("#home-unlock").waitFor({ state: "visible", ...wait });
  for (const one of pictures) await one.waitFor({ state: "hidden", timeout: 10000 });
  try {
    await drawn.getByText("The file is no longer shared.").waitFor({ state: "visible", timeout: 20000 });
  } catch (error) {
    const shown = await drawn.innerText().catch(() => "no window");
    throw new Error(`the app does not hear that the file is gone. ${running}: ${JSON.stringify(shown)}, ${
      JSON.stringify(await said(second.page))}. Last answers: ${second.answers.slice(-8).join(", ")}`, { cause: error });
  }
  await second.context.close();
  console.log(`PASS ${known.name} signs out`);
}

try {
  for (const known of people) {
    const person = await signIn(known);
    for (const size of Object.values(sizes)) {
      await person.page.setViewportSize(size);
      await person.page.reload();
      const open = await desktop(person);
      if (size === sizes.desktop) await keepFiles(person, open);
      await open("every-block");
      await useBlocks(person, size);
      await closeWindows(await desktopOf(person.page), wait);
      const opened = await open(app);
      assert.equal(opened.attach_kind, "component", JSON.stringify(opened));
      assert.equal(opened.launch_status, "launched", JSON.stringify(opened));
      await shareFiles(person, size);
      if (size === sizes.phone) await signOut(person, known, opened.opening || opened.capsule_id);
    }
    await person.context.close();
  }
} finally {
  await browser.close();
}
