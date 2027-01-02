// The first minutes of a Home when things come late or twice: a look that fails, a second
// window, a person who takes their time.
import assert from "node:assert/strict";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { gate, openDoor } from "./lib/home-door-fixture.mjs";

const nameField = (page) => page.getByRole("textbox", { name: "What should your friends call you?" });
const sheetOf = (page) => page.getByRole("dialog", { name: "Keep your Home safe", exact: true });

async function begin(page) {
  await nameField(page).fill("Maya");
  await page.keyboard.press("Enter");
}

async function writtenDown(page) {
  const sheet = sheetOf(page);
  await sheet.waitFor();
  const phrase = await sheet.locator("#keys-ready").innerText();
  await sheet.getByLabel("Written down? Type the last word").fill(phrase.split("-").at(-1));
  return { phrase, save: () => sheet.getByRole("button", { name: "Save the kit and open Home", exact: true }).click() };
}

test("The first start of a Home", { timeout: 180_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  for (const route of ["GET /api/auth/passkeys", "GET /api/auth/home/lock-status"]) {
    await t.test(`a new Home that does not answer ${route} at first still asks for its passphrase`, async (t) => {
      const { home, page, errors } = await openDoor(t, browser);
      await page.clock.install();
      home.refuse[route] = [503, ""];
      await begin(page);
      await page.locator("#home-unlock").waitFor({ state: "hidden" });
      assert.equal(await sheetOf(page).isVisible(), false);
      await page.clock.runFor(5_000);
      await sheetOf(page).waitFor();
      assert.deepEqual(errors, []);
    });
  }

  await t.test("a Home that is locked again asks nobody about its first passphrase", async (t) => {
    const { home, page } = await openDoor(t, browser);
    await page.clock.install();
    home.refuse["GET /api/auth/passkeys"] = [503, ""];
    await begin(page);
    await page.locator("#home-unlock").waitFor({ state: "hidden" });
    await page.evaluate(async () => (await import("./shell-core.js?v=home-wallpaper-20261030b")).clearHomeAuthorityToken());
    await page.clock.runFor(11_000);
    assert.equal(await sheetOf(page).isVisible(), false);
  });

  // The passphrase that is set is the one that somebody wrote down in the first window. What was written down in the
  // second opens nothing, so the second says that until its person goes on, whatever Home does meanwhile.
  for (const way of ["open", "open, and locked later", "locked", "locked, and opened in the first window"]) {
    await t.test(`a second window says that the passphrase is set, with Home ${way}`, async (t) => {
      const { home, page, address, context, errors } = await openDoor(t, browser), open = way.startsWith("open");
      await begin(page);
      const first = await writtenDown(page);
      const second = await context.newPage();
      second.setDefaultTimeout(way.includes("first window") ? 25_000 : 10_000);
      await second.goto(address);
      const other = await writtenDown(second);
      assert.notEqual(other.phrase, first.phrase);
      // The first window is a moment earlier. A second window that has looked before its press shows the lock instead.
      const press = gate(home, "POST /api/auth/home/wrap-keys");
      const anew = open ? null : second.waitForEvent("domcontentloaded");
      // Before a locked Home the page goes at once. It does not wait for its next look at Home.
      let stays = !open;
      second.once("framenavigated", () => { stays = false; });
      await second.route("**/api/apps/home/summary", (route) => stays ? route.abort() : route.fallback());
      await other.save();
      await press.reached;
      Object.assign(home, { kek: "passphrase-argon2id", phrase: first.phrase, locked: !open });
      home.refuse["POST /api/auth/home/wrap-keys"] = [422, "This Home has no plaintext recovery key to wrap"];
      press.open();
      await anew;
      const dialog = second.locator("#home-keys");
      const said = dialog.getByRole("status").getByText("Another window has set the passphrase of this Home. That one counts, not this one.", { exact: true });
      await said.waitFor();
      assert.equal(await dialog.getByRole("button", { name: "Lock Home", exact: true }).count(), 0);
      // The page looks at Home again, and loads again. Behind a locked Home stands no desktop.
      for (const again of [() => second.evaluate(() => document.dispatchEvent(new Event("visibilitychange"))), ...(open ? [] : [() => second.reload()])]) {
        await again();
        await second.waitForTimeout(1_000);
        await said.waitFor();
        if (!open) assert.equal(await second.locator("#desktop").count(), 0);
      }
      if (way.endsWith("later")) {
        const locked = second.waitForEvent("domcontentloaded");
        home.locked = true;
        await second.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
        await locked;
        await said.waitFor();
        assert.equal(await second.locator("#desktop").count(), 0);
      }
      const unlock = dialog.getByRole("button", { name: "Unlock Home", exact: true }), go = dialog.getByRole("button", { name: "Open Home", exact: true });
      if (way.includes("first window")) {
        home.locked = false;
        await go.waitFor();
        await said.waitFor();
      }
      const loaded = second.waitForEvent("domcontentloaded");
      if (way === "locked" || way.endsWith("later")) {
        await dialog.locator("#keys-phrase").fill(first.phrase);
        await unlock.click();
      } else {
        await go.press("Enter");
      }
      await loaded;
      await second.locator('body[data-home-status="ready"] #desktop').waitFor();
      assert.equal(home.locked, false);
      // Once the person has gone on, nothing says it again.
      await second.reload();
      await second.locator('body[data-home-status="ready"] #desktop').waitFor();
      await second.waitForTimeout(1_000);
      assert.equal(await dialog.isVisible(), false);
      assert.deepEqual(errors, []);
    });
  }

  await t.test("a browser that keeps nothing with its page still goes on", async (t) => {
    const { home, page, errors } = await openDoor(t, browser);
    await page.evaluate(() => { history.replaceState = () => { throw new DOMException("refused", "SecurityError"); }; });
    await begin(page);
    const first = await writtenDown(page);
    home.refuse["POST /api/auth/home/wrap-keys"] = [422, "This Home has no plaintext recovery key to wrap"];
    Object.assign(home, { kek: "passphrase-argon2id", phrase: first.phrase });
    await first.save();
    const dialog = page.locator("#home-keys");
    await dialog.getByRole("status").getByText("Another window has set the passphrase of this Home. That one counts, not this one.", { exact: true }).waitFor();
    const loaded = page.waitForEvent("domcontentloaded");
    await dialog.getByRole("button", { name: "Open Home", exact: true }).click();
    await loaded;
    await page.locator('body[data-home-status="ready"] #desktop').waitFor();
    assert.deepEqual(errors, []);
  });

  // Both stay on their sheet: nobody else says the sentence for them, and a lock that comes later waits for the answer.
  for (const who of ["a recovery", "a page that keeps nothing"]) for (const locked of [true, false]) {
    await t.test(`${who} that came second hears which passphrase counts, and waits, with Home ${locked ? "locked" : "open"}`, async (t) => {
      const { home, page, errors } = await openDoor(t, browser);
      await page.evaluate(async (recovers) => {
        if (!recovers) history.replaceState = () => { throw new DOMException("refused", "SecurityError"); };
        const { setHomeAuthorityToken } = await import("./shell-core.js?v=home-wallpaper-20261030b"), keys = await import("./home-keys.js");
        setHomeAuthorityToken("home-1");
        window.way = "waits";
        window.holds = keys.homeKeysChanging;
        const on = () => { window.way = "goes on"; }, off = (error) => { window.way = error?.message || "closed"; };
        if (recovers) keys.openHomeKeysForRecovery("admin").then(on, off);
        else keys.manageHomeKeys(on, off, { role: "admin" });
      }, who === "a recovery");
      const sheet = sheetOf(page);
      await sheet.waitFor();
      await sheet.getByLabel("Written down? Type the last word").fill((await sheet.locator("#keys-ready").innerText()).split("-").at(-1));
      Object.assign(home, { kek: "passphrase-argon2id", phrase: "seven maple lanterns", locked });
      home.refuse["POST /api/auth/home/wrap-keys"] = [422, "This Home has no plaintext recovery key to wrap"];
      await sheet.getByRole("button", { name: "Set passphrase", exact: true }).click();
      const dialog = page.locator("#home-keys");
      await dialog.getByRole("status").getByText("Another window has set the passphrase of this Home. That one counts, not this one.", { exact: true }).waitFor();
      const go = dialog.getByRole("button", { name: locked ? "Unlock Home" : "Open Home", exact: true });
      await go.waitFor();
      assert.deepEqual(await page.evaluate(() => [window.way, window.holds(), history.state?.second || ""]), ["waits", !locked, ""]);
      if (locked) await dialog.locator("#keys-phrase").fill("seven maple lanterns");
      await go.click();
      await page.waitForFunction(() => window.way !== "waits");
      assert.equal(await page.evaluate(() => window.way), "goes on");
      assert.equal(home.locked, false);
      assert.deepEqual(errors, []);
    });
  }

  await t.test("a second window of a Home that was just set up leads to its sign-in", async (t) => {
    const { home, page, address, context } = await openDoor(t, browser);
    const second = await context.newPage();
    second.setDefaultTimeout(10_000);
    await second.route("**/api/auth/passkey/status", (route) => route.fulfill({
      json: { registered: home.registered, setup_completed: home.registered, guest_registration_enabled: false },
    }));
    await second.goto(address);
    await nameField(second).waitFor();
    await begin(page);
    await sheetOf(page).waitFor();
    home.refuse["POST /api/auth/passkey/register/begin"] = [403, "guest passkey registration is disabled"];
    await begin(second);
    await second.getByText("Home is set up. Sign in with the passkey you made for it.", { exact: true }).first().waitFor();
    assert.equal(await nameField(second).isVisible(), false);
    assert.equal(await second.getByText("403").count(), 0);
  });

  await t.test("a Recovery Kit stays chosen while Home works with it", async (t) => {
    const { home, page } = await openDoor(t, browser, { kek: "passphrase-argon2id" });
    await page.clock.install();
    const kit = { schema: "elastos.full-recovery-bundle/v1", principal_id: "person:local:one", localhost_root: "localhost://Users/one/",
      people_identity: { profile_authority_bundle: {} } };
    const choose = () => page.locator("#home-recovery-file").setInputFiles({ name: "kit.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(kit)) });
    const status = page.locator("#home-unlock-status"), chosen = /^Kit selected: kit\.json\./;
    await page.locator("#home-enrollment-switch").click();
    await choose();
    await status.getByText(chosen).waitFor();
    // Nobody works with it: then it goes after ten minutes.
    await page.clock.runFor(10 * 60_000);
    await status.getByText("Recovery Kit selection expired. Choose the kit again.", { exact: true }).waitFor();
    await choose();
    await status.getByText(chosen).waitFor();
    const making = gate(home, "POST /api/auth/passkey/register/complete");
    await page.locator("#home-unlock-primary").click();
    await making.reached;
    await page.clock.runFor(11 * 60_000);
    assert.equal(await status.innerText(), "Creating passkey");
    making.open();
    await page.locator('body[data-home-status="ready"] #desktop').waitFor();
    assert.deepEqual(home.asked.at(-1), ["import", kit]);
  });
});
