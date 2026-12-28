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

  // The passphrase that is set is the one that somebody wrote down in the first window.
  for (const open of [true, false]) {
    await t.test(`a second window says that the passphrase is set, with Home ${open ? "open" : "locked"}`, async (t) => {
      const { home, page, address, context, errors } = await openDoor(t, browser);
      await begin(page);
      const first = await writtenDown(page);
      const second = await context.newPage();
      second.setDefaultTimeout(10_000);
      await second.goto(address);
      const other = await writtenDown(second);
      assert.notEqual(other.phrase, first.phrase);
      // The first window is a moment earlier. A second window that has looked before its press shows the lock instead.
      const press = gate(home, "POST /api/auth/home/wrap-keys");
      await other.save();
      await press.reached;
      Object.assign(home, { kek: "passphrase-argon2id", phrase: first.phrase, locked: !open });
      home.refuse["POST /api/auth/home/wrap-keys"] = [422, "This Home has no plaintext recovery key to wrap"];
      press.open();
      const dialog = second.locator("#home-keys");
      await dialog.getByRole("status").getByText("Another window has set the passphrase of this Home. That one counts, not this one.", { exact: true }).waitFor();
      assert.equal(await dialog.getByRole("button", { name: "Lock Home", exact: true }).count(), 0);
      const loaded = second.waitForEvent("domcontentloaded");
      if (open) {
        await dialog.getByRole("button", { name: "Open Home", exact: true }).press("Enter");
      } else {
        await dialog.locator("#keys-phrase").fill(first.phrase);
        await dialog.getByRole("button", { name: "Unlock Home", exact: true }).click();
      }
      await loaded;
      await second.frameLocator("#active-shell-frame").locator('body[data-home-status="ready"]').waitFor();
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
    await page.frameLocator("#active-shell-frame").locator('body[data-home-status="ready"]').waitFor();
    assert.deepEqual(home.asked.at(-1), ["import", kit]);
  });
});
