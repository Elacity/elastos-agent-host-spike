import assert from "node:assert/strict";
import test, { after, before, describe } from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { DESK, PHONE, PHRASE, RESTARTED, brightness, fits, gate, hasTheFile, openDoor } from "./lib/home-door-fixture.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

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

describe("Welcome home, instead of a black screen", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  for (const [size, options, kit] of [["computer", DESK, "Your Recovery Kit is saved"], ["phone", PHONE, "Your Recovery Kit is saved"]]) {
    test(`${size}: the same picture from the passphrase to the desktop`, CASE, async (t) => {
      const { home, page, desktop, errors } = await openDoor(t, browser, {}, options);
      const arrival = page.locator("#home-arrival");
      // The page that goes shows the picture before it goes.
      await page.evaluate(() => addEventListener("pagehide", () => {
        sessionStorage.setItem("test.last-seen", `${!document.querySelector("#home-arrival").hidden} ${document.querySelector("#home-arrival").innerText.replace(/\s+/g, " ")}`);
      }));
      // The page before renews its session for the kit, so the steps begin after the kit.
      let loaded;
      const [first, gates] = [Promise.withResolvers(), new Map()];
      // The next page asks the first two at once.
      home.afterKit = () => { loaded = page.waitForEvent("domcontentloaded"); loaded.catch(() => {}); for (const step of STEPS.slice(0, 2)) gates.set(step, gate(home, step)); first.resolve(); };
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

  test("the colours of the landscape stand in while its picture is on the way", CASE, async (t) => {
    const { home, page } = await openDoor(t, browser, { registered: true, session: "auth:1", signIns: 1, kek: "passphrase-argon2id", kit: true, name: "Maya" });
    const picture = gate(home, "GET /apps/home-gui/wallpaper.webp"), summary = gate(home, STEPS[1]);
    await page.reload({ waitUntil: "commit" });
    await summary.reached;
    await styled(page);
    assert.ok(await brightness(page) > 60);
    summary.open();
    picture.open();
  });

  test("a restarted Home greets its owner with the name it knows, and without a kit", CASE, async (t) => {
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

  test("what went wrong is not covered, and a lock is no welcome", CASE, async (t) => {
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

const LONG = "Home is not open yet. On a slow computer this can take a few minutes. Reload";
const opening = (page) => page.locator("#home-opening");
/** What the words say `seconds` after they began. They are drawn by the style, so the test moves their clock. */
const saysAfter = (page, seconds) => opening(page).evaluate((node, ms) => {
  const clocks = node.getAnimations({ subtree: true });
  for (const clock of clocks) { clock.pause(); clock.currentTime = ms; }
  return [...node.children].filter((words) => words.checkVisibility({ visibilityProperty: true })).map((words) => words.textContent).join("|");
}, seconds * 1000);

describe("Whoever waits for Home reads what for, and after a while finds a way on", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const HERE = { registered: true, session: "auth:1", signIns: 1, kek: "passphrase-argon2id", kit: true, name: "Maya" };

  for (const route of [...STEPS, "GET /apps/home-gui/shell-expose.js"]) test(`a visit waits for ${route}`, CASE, async (t) => {
    const { home, page, desktop, errors } = await openDoor(t, browser, HERE);
    await desktop.locator('body[data-home-status="ready"]').waitFor();
    await opening(page).waitFor({ state: "hidden" });
    const held = gate(home, route);
    await page.reload({ waitUntil: "commit" });
    await held.reached;
    await styled(page);
    assert.equal(await saysAfter(page, 1), "", "a quick start needs no words");
    assert.equal(await saysAfter(page, 3), "Opening Home…");
    assert.equal(await saysAfter(page, 21), LONG);
    await fits(page, opening(page).getByRole("link", { name: "Reload" }));
    // Nothing was given up: the answer still opens Home, and the words go.
    held.open();
    await desktop.locator('body[data-home-status="ready"]').waitFor();
    await opening(page).waitFor({ state: "hidden" });
    assert.deepEqual(errors, []);
  });

  test("Reload asks Home again", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, HERE);
    await desktop.locator('body[data-home-status="ready"]').waitFor();
    const held = gate(home, STEPS[1]);
    await page.reload({ waitUntil: "commit" });
    await held.reached;
    await styled(page);
    await saysAfter(page, 21);
    // Only this answer is lost. The next one comes.
    delete home.hold[STEPS[1]];
    await opening(page).getByRole("link", { name: "Reload" }).click();
    await desktop.locator('body[data-home-status="ready"]').waitFor();
    held.open();
  });

  test("the sign-in page before it knows who may sign in, on a phone too", CASE, async (t) => {
    const { home, page } = await openDoor(t, browser, { registered: true, kek: "passphrase-argon2id" }, PHONE);
    await page.locator("#home-unlock-person:enabled").waitFor();
    const held = gate(home, "GET /api/auth/passkey/status");
    await page.reload({ waitUntil: "commit" });
    await held.reached;
    await styled(page);
    assert.equal(await saysAfter(page, 3), "", "the page says itself that it looks");
    assert.equal(await saysAfter(page, 21), LONG);
    await fits(page, opening(page).getByRole("link", { name: "Reload" }));
    held.open();
    await page.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await opening(page).isVisible(), false, "whoever signs in is not told to wait");
  });

  test("after the passkey, and with a name on the picture", CASE, async (t) => {
    const { home, page, desktop } = await openDoor(t, browser, { ...HERE, session: "", locked: false });
    await page.locator("#home-unlock-person:enabled").waitFor();
    const signedIn = gate(home, STEPS[0]);
    await page.locator("#home-unlock-person").click();
    await signedIn.reached;
    assert.equal(await saysAfter(page, 3), "", "the sign-in picture says it itself");
    assert.equal(await saysAfter(page, 21), LONG);
    signedIn.open();
    await desktop.locator('body[data-home-status="ready"]').waitFor();
    await opening(page).waitFor({ state: "hidden" });
    const summary = gate(home, STEPS[1]);
    await page.evaluate(() => sessionStorage.setItem("elastos.home.arrival/v1", JSON.stringify({ name: "Maya", at: Date.now() })));
    await page.reload({ waitUntil: "commit" });
    await summary.reached;
    await styled(page);
    await page.locator("#home-arrival").getByText("Welcome home, Maya").waitFor();
    assert.equal(await saysAfter(page, 3), "", "the picture says it itself");
    assert.equal(await saysAfter(page, 21), LONG);
    summary.open();
    await opening(page).waitFor({ state: "hidden" });
  });

  test("a refusal has its own words", CASE, async (t) => {
    const { page } = await openDoor(t, browser, { ...HERE, refuse: { [STEPS[1]]: [500, "broken"] } });
    await page.getByRole("alert").getByRole("button", { name: "Reload" }).waitFor();
    assert.equal(await opening(page).isVisible(), false);
  });

  test("a view that Home draws itself ends the welcome with its first picture", CASE, async (t) => {
    const { page } = await openDoor(t, browser, { ...HERE, session: "" });
    await page.route("**/api/apps/home/summary", async (route) => {
      const answer = await route.fetch(), summary = await answer.json();
      summary.active_shell = { ...summary.active_shell, active: "home-cli", candidates: [...summary.active_shell.candidates,
        { name: "home-cli", title: "Terminal", description: "Terminal", role: "shell", trust_state: "trusted", launchable: true }] };
      await route.fulfill({ json: summary });
    });
    await page.route("**/api/apps/home/launch", (route) => route.fulfill({ json: { target: "home-cli", title: "Terminal",
      attach_kind: "component", launch_status: "launched", capsule_id: "one", expires_at: Math.floor(Date.now() / 1000) + 3600 } }));
    const drawn = Promise.withResolvers(), asked = Promise.withResolvers();
    let looks = 0;
    await page.route("**/api/apps/home/frame?app=one*", async (route) => {
      // The view starts and has nothing to show yet. The page asks twice at once.
      if ((looks += 1) <= 2) return route.fulfill({ json: { revision: 0, nodes: [] } });
      asked.resolve();
      await drawn.promise;
      await route.fulfill({ json: { revision: 1, nodes: [{ kind: "heading", level: 1, spans: [{ style: "plain", text: "Good evening" }] }] } });
    });
    await page.locator("#home-unlock-person:enabled").waitFor();
    await page.evaluate(() => homeArrival.begin({ name: "Maya" }));
    await page.locator("#home-unlock-person").click();
    await asked.promise;
    assert.equal(await page.locator("#home-arrival").isVisible(), true);
    assert.equal(await saysAfter(page, 21), LONG);
    drawn.resolve();
    await page.locator("#home-view-frame").getByRole("heading", { name: "Good evening" }).waitFor();
    await page.locator("#home-arrival").waitFor({ state: "hidden" });
    assert.equal(await opening(page).isVisible(), false);
  });
});
