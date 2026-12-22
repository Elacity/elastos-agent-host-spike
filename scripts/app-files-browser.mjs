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

// Home's desktop, and what its icons do.
async function desktop({ page, answers }) {
  try {
    await page.waitForFunction(() => document.body.dataset.homeStatus === "ready"
      && document.body.dataset.homeAuthority === "signed", null, wait);
  } catch (error) {
    const first = await said(page);
    await page.waitForTimeout(60000);
    throw new Error(`Home's desktop does not come. After 1 minute: ${JSON.stringify(first)}. After 2: ${
      JSON.stringify(await said(page))}. Last answers: ${answers.slice(-14).join(", ")}`, { cause: error });
  }
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator("#desktop").waitFor({ state: "visible", ...wait });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  return async (target) => {
    const homeToken = await page.locator("#active-shell-frame").evaluate((frame) => {
      const hash = new URL(frame.dataset.route || frame.getAttribute("src") || "", location.href).hash;
      return new URLSearchParams(hash.replace(/^#/, "")).get("home_token") || "";
    });
    assert(homeToken, "the desktop keeps its sign-in");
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
  await screen.getByText("Shared file", { exact: true }).waitFor({ state: "visible", ...wait });
  // Escape answers the question and leaves the app open.
  await ask();
  await page.keyboard.press("Escape");
  await screen.getByText("You chose no file.").waitFor({ state: "visible", ...wait });
  await choose("note.txt", "The file says: seen in a browser");
  const place = screen.locator('iframe[title="The picture you chose"]');
  for (const [file, kind] of [["small.png", "png"], ["small.jpg", "jpeg"], ["small.webp", "webp"]]) {
    await choose(file, "The file is a picture.");
    await place.and(page.locator(`iframe[srcdoc*="data:image/${kind};"]`)).waitFor({ state: "visible", ...wait });
    assert.equal(await place.getAttribute("sandbox"), "", "the picture's own page has no rights");
    const drawn = page.frames().find((frame) => frame.parentFrame() === page.mainFrame() && frame.url() === "about:srcdoc");
    assert(drawn, "the picture has a page of its own");
    await drawn.locator("img").waitFor({ state: "visible", ...wait });
    assert.equal(await drawn.locator("img").evaluate((image) => image.decode().then(() => image.naturalWidth)), 24, file);
  }
  await choose("large.png", /Home refused: .*12288 bytes/);
  assert.equal(await screen.locator("iframe").count(), 0, "a picture over the limit is not shown");
  const wide = await page.evaluate(() => {
    const frame = document.querySelector("#home-v2-frame");
    return frame.scrollWidth - frame.clientWidth;
  });
  assert(wide <= 1, `the app's screen does not scroll sideways: ${wide}`);
  console.log(`PASS ${name} at ${size.width}x${size.height}`);
}

try {
  for (const known of people) {
    const person = await signIn(known);
    for (const size of Object.values(sizes)) {
      await person.page.setViewportSize(size);
      await person.page.reload();
      const open = await desktop(person);
      if (size === sizes.desktop) await keepFiles(person, open);
      const opened = await open(app);
      assert.equal(opened.attach_kind, "component", JSON.stringify(opened));
      assert.equal(opened.launch_status, "launched", JSON.stringify(opened));
      await shareFiles(person, size, opened.capsule_id);
    }
    await person.context.close();
  }
} finally {
  await browser.close();
}
