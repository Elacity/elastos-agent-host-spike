import assert from "node:assert/strict";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, PHONE, PHRASE, RESTARTED, brightness, fits, gate, hasTheFile, openDoor } from "./lib/home-door-fixture.mjs";

// Between the passphrase and the open desktop the page loads again. The
// landscape stays, says the name, and no moment of it is black.
const STEPS = ["POST /api/auth/sessions/refresh", "GET /api/apps/home/summary", "POST /api/apps/home/launch",
  "GET /apps/home-gui/", "GET /apps/home-gui/style.css", "GET /apps/home-gui/home-gui-shell.js"];
// The page asks its first questions before its style has come. A browser draws nothing before that.
const styled = (page) => page.waitForFunction(() => document.readyState !== "loading"
  && [...document.querySelectorAll('link[rel="stylesheet"]')].every((link) => link.sheet));
const NOTE = () => sessionStorage.getItem("elastos.home.arrival/v1");

async function pressSave(page) {
  await page.getByRole("textbox", { name: "What should your friends call you?" }).fill("Maya");
  await page.keyboard.press("Enter");
  const sheet = page.getByRole("dialog", { name: "Keep your Home safe", exact: true });
  const phrase = await sheet.locator("#keys-ready").innerText();
  await sheet.getByLabel("Written down? Type the last word").fill(phrase.split("-").at(-1));
  await sheet.getByRole("button", { name: "Save the kit and open Home" }).click();
  await hasTheFile(page);
  return phrase;
}

test("Welcome home, instead of a black screen", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  for (const [size, options, kit] of [["computer", DESK, "Your Recovery Kit is in your downloads"], ["phone", PHONE, "Your Recovery Kit is saved"]]) {
    await t.test(`${size}: the same picture from the passphrase to the desktop`, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, {}, options);
      const arrival = page.locator("#home-arrival");
      // The page that goes shows the picture before it goes.
      await page.evaluate(() => addEventListener("pagehide", () => {
        sessionStorage.setItem("test.last-seen", `${!document.querySelector("#home-arrival").hidden} ${document.querySelector("#home-arrival").innerText.replace(/\s+/g, " ")}`);
      }));
      // The page before renews its session for the kit, so the steps begin after the kit.
      const loaded = page.waitForEvent("domcontentloaded");
      const [first, gates] = [Promise.withResolvers(), new Map()];
      // The next page asks the first two at once.
      home.afterKit = () => { for (const step of STEPS.slice(0, 2)) gates.set(step, gate(home, step)); first.resolve(); };
      const phrase = await pressSave(page);
      await first.promise;
      for (const [index, route] of STEPS.entries()) {
        const held = gates.get(route), next = STEPS[index + 1];
        await held.reached;
        await styled(page);
        if (!index) {
          await loaded;
          assert.equal(await page.evaluate(() => sessionStorage.getItem("test.last-seen")), `true M Welcome home, Maya ${kit}`);
        }
        assert.equal((await arrival.innerText()).replace(/\s+/g, " ").trim(), `M Welcome home, Maya ${kit}`, route);
        assert.ok(await brightness(page) > 60, `not black while Home waits for ${route}`);
        await fits(page, arrival.getByRole("heading"));
        // The desktop's page asks for its style and its script at the same time.
        for (const ahead of next === "GET /apps/home-gui/" ? STEPS.slice(index + 1) : next ? [next] : []) {
          if (!gates.has(ahead)) gates.set(ahead, gate(home, ahead));
        }
        held.open();
      }
      await desktop.locator('body[data-home-status="ready"]').waitFor();
      await arrival.waitFor({ state: "hidden" });
      assert.ok(await brightness(page) > 60);
      assert.equal(await page.evaluate(NOTE), null, "the note is read once");
      assert.equal(home.locked, false);
      assert.equal(await page.evaluate((secret) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(secret), phrase), false);
      // The next time the desktop simply opens.
      const later = gate(home, STEPS[0]);
      await page.reload({ waitUntil: "commit" });
      await later.reached;
      assert.equal(await arrival.isVisible(), false);
      assert.ok(await brightness(page) > 60, "the landscape stands there on every start");
      later.open();
      await desktop.locator('body[data-home-status="ready"]').waitFor();
      assert.deepEqual(errors, []);
    });
  }

  await t.test("the colours of the landscape stand in while its picture is on the way", async (t) => {
    const { home, page } = await openDoor(t, browser, { registered: true, session: "auth:1", signIns: 1, kek: "passphrase-argon2id", kit: true, name: "Maya" });
    const picture = gate(home, "GET /apps/home-gui/wallpaper.webp"), summary = gate(home, STEPS[1]);
    await page.reload({ waitUntil: "commit" });
    await summary.reached;
    await styled(page);
    assert.ok(await brightness(page) > 60);
    summary.open();
    picture.open();
  });

  await t.test("a restarted Home greets its owner with the name it knows, and without a kit", async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, { ...RESTARTED, session: "auth:1", signIns: 1 });
    const field = page.locator("#keys-phrase");
    await field.fill(PHRASE);
    const summary = gate(home, STEPS[1]);
    await field.press("Enter");
    await summary.reached;
    assert.equal(await page.locator("#home-arrival").isVisible(), true, "the picture does not wait for the name");
    summary.open();
    await page.locator("#home-arrival").getByText("Welcome home, Maya").waitFor();
    assert.equal(await page.locator("#home-arrival-kit").isVisible(), false);
    await desktop.locator('body[data-home-status="ready"]').waitFor();
  });

  await t.test("what went wrong is not covered, and a lock is no welcome", async (t) => {
    const { home, page } = await openDoor(t, browser, { ...RESTARTED, session: "auth:1", signIns: 1, refuse: { [STEPS[2]]: [500, "broken"] } });
    await page.locator("#keys-phrase").fill(PHRASE);
    await page.locator("#keys-phrase").press("Enter");
    await page.getByRole("alert").getByRole("button", { name: "Reload" }).waitFor();
    await page.locator("#home-arrival").waitFor({ state: "hidden" });
    assert.equal(home.locked, false);
    await page.evaluate(() => fetch("/api/auth/sessions/sign-out", { method: "POST" }));
    await page.reload();
    await page.locator("#home-unlock-person").waitFor();
    assert.equal(await page.locator("#home-arrival").isVisible(), false);
  });
});
