// The update as the person sees it, at a desk and with a phone (E2E-5): the words of the update card, a photo in Library,
// and the person's talk with Assistant, their contact and their linked wallet, each on its own screen. The update
// journey (update-hop-compare.py) does the update; home-passkey-virtual-auth-smoke.mjs calls these looks at its steps.
import { readFile } from "node:fs/promises";
import { renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { resizeInstalledHome } from "../ci-installed-home-navigation.mjs";
import { assertPlainUserSurface, captureView, escapeRegExp, PHONE_VIEWPORT } from "./e2e-journey-common.mjs";
import { pressTopPageControl } from "./home-top-page-press.mjs";
import { assert, Person, until, WAIT } from "./journey.mjs";
import { FILES, PUBLISHED, sha256, TALK } from "./update-hop-made.mjs";
import { askedBy, contentOf, desktopOf, screensOf } from "./home-place.mjs";

export const AVAILABLE = "An update is available. Home will restart after your approval.";
export const UP_TO_DATE = "Home is up to date.";
export const updated = (version) => `Updated to ${version}. Reload Home to finish.`;

/** What the card says of an offer, or why a person would not understand it. */
export function readOffer(text, version, news) {
  assertPlainUserSurface(text, { allowCopyId: true });  // the publisher's id, which the person compares
  const lines = text.split("\n").map((line) => line.trim()).filter(Boolean);
  assert.equal(lines[0], `Update to ElastOS ${version}`, "the card does not begin with the offered version");
  assert.equal(lines[1], AVAILABLE, "the card does not say that an update is available and that Home will restart");
  const heading = lines.findIndex((line) => /^what's new$/i.test(line));
  assert(heading > 0 && lines[heading + 1] === news, "the card does not say what is new");
  assert(lines.includes("Update and restart Home"), "the card has no button that says what it does");
  return lines;
}

/** What the card says after the update. */
export function readDone(text, version) {
  assertPlainUserSurface(text, { allowCopyId: true });
  assert(text.includes(updated(version)) || text.includes(UP_TO_DATE), `the card does not say that the update is done: ${text}`);
  assert(!text.includes("Update and restart Home"), "the card still offers an update");
}

/** Only the new page has a place for sealed views. The old desktop can already say it is ready. */
export async function reloadUpdatedHome(page) {
  const button = page.locator("#home-update-bar").getByRole("button", { name: "Reload", exact: true });
  await button.waitFor({ state: "visible", ...WAIT });
  await page.evaluate(() => { window.__beforeReload = true; });
  await pressTopPageControl(button, { label: "Reload on the update bar" });
  await page.waitForFunction(
    () => window.__beforeReload !== true && document.body?.dataset.homeStatus === "ready"
      && document.querySelector("#home-update-bar")?.hidden === true
      && document.querySelector("#home-view-frame") && document.querySelector("#home-desktop")?.hidden === false,
    null, WAIT);
  await (await desktopOf(page, WAIT)).locator('body[data-home-status="ready"] #desktop')
    .waitFor({ state: "visible", ...WAIT });
}

// A narrow Library shows the list of places separately. The files can be rows or tiles.
async function libraryItem(screen, folder, file) {
  await screen.getByRole("toolbar", { name: "Folder tools" }).waitFor({ state: "attached", ...WAIT });
  const places = screen.getByRole("button", { name: "Places", exact: true });
  if (await places.isVisible()) await places.click(WAIT);
  await screen.getByRole("option", { name: new RegExp(`^${folder}`) }).first().click(WAIT);
  const files = screen.locator('[data-id="files"]');
  const name = new RegExp(`^${escapeRegExp(file)}`);
  const item = files.getByRole("row", { name }).or(files.getByRole("option", { name }));
  await item.waitFor(WAIT);
  return item;
}

async function closePreview(screen) {
  const dialog = screen.getByRole("dialog");
  await dialog.getByRole("button", { name: "Close", exact: true }).click(WAIT);
  await dialog.waitFor({ state: "hidden", ...WAIT });
}

export async function readUpdateDocument(screen, content, file = "upgrade.txt") {
  const item = await libraryItem(screen, "Documents", file);
  await item.dblclick(WAIT);
  const text = screen.getByRole("textbox", { name: `The text of ${file}`, exact: true });
  await text.waitFor(WAIT);
  await screen.getByText("Loading the text…", { exact: true }).waitFor({ state: "hidden", ...WAIT });
  assert.equal(await text.inputValue(WAIT), content, "Library shows a different document");
  await closePreview(screen);
}

async function visibleScreen(maya, desktop, target) {
  const holder = screensOf(desktop, target).filter({ visible: true });
  await holder.waitFor(WAIT);
  const screen = await contentOf(holder, WAIT);
  await maya.screen(screen, target);
  return screen;
}

const CLOSED = "/api/apps/home/window-closed";
const SUMMARY = "/api/apps/system/summary";
const tokenOf = (route) => new URLSearchParams(String(route || "").split("#")[1] || "").get("home_token") || "";

// The System windows that read from Home of `version`, and what Home heard of their ends.
function systemWindows(page, version) {
  const context = page.context(), open = new Set(), behind = new Set(), told = new Set(), telling = new Set();
  const path = (request) => new URL(request.url()).pathname;
  const closed = (request) => {
    if (path(request) !== CLOSED) return null;
    try {
      const said = request.postDataJSON();
      return said?.app === "system" ? said : null;
    } catch { return null; }
  };
  context.on("request", (request) => {
    if (closed(request)) telling.add(request);
  });
  context.on("requestfailed", (request) => telling.delete(request));
  context.on("response", (answer) => {
    const request = answer.request(), said = closed(request);
    if (said) {
      telling.delete(request);
      // Home notes the end of a window before it tells the app, which may be gone already.
      const status = answer.status();
      if (status === 200 || (said.run && ![400, 401, 403].includes(status))) told.add(said.app_token);
    }
    if (version && path(request) === SUMMARY && answer.ok()) {
      const token = request.headers()["x-elastos-home-token"];
      answer.json().then(({ runtime }) => {
        if (token && runtime?.version === version) open.add(token);
      }, () => {});
    }
  });
  return {
    leaves(tokens) {
      for (const token of [...open, ...tokens]) behind.add(token);
      version = "";
    },
    async heard(tokens) {
      await until("Home heard that System was closed", () => telling.size === 0 && tokens.every((token) => told.has(token)), 30);
    },
    async left(home) {
      for (const token of behind) {
        if (told.has(token)) continue;
        const status = await page.evaluate(async ({ path, home, body }) => (await fetch(path, {
          method: "POST", headers: { "content-type": "application/json", "x-elastos-home-token": home },
          body: JSON.stringify(body), signal: AbortSignal.timeout(30_000),
        })).status, { path: CLOSED, home, body: { app: "system", app_token: token, run: "", window: 0 } });
        assert(status === 200, `Home did not hear that a System window of the page before was closed: ${status}`);
      }
      behind.clear();
    },
  };
}

/**
 * `folder` gets a picture of every look and looks.json: for each step and size `true`, or why it failed. `person` has
 * the contact's name and the address of the linked wallet.
 */
export function seenByPerson({ page, base = "http://localhost:8090", folder, made, version }) {
  const desk = page.viewportSize(), seen = {};
  const maya = new Person("the person", base, "desk", page.context(), page, folder);
  const windows = systemWindows(page, version);
  const systemTokens = async () => {
    const shown = screensOf(await maya.desktop(), "system");
    const routes = await shown.evaluateAll((frames) => frames.map((frame) => frame.dataset.route || frame.src));
    return routes.map(tokenOf).filter(Boolean);
  };
  const note = (step, size, how) => {
    seen[step] = { ...seen[step], [size]: how };
    writeFileSync(join(folder, "looks.json.tmp"), JSON.stringify(seen) + "\n", { mode: 0o600 });
    renameSync(join(folder, "looks.json.tmp"), join(folder, "looks.json"));
  };
  // The window size is all that differs. A window that Home opened on a phone keeps its small size at the desk, so the
  // person closes what is open there first.
  async function hold(size) {
    if (maya.size === size) return;
    await putAway();
    const now = size === "phone" ? PHONE_VIEWPORT : desk;
    await resizeInstalledHome(page, now);
    await maya.handAway();
    maya.size = size;
  }
  // On a phone an open window covers the Dock. The person closes it before they open something else.
  async function putAway() {
    if (maya.size !== "phone") return;
    const front = (await maya.desktop()).locator("section.window.window-active:visible");
    while (await front.count()) {
      await maya.close(await front.first().getAttribute("data-target"));
      // The switch lies over the menu too.
      await maya.handAway();
    }
  }
  // `last`: this step is done at that size, and nobody looks at it again.
  async function look(step, size, work, last = true) {
    await hold(size);
    try {
      await work();
      if (last) note(step, size, true);
    } catch (error) {
      note(step, size, String(error.message).slice(0, 600));
      await page.screenshot({ path: join(folder, `seen-${step}-${size}-stopped.png`) }).catch(() => {});
      throw new Error(`the person at a ${size} (${step}): ${error.message}`);
    }
  }
  // `own`: the words are this source's, so the switch below the card, for updates that Home looks for by itself, is read
  // too. The published release's words stay as they are.
  const card = async (label, read, controls, own, section = "about") => {
    const system = await maya.system(section);
    await system.locator("#runtime-update").waitFor({ state: "visible", ...WAIT });
    if (own) assertPlainUserSurface(await system.locator("#update-background").innerText(WAIT));
    // On a phone the list of sections slides away first.
    if (maya.size === "phone") await system.locator('#system-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached", ...WAIT });
    await maya.still(system.locator("body").first());
    // The published release takes its offer off the card for a moment, each time that it looks for updates again.
    let wrong;
    await until("the update card", async () => {
      try {
        read(await system.locator("#runtime-update").innerText());
        for (const control of controls) await system.locator(control).scrollIntoViewIfNeeded({ timeout: 1000 });
        await captureView(page, system, join(folder, `${label}-${maya.size}.png`), controls);
        read(await system.locator("#runtime-update").innerText());
        return true;
      } catch (error) { wrong = error; return false; }
    }).catch(() => { throw wrong; });
    return system;
  };
  // Home looks for updates again every half minute while System is open. Its offer stays on the card meanwhile.
  const stays = async (system, read, seconds = 35) => {
    for (const end = Date.now() + seconds * 1000; Date.now() < end; await new Promise((done) => setTimeout(done, 300))) {
      read(await system.locator("#runtime-update").innerText());
    }
  };

  return {
    hold,
    /** The person puts System away, and Home hears it. While System stays open, 3.0 asks the update server every ten
     * minutes only; whoever opens it anew reads what the server says now. */
    async away() {
      await hold("desk");
      const tokens = await systemTokens();
      await maya.close("system");
      await windows.heard(tokens);
    },
    /** The page of Home is about to go, and its System windows with it. */
    async leaves() {
      windows.leaves(await systemTokens());
    },
    /** Home hears that those windows are closed. The page of an earlier release cannot say so. */
    left: windows.left,
    /** The card with the offer. `own`: it is this source's card and not the published release's. `last`: the size at
     * which nobody reads a later offer. */
    async offer(name, version, news, { own = false, sizes = ["phone", "desk"], last } = {}) {
      const read = (text) => readOffer(text, version, news);
      for (const size of sizes) {
        await look("offer", size, async () => {
          const system = await card(`seen-offer-${name}`, read, ["#runtime-update-apply"], own, own ? "updates" : "about");
          if (own && size === "desk") await stays(system, read);
        }, size === last);
      }
    },
    /** The card when the update that was approved at this size is done. */
    done: (name, version, size) => look("done", size, () => card(`seen-done-${name}`, (text) => readDone(text, version), [], true)),
    /** Ask the upgraded components for the originals, in addition to the service checks. */
    originals: (name, messages) => look("originals", "desk", async () => {
      const chat = await maya.open("chat-room", { screen: true });
      const conversations = chat.getByRole("listbox", { name: "Conversations" });
      await conversations.getByRole("option", { name: /^(?:Community|Chat)(?:,|$)/ }).click(WAIT);
      const rows = chat.getByRole("log", { name: "Messages" }).getByRole("article");
      for (const text of messages) await rows.getByText(text, { exact: true }).waitFor(WAIT);
      await maya.close("chat-room");

      const library = await maya.open("library", { screen: true });
      await readUpdateDocument(library, PUBLISHED, FILES.published.split("/").at(-1));
      const [folder, file] = FILES.large.split("/");
      const item = await libraryItem(library, folder, file);
      await item.click({ ...WAIT, button: "right" });
      const [saved] = await Promise.all([
        page.waitForEvent("download", WAIT),
        library.getByRole("menuitem", { name: "Download", exact: true }).click(WAIT),
      ]);
      try {
        assert.equal(saved.suggestedFilename(), file);
        assert.equal(sha256(await readFile(await saved.path())), made.largeHash, `Library changed the large file at ${name}`);
      } finally {
        await saved.delete();
      }
      await maya.close("library");
    }, false), // The completed looks in the result each require both screen sizes.
    /** The photo in its folder, and opened. */
    async photo(name, sizes, last) {
      for (const size of sizes) {
        await look("photo", size, async () => {
          await putAway();
          const library = await maya.open("library", { screen: true }), file = FILES.photo.split("/").at(-1);
          const item = await libraryItem(library, "Pictures", file);
          await maya.look(`seen-photo-${name}`, library);
          // The file that this window loads for the preview, read on its way: the page takes the answer as a blob, and
          // of such an answer the browser's driver gives no bytes afterwards. The window shows the bytes that are compared.
          let given = null;
          const preview = '[data-id="d-picture"] img';
          const asked = (url) => url.pathname === "/api/apps/library/screen/picture" && url.searchParams.has("file");
          const read = async (route) => {
            if (!await askedBy(library, route.request())) return route.fallback();
            try {
              const answer = await route.fetch(), bytes = await answer.body();
              given = { ok: answer.ok(), hash: sha256(bytes) };
              await route.fulfill({ response: answer, body: bytes });
            } catch {
              given = { ok: false };
              await route.abort().catch(() => {});
            }
          };
          await page.route(asked, read);
          try {
            await item.dblclick(WAIT);
            await until("the file of the photo", () => given, 30);
          } finally {
            await page.unroute(asked, read);
          }
          assert(given.ok, "Library could not read the photo");
          assert.equal(given.hash, made.photoHash, "the photo changed");
          const shown = library.getByRole("dialog").getByRole("img", { name: file, exact: true });
          await shown.waitFor(WAIT);
          await until("the photo", () => shown.evaluate((node) => node.complete && node.naturalWidth > 0), 30);
          assert.deepEqual(await shown.evaluate((node) => [node.naturalWidth, node.naturalHeight]), [desk.width, desk.height], "the photo has another size");
          await maya.look(`seen-photo-open-${name}`, library, { controls: [preview] });
          await closePreview(library);
          await maya.close("library");
        }, last);
      }
    },
    /** The talk with Assistant, the contact and the linked wallet, where the person looks for them. */
    async screens(name, sizes, person, last) {
      for (const size of sizes) {
        await look("screens", size, async () => {
          await putAway();
          const desktop = await maya.desktop();
          if (!await maya.room(desktop).isVisible()) await maya.press("assistant");
          const assistant = await visibleScreen(maya, desktop, "assistant");
          if (size === "phone") await assistant.getByRole("button", { name: /Conversations|Back/ }).first().click(WAIT);
          await assistant.getByRole("listbox", { name: "Conversations" }).getByRole("option", { name: TALK.title }).click(WAIT);
          const messages = assistant.getByRole("log", { name: "Messages" });
          await messages.getByText(TALK.question).first().waitFor(WAIT);
          await messages.getByText(TALK.answer).first().waitFor(WAIT);
          await maya.look(`seen-assistant-${name}`, assistant);
          await maya.leaveRoom();
          await desktop.locator("#desktop").waitFor(WAIT);
          const people = await maya.people();
          await people.getByText(person.contact).first().waitFor(WAIT);
          await maya.look(`seen-people-${name}`);
          await maya.closePeople();
          const edge = desktop.locator('[data-rail="wallet"][data-shown="true"]');
          if (size === "phone") await maya.press("wallet");
          else if (!await edge.isVisible()) await desktop.locator('[data-id="bar.wallet"]').click(WAIT);
          const wallet = await visibleScreen(maya, desktop, "wallet");
          await wallet.getByRole("tab", { name: "Balance" }).click(WAIT);
          const address = `${person.wallet.slice(0, 6)}…${person.wallet.slice(-4)}`;
          const row = wallet.locator('[data-id="addresses"] .s-rows-view').getByRole("option", { name: new RegExp(address, "i") });
          await row.waitFor({ state: "visible", timeout: 30_000 });
          const full = wallet.locator('[data-id="card.address"]').getByText(person.wallet);
          if (!await full.isVisible()) await row.click(WAIT);
          await full.waitFor({ state: "visible", ...WAIT });
          await maya.look(`seen-wallet-${name}`, wallet, { walletAddress: person.wallet });
          if (await edge.isVisible()) {
            await desktop.locator('[data-id="rail.wallet.close"]').click(WAIT);
            await edge.waitFor({ state: "hidden", ...WAIT });
          } else {
            await maya.close("wallet");
          }
          const status = desktop.locator('[data-id="bar.status"]');
          await status.click(WAIT);
          const selected = ["auto", "light", "dark"].map(theme => `[data-id="status.${theme}"][aria-checked="true"]`).join(", ");
          const choice = desktop.locator(selected);
          await choice.waitFor({ state: "visible", ...WAIT });
          await maya.still(desktop.locator('.desk-panel[data-kind="status"]'));
          await choice.scrollIntoViewIfNeeded(WAIT);
          assert.equal(await choice.getAttribute("data-id"), "status." + person.theme, "Home shows another saved theme");
          await captureView(page, desktop, join(folder, `seen-preference-${name}-${size}.png`), [selected]);
          await status.click(WAIT);
          await choice.waitFor({ state: "hidden", ...WAIT });
        }, last);
      }
    },
  };
}
