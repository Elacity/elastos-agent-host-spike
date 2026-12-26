import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, NEVER, PHONE, fits, hasTheFile, openDoor, words } from "./lib/home-door-fixture.mjs";

// The Recovery Kit is saved with the same button that sets the passphrase.
const PERSON = { principal_id: "person:local:one", localhost_root: "localhost://Users/one/" };
const EXPORT = "auth.full-recovery-bundle.export";

async function openSheet(page) {
  await page.getByRole("textbox", { name: "What should your friends call you?" }).fill("Maya");
  await page.keyboard.press("Enter");
  const sheet = page.getByRole("dialog", { name: "Keep your Home safe", exact: true });
  await sheet.waitFor();
  const phrase = await sheet.locator("#keys-ready").innerText();
  await sheet.getByLabel("Written down? Type the last word").fill(phrase.split("-").at(-1));
  return { sheet, phrase, button: sheet.getByRole("button", { name: "Save the kit and open Home", exact: true }) };
}

test("The Recovery Kit comes with the passphrase", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  for (const [size, options] of [["computer", DESK], ["phone", PHONE]]) {
    await t.test(`${size}: one button sets the passphrase, asks for the finger, and saves the kit`, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, {}, options);
      const { sheet, phrase, button } = await openSheet(page);
      const said = (await sheet.innerText()).replace(/\s+/g, " ");
      for (const sentence of ["Your Recovery Kit comes with it One file. It brings back your name, your people and your Wallet. Not your files.",
        "Nobody can reset this passphrase, not even us. Keep the kit away from your computer."]) assert.ok(said.includes(sentence), said);
      assert.doesNotMatch(await words(page), NEVER);
      for (const part of [sheet, button]) await fits(page, part);
      assert.equal(await page.evaluate(() => window.deviceAsked), 1, "the first page asked once");
      const saved = page.waitForEvent("download"), loaded = page.waitForEvent("domcontentloaded");
      let fingers = 0;
      await page.exposeFunction("finger", () => { fingers += 1; });
      await page.evaluate(() => { const get = navigator.credentials.get; navigator.credentials.get = (...args) => { window.finger(); return get(...args); }; });
      await button.click();
      const file = await saved;
      // A page never learns if the browser kept the file. The kit counts when the owner says so.
      await sheet.getByRole("button", { name: "Later", exact: true }).waitFor();
      assert.equal(home.kit, false);
      await hasTheFile(page);
      await loaded;
      await desktop.locator('body[data-home-status="ready"]').waitFor();
      assert.equal(fingers, 1, "the kit needs a finger of its own");
      assert.deepEqual(home.asked, [["register", { purpose: "create", public_name: "Maya" }], ["wrap-keys", phrase], ["unlock", phrase],
        ["finger", EXPORT, { ...PERSON, label: "Recovery Kit", download_password: null }],
        ["kit", { schema: "elastos.full-recovery-bundle.export.request/v1", ...PERSON, label: "Recovery Kit", step_up_token: "one-time" }],
        ["have", { schema: "elastos.full-recovery-bundle.saved.request/v1", bundle_id: "kit-one" }]]);
      // Nobody's name is in the name of the file, and in two years it still says what it is.
      assert.match(file.suggestedFilename(), /^Home Recovery Kit \d{1,2} [A-Z][a-z]+ 20\d\d\.json$/);
      assert.deepEqual(JSON.parse(await readFile(await file.path(), "utf8")), { schema: "elastos.full-recovery-bundle/v1", bundle_id: "kit-one", ...PERSON });
      assert.deepEqual(errors, []);
    });
  }

  await t.test("the kit can have a password of its own", async (t) => {
    const { home, page } = await openDoor(t, browser);
    const { sheet, phrase, button } = await openSheet(page);
    await sheet.getByRole("button", { name: "Give it a password" }).click();
    const password = sheet.getByRole("textbox", { name: "Password for the kit", exact: true });
    await password.and(page.locator(":focus")).waitFor();
    assert.equal(await password.getAttribute("type"), "text", "nobody types it blind");
    // Without a word in it the kit would open for everybody. So the sheet waits, or the owner goes back.
    await button.click();
    await sheet.getByRole("status").getByText("Type a password for the kit.").waitFor();
    assert.equal(home.asked.length, 1);
    await sheet.getByRole("button", { name: "Without a password" }).click();
    assert.equal(await password.isVisible(), false);
    await sheet.getByRole("button", { name: "Give it a password" }).click();
    await password.fill(" under the blue lamp ");
    const loaded = page.waitForEvent("domcontentloaded");
    await button.click();
    await hasTheFile(page);
    await loaded;
    const [finger, kit] = home.asked.slice(3);
    // The finger is for this password, and Home refuses another one.
    assert.equal(finger[2].download_password, "under the blue lamp");
    assert.equal(kit[1].download_password, "under the blue lamp");
    assert.equal(await page.evaluate((secrets) => secrets.some((secret) =>
      JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(secret)), [phrase, "blue lamp"]), false);
  });

  await t.test("a closed device window leaves the passphrase set, and the kit can be saved again or later", async (t) => {
    for (const later of [false, true]) {
      const { home, page, desktop } = await openDoor(t, browser);
      const { sheet, button } = await openSheet(page);
      await page.evaluate(() => { window.device = "closed"; });
      await button.click();
      await sheet.getByRole("status").getByText("Your passphrase is set. The kit is not saved yet.", { exact: true }).waitFor();
      assert.deepEqual([home.kek, home.locked, home.kit], ["passphrase-argon2id", false, false]);
      await page.evaluate(() => { window.device = ""; });
      const loaded = page.waitForEvent("domcontentloaded");
      if (later) await page.keyboard.press("Escape");
      else {
        await sheet.getByRole("button", { name: "Save the kit", exact: true }).click();
        await hasTheFile(page);
      }
      await loaded;
      await desktop.locator('body[data-home-status="ready"]').waitFor();
      assert.equal(home.kit, !later);
      assert.equal(home.asked.filter(([what]) => what === "wrap-keys").length, 1, "the passphrase is set once");
      assert.equal(await sheet.isVisible(), false);
    }
  });

  await t.test("a kit without its file does not count, and the desktop asks for it again", async (t) => {
    const { home, page, desktop } = await openDoor(t, browser);
    const { sheet, button } = await openSheet(page);
    await button.click();
    const loaded = page.waitForEvent("domcontentloaded");
    await sheet.getByRole("button", { name: "Later", exact: true }).click();
    await loaded;
    await desktop.getByRole("button", { name: "Just look around" }).click();
    await desktop.locator("#clock").click();
    await desktop.getByText("Save your Recovery Kit", { exact: true }).first().waitFor();
    assert.equal(home.kit, false);
    assert.equal(await page.locator("#home-arrival-kit").isVisible(), false, "nobody says that it is saved");
  });

  await t.test("Home that forgot the kit asks to save it again", async (t) => {
    const { home, page } = await openDoor(t, browser, { refuse: { "POST /api/auth/recovery/kit-saved": [409, "forgotten"] } });
    const { sheet, button } = await openSheet(page);
    await button.click();
    await hasTheFile(page);
    await sheet.getByRole("status").getByText("Home does not know this Recovery Kit file any more. Save the kit again.").waitFor();
    home.refuse = {};
    const loaded = page.waitForEvent("domcontentloaded");
    await sheet.getByRole("button", { name: "Save the kit", exact: true }).click();
    await hasTheFile(page);
    await loaded;
    assert.equal(home.kit, true);
  });

  for (const registered of [false, true]) {
    await t.test(`a kit brings the account back ${registered ? "with the code from the terminal" : "to a new Home"}, after one more finger`, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, { registered, kek: "passphrase-argon2id" });
      const kit = { schema: "elastos.full-recovery-bundle/v1", ...PERSON, people_identity: { profile_authority_bundle: {} } };
      if (registered) {
        await page.locator("#home-recover-owner").click();
        await page.locator("#home-owner-recovery-code").fill("code");
      } else await page.locator("#home-enrollment-switch").click();
      await page.locator("#home-recovery-file").setInputFiles({ name: "kit.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(kit)) });
      await page.locator("#home-unlock-status").getByText(/^Kit selected: kit\.json\./).waitFor();
      await page.locator("#home-unlock-primary").click();
      await desktop.locator('body[data-home-status="ready"]').waitFor();
      assert.equal(await page.evaluate(() => window.deviceAsked), 2, "one finger for the new passkey, one for the kit");
      assert.deepEqual(home.asked.map(([what, operation]) => what === "finger" ? operation : what), ["register", "auth.full-recovery-bundle.import", "import"]);
      assert.deepEqual(home.asked.at(-1)[1], kit);
      assert.deepEqual(errors, []);
    });
  }

  await t.test("while Home does not answer, no kit is taken and nothing is used up", async (t) => {
    const { home, page } = await openDoor(t, browser, { registered: true, kek: "passphrase-argon2id" });
    await page.route("**/apps/home/home-recovery-kit.js", (route) => route.abort());
    await page.locator("#home-recover-owner").click();
    await page.locator("#home-owner-recovery-code").fill("code");
    await page.locator("#home-recovery-file").setInputFiles({ name: "kit.json", mimeType: "application/json", buffer: Buffer.from("{}") });
    await page.locator("#home-unlock-status").getByText("Home did not respond. Reload this page, then choose your kit again.", { exact: true }).waitFor();
    assert.equal(await page.locator("#home-unlock-primary").innerText(), "Choose Recovery Kit");
    assert.equal(await page.locator("#home-owner-recovery-code").inputValue(), "code");
    assert.deepEqual(home.asked, []);
  });

  await t.test("a kit that Home could not make is made at the next press", async (t) => {
    const { home, page } = await openDoor(t, browser);
    const { sheet, button } = await openSheet(page);
    let down = true;
    await page.route("**/apps/home/home-recovery-kit.js*", (route) => down ? route.abort() : route.fallback());
    await button.click();
    await sheet.getByRole("status").getByText("Your passphrase is set. The kit is not saved yet.", { exact: true }).waitFor();
    down = false;
    const loaded = page.waitForEvent("domcontentloaded");
    await sheet.getByRole("button", { name: "Save the kit", exact: true }).click();
    await hasTheFile(page);
    await loaded;
    assert.equal(home.kit, true);
  });

  await t.test("a kit without the Wallet is not made", async (t) => {
    const { home, page } = await openDoor(t, browser, { walletClosed: "Wallet did not answer." });
    const { sheet, button } = await openSheet(page);
    await button.click();
    await sheet.getByRole("status").getByText("Home is open, but Wallet is closed. Wallet did not answer.").waitFor();
    const loaded = page.waitForEvent("domcontentloaded");
    await sheet.getByRole("button", { name: "Continue" }).click();
    await loaded;
    assert.equal(home.kit, false);
  });
});
