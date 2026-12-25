// The update as the person sees it, at a desk and with a phone (E2E-5): the words of the update card, a photo in Library,
// and the person's talk with Assistant, their contact and their linked wallet, each on its own screen. The update
// journey (update-hop-compare.py) does the update; home-passkey-virtual-auth-smoke.mjs calls these looks at its steps.
import { renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { resizeInstalledHome } from "../ci-installed-home-navigation.mjs";
import { assertPlainUserSurface, captureView, PHONE_VIEWPORT } from "./e2e-journey-common.mjs";
import { assert, Person, until, WAIT } from "./journey.mjs";
import { FILES, TALK } from "./update-hop-made.mjs";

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

/**
 * `folder` gets a picture of every look and looks.json: for each step and size `true`, or why it failed. `person` has
 * the contact's name and the address of the linked wallet.
 */
export function seenByPerson({ page, base = "http://localhost:8090", folder }) {
  const desk = page.viewportSize(), seen = {};
  const maya = new Person("the person", base, "desk", page.context(), page, folder);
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
    await resizeInstalledHome(page, size === "phone" ? PHONE_VIEWPORT : desk);
    maya.size = size;
  }
  // On a phone an open window covers the Dock. The person closes it before they open something else.
  async function putAway() {
    if (maya.size !== "phone") return;
    const front = (await maya.desktop()).locator("section.window.window-active:visible");
    while (await front.count()) await maya.close(await front.first().getAttribute("data-target"));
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
  const card = async (label, read, controls, own) => {
    const system = await maya.system("about");
    await system.locator("#runtime-update").waitFor({ state: "visible", ...WAIT });
    if (own) assertPlainUserSurface(await system.locator("#update-background").innerText(WAIT));
    // On a phone the list of sections slides away first.
    if (maya.size === "phone") await system.locator('#system-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached", ...WAIT });
    await system.evaluate(() => Promise.all(document.getAnimations().filter((one) => one.effect.getComputedTiming().endTime !== Infinity)
      .map((one) => one.finished.catch(() => {}))));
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
    /** The card with the offer. `own`: it is this source's card and not the published release's. `last`: the size at
     * which nobody reads a later offer. */
    async offer(name, version, news, { own = false, sizes = ["phone", "desk"], last } = {}) {
      const read = (text) => readOffer(text, version, news);
      for (const size of sizes) {
        await look("offer", size, async () => {
          const system = await card(`seen-offer-${name}`, read, ["#runtime-update-apply"], own);
          if (own && size === "desk") await stays(system, read);
        }, size === last);
      }
    },
    /** The card when the update that was approved at this size is done. */
    done: (name, version, size) => look("done", size, () => card(`seen-done-${name}`, (text) => readDone(text, version), [], true)),
    /** The photo in its folder, and opened. */
    async photo(name, sizes, last) {
      for (const size of sizes) {
        await look("photo", size, async () => {
          await putAway();
          const library = await maya.open("library"), file = FILES.photo.split("/").at(-1);
          if (size === "phone") await library.locator("#more-button").waitFor(WAIT);
          await library.locator("#places button", { hasText: "Pictures" }).first().click(WAIT);
          const item = library.locator("#content .item", { hasText: file });
          await item.waitFor(WAIT);
          await maya.look(`seen-photo-${name}`, library);
          await item.dblclick(WAIT);
          const shown = library.locator(".preview-frame img");
          await shown.waitFor(WAIT);
          await until("the photo", () => shown.evaluate((node) => node.complete && node.naturalWidth > 0), 30);
          assert.deepEqual(await shown.evaluate((node) => [node.naturalWidth, node.naturalHeight]), [desk.width, desk.height], "the photo has another size");
          await maya.look(`seen-photo-open-${name}`, library, { controls: [".preview-frame img"] });
          await library.locator("#dialog [data-dialog-close]").first().click(WAIT);
          await maya.close("library");
        }, last);
      }
    },
    /** The talk with Assistant, the contact and the linked wallet, where the person looks for them. */
    async screens(name, sizes, person, last) {
      for (const size of sizes) {
        await look("screens", size, async () => {
          await putAway();
          const assistant = await maya.assistant();
          await assistant.getByText(TALK.answer).first().waitFor(WAIT);
          await assistant.getByText(TALK.question).first().waitFor(WAIT);
          await maya.look(`seen-assistant-${name}`, assistant);
          await assistant.locator("#agent-shelf-flip-back").click(WAIT);
          await (await maya.desktop()).locator("#assistant-space").waitFor({ state: "hidden", ...WAIT });
          const people = await maya.people();
          await people.getByText(person.contact).first().waitFor(WAIT);
          await maya.look(`seen-people-${name}`);
          await maya.closePeople();
          const wallet = await maya.open("wallet"), end = person.wallet.slice(-4).toLowerCase();
          await until("the linked wallet", async () => (await wallet.locator("body").innerText()).toLowerCase().includes(end), 30);
          await maya.look(`seen-wallet-${name}`, wallet);
          await maya.close("wallet");
        }, last);
      }
    },
  };
}
