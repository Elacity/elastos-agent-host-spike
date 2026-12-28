#!/usr/bin/env node
// A person shares files with an app in Home's own page, in a real browser: the owner and a guest, each at desktop
// and phone size. scripts/v3-acceptance/path-15-files-and-images.py starts the installed Home and calls this.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, files] = process.argv.slice(2);
assert(base && files, "usage: app-files-browser.mjs <Home address> <folder with the files to share>");
const app = "files-demo";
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

const tokenOf = (route) => new URLSearchParams(new URL(route, base).hash.slice(1)).get("home_token");

async function signIn({ name, id, key, count }) {
  const context = await browser.newContext({ viewport: sizes.desktop });
  const page = await context.newPage();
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

async function shellToken(page) {
  const homeToken = await page.locator("#active-shell-frame").evaluate((frame) => {
    const hash = new URL(frame.dataset.route || frame.getAttribute("src") || "", location.href).hash;
    return new URLSearchParams(hash.replace(/^#/, "")).get("home_token") || "";
  });
  assert(homeToken, "the desktop keeps its sign-in");
  return homeToken;
}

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
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator('body[data-home-status="ready"] #desktop').waitFor({ state: "visible", ...wait });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  return async (target) => {
    const homeToken = await shellToken(page);
    const answer = page.waitForResponse((r) => r.url().endsWith("/api/apps/home/launch")
      && r.request().postDataJSON().target === target);
    await shell.evaluate(([target, homeToken]) => parent.postMessage({
      type: "home:launch-target", requestId: `files-${target}-${Date.now()}`, target, query: {}, homeToken,
    }, "*"), [target, homeToken]);
    const reply = await answer;
    assert.equal(reply.status(), 200, `${target} opens`);
    return reply.json();
  };
}

async function keepFiles({ page, context, name }, open) {
  const headers = { "x-elastos-home-token": tokenOf((await open("library")).route), origin: "null",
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

async function shareFiles({ page, name }, size, running) {
  const screen = page.locator(`#home-v2-frame[data-app="${running}"]`);
  const dialog = screen.locator("dialog[open]");
  const fits = async (part, what) => {
    const box = await part.boundingBox();
    assert(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= size.width + 1 && box.y + box.height <= size.height + 1,
      `${what} fits the window: ${JSON.stringify(box)}`);
  };
  const ask = async () => {
    await screen.getByRole("button", { name: "Choose a file", exact: true }).click();
    await dialog.waitFor({ state: "visible", ...wait });
    await fits(dialog, "the list of files");
  };
  const choose = async (file, words) => {
    await ask();
    await dialog.getByRole("button", { name: "Open folder Documents", exact: true }).click();
    const row = dialog.getByRole("button", { name: file, exact: true });
    await row.waitFor({ state: "visible", ...wait });
    await row.scrollIntoViewIfNeeded();
    await fits(row, file);
    await row.click();
    await screen.getByText(words).waitFor({ state: "visible", ...wait });
    await dialog.waitFor({ state: "hidden", timeout: 5000 });
  };
  // The picture in its place, on a page of its own. That page says itself what it is: where the browser gives it a
  // process of its own, as the full Chromium does, Playwright's list of frames has no address for it.
  const drawnIn = async (place) => {
    const image = place.contentFrame().locator("img");
    await image.waitFor({ state: "visible", ...wait });
    assert.equal(await image.evaluate((drawn) => drawn.ownerDocument.URL), "about:srcdoc", "the picture has a page of its own");
    return image;
  };
  await screen.getByText("Shared file", { exact: true }).waitFor({ state: "visible", ...wait });
  // Escape answers the question and leaves the app open.
  await ask();
  await page.keyboard.press("Escape");
  await screen.getByText("You chose no file.").waitFor({ state: "visible", ...wait });
  await choose("note.txt", "The file says: seen in a browser");
  const place = screen.locator('iframe[title="The picture you chose"]');
  for (const [file, kind] of [["small.png", "png"], ["small.jpg", "jpeg"], ["small.webp", "webp"]]) {
    await choose(file, "The file is a picture.");
    const shown = place.and(page.locator(`iframe[srcdoc*="data:image/${kind};"]`));
    await shown.waitFor({ state: "visible", ...wait });
    assert.equal(await place.getAttribute("sandbox"), "", "the picture's own page has no rights");
    assert.equal(await (await drawnIn(shown)).evaluate((image) => image.decode().then(() => image.naturalWidth)), 24, file);
  }
  // Exactly 12 KiB is shown, and one byte more is not. The picture before has the same words, so look at the bytes.
  await choose("limit.png", "The file is a picture.");
  const limit = readFileSync(join(files, "limit.png")).toString("base64");
  await page.waitForFunction((data) => document.querySelector("#home-v2-frame iframe")?.srcdoc.includes(data), limit, wait);
  for (const file of ["over.png", "large.png"]) {
    await choose(file, /Home refused: .*12288 bytes/);
    assert.equal(await place.count(), 0, `${file} is over the limit and not shown`);
  }
  // A picture wider than the window, while it is on the screen: nothing scrolls sideways, and all of it is seen.
  await choose("wide.png", "The file is a picture.");
  await place.waitFor({ state: "visible", ...wait });
  const inside = await (await drawnIn(place)).evaluate((image) => image.decode().then(() => {
    const [all, seen] = [document.scrollingElement, image.getBoundingClientRect()];
    return { across: all.scrollWidth - innerWidth, down: all.scrollHeight - innerHeight,
      right: seen.right - innerWidth, bottom: seen.bottom - innerHeight, width: seen.width, height: seen.height };
  }));
  assert(inside.across <= 1 && inside.down <= 1 && inside.right <= 1 && inside.bottom <= 1,
    `the whole picture is seen: ${JSON.stringify(inside)}`);
  assert(Math.abs(inside.width / inside.height - 1600 / 600) < 0.05, `the picture keeps its shape: ${JSON.stringify(inside)}`);
  await fits(place, "the picture");
  const wide = await page.evaluate(() => {
    const frame = document.querySelector("#home-v2-frame");
    return frame.scrollWidth - frame.clientWidth;
  });
  assert(wide <= 1, `the app's screen does not scroll sideways: ${wide}`);
  console.log(`PASS ${name} at ${size.width}x${size.height}`);
}

// The app with every kind of block, used with the keyboard alone: what a person does reaches the app, what they call
// off does not, and the app's answer is on the page.
async function useBlocks({ page, name, answers }, size, running) {
  const screen = page.locator(`#home-v2-frame[data-app="${running}"]`);
  const last = async (words) => {
    try {
      await screen.getByText(`Last: ${words}`).waitFor({ state: "visible", ...wait });
    } catch (error) {
      const shown = await page.locator("#home-v2-frame").evaluate((frame) => frame.innerText.slice(0, 300));
      throw new Error(`the app never showed ${words} but ${JSON.stringify(shown)}. Status: ${await page.locator("#home-v2-frame-status").textContent().catch(() => "?")}. Focus: ${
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
  assert(await second.evaluate((tab) => tab === document.activeElement), "an arrow key moves to the next tab");
  await second.press("Enter");
  await last('TabSelected("second")');
  // Called off, the question does nothing, and its button has the focus again.
  const dialog = screen.locator("dialog[open]");
  await button("Remove").press("Enter");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).press("Enter");
  await dialog.waitFor({ state: "hidden", ...wait });
  assert(await button("Remove").evaluate((opener) => opener === document.activeElement), "the focus is back on its button");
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
  // Each opening starts the app anew, and Home has no list of running apps yet. So the second window opens its own,
  // and then its page is pointed at the first one's. From there on it is Home's page that reads and draws.
  const own = (await open(app)).capsule_id;
  await second.page.locator(`#home-v2-frame[data-app="${own}"]`).getByText("Shared file", { exact: true }).waitFor(wait);
  const asked = second.page.waitForRequest((r) => {
    const url = new URL(r.url());
    return url.pathname === "/api/apps/home/frame" && url.searchParams.get("app") === running;
  }, wait).catch((error) => error);
  await second.page.locator("#home-v2-frame").evaluate((frame, id) => {
    frame.dataset.app = id;
    if (frame.dataset.opening) frame.dataset.opening = id; // the page reads the screen of this opening first
  }, running);
  const late = await asked;
  assert(!(late instanceof Error), `the second window never asks for the first one's app: ${late.message}`);
  const picture = ({ page }) => page.locator('#home-v2-frame iframe[title="The picture you chose"]');
  for (const [which, window] of [["first", first], ["second", second]]) {
    try {
      await picture(window).waitFor({ state: "visible", ...wait });
    } catch (error) {
      const shown = await window.page.locator("#home-v2-frame").evaluate((frame) => ({ ...frame.dataset, hidden: frame.hidden, text: frame.textContent }));
      throw new Error(`the ${which} window shows no picture. The first one's app is ${running}, the second one's was ${own}: ${
        JSON.stringify(shown)}. Last answers: ${window.answers.slice(-10).join(", ")}`, { cause: error });
    }
  }
  const { page } = first;
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  const homeToken = await shellToken(page);
  await shell.evaluate((homeToken) => parent.postMessage({ type: "home:sign-out", requestId: "leave", homeToken }, "*"), homeToken);
  await page.getByRole("dialog", { name: "Sign Out?" }).getByRole("button", { name: "Sign Out" }).click(wait);
  await page.locator("#home-unlock").waitFor({ state: "visible", ...wait });
  for (const window of [first, second]) await picture(window).waitFor({ state: "hidden", timeout: 10000 });
  try {
    await second.page.locator("#home-v2-frame").getByText("The file is no longer shared.").waitFor({ state: "visible", timeout: 20000 });
  } catch (error) {
    const shown = await second.page.locator("#home-v2-frame").evaluate((frame) => ({ app: frame.dataset.app, hidden: frame.hidden, text: frame.textContent }));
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
      await useBlocks(person, size, (await open("every-block")).capsule_id);
      const opened = await open(app);
      assert.equal(opened.attach_kind, "component", JSON.stringify(opened));
      assert.equal(opened.launch_status, "launched", JSON.stringify(opened));
      await shareFiles(person, size, opened.capsule_id);
      if (size === sizes.phone) await signOut(person, known, opened.capsule_id);
    }
    await person.context.close();
  }
} finally {
  await browser.close();
}
