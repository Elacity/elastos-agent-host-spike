import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PHRASE = "a passphrase for Home";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };

// The real Home page against the few routes it asks for keys. `home` is the
// state those routes answer from, and `asked` lists each key change.
async function openPage(browser, home, device = {}) {
  const context = await browser.newContext(device);
  const page = await context.newPage();
  const asked = [], errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const session = { schema: "elastos.auth.session.refresh/v1", principal_id: "person:local:one", proof_binding_id: "proof:one",
    session_id: "auth:one", expires_at: Math.floor(Date.now() / 1000) + 3600, home_token: "fixture.home", system_token: "fixture.system" };
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    const locked = home.kek_backend === "passphrase-argon2id" && home.locked;
    const status = () => ({ locked: home.locked, kek_backend: home.kek_backend, legacy_plaintext_keys_present: home.kek_backend === "legacy-plaintext", later: home.later === true, ...(!home.locked && home.walletClosed ? { wallet_closed: home.walletClosed } : {}), ...(home.locked && home.unfinished ? { lock_unfinished: home.unfinished } : {}), ...(home.locked && home.protectionStopped ? { protection_stopped: home.protectionStopped } : {}) });
    if (home.signedOut && pathname === "/api/auth/sessions/refresh") return route.fulfill({ status: 401, json: {} });
    if (home.signedOut && pathname === "/api/apps/home/summary") return route.fulfill({ json: { authority: { signed_in: false }, targets: [] } });
    if (pathname === "/api/auth/passkey/status") return route.fulfill({ json: { registered: true } });
    if (pathname.startsWith("/api/auth/owner-recovery/")) asked.push([pathname]);
    if (pathname === "/api/auth/sessions/refresh") return route.fulfill({ json: session });
    if (pathname === "/api/auth/passkeys") return route.fulfill({ json: { passkeys: [{ current: true, role: home.role }] } });
    if (pathname === "/api/auth/home/lock-status") {
      if (home.statusHeld) return;
      return route.fulfill(home.statusError ? { status: 503, body: home.statusError } : { json: status() });
    }
    if (pathname.startsWith("/api/auth/home/")) {
      const action = pathname.split("/").pop(), { passphrase, without_recovery_kit, recovery_kit_saved } = request.postDataJSON();
      assert.equal(request.headers()["x-elastos-home-token"], "fixture.home");
      asked.push([action, passphrase, ...(without_recovery_kit ? ["no kit"] : recovery_kit_saved ? ["kit"] : [])]);
      if (action === "later") { home.later = true; return route.fulfill({ json: status() }); }
      if (action === "wrap-keys" && home.kek_backend === "legacy-plaintext" && !without_recovery_kit && !(home.kit && recovery_kit_saved)) {
        return route.fulfill({ status: 428, body: home.kit ? "Check that these people have their Recovery Kit file: Alice, Bob. Lost for good." : "No current Recovery Kit was made for: Bob. Lost for good." });
      }
      if (action === "wrap-keys" && home.stuck) {
        Object.assign(home, { kek_backend: "passphrase-argon2id", locked: true });
        return route.fulfill({ status: 409, body: "The wallet did not answer." });
      }
      if (action !== "lock" && passphrase !== PHRASE) return route.fulfill({ status: 401, body: "Home unlock failed" });
      home.kek_backend = "passphrase-argon2id";
      home.locked = action !== "unlock";
      return route.fulfill({ json: status() });
    }
    if (locked && pathname.startsWith("/api/apps/")) return route.fulfill({ status: 423, json: { code: "home_locked", error: "Unlock Home first." } });
    if (pathname === "/api/apps/home/summary") return route.fulfill({ json: { authority: { signed_in: true, proof_binding_id: "proof:one", principal_id: "person:local:one" }, targets: [] } });
    if (pathname.startsWith("/api/")) return route.fulfill({ json: {} });
    if (!pathname.startsWith("/apps/home/")) return route.fulfill({ contentType: "text/html", body: "<!doctype html>" });
    const path = pathname.slice("/apps/home/".length);
    assert.ok(!path.includes(".."));
    return route.fulfill({ contentType: types[path.split(".").pop()] || "application/octet-stream",
      body: readFileSync(new URL(`../capsules/home/browser/${path}`, import.meta.url)) });
  });
  await page.goto("https://home-keys.test/apps/home/index.html");
  const dialog = page.locator("#home-keys");
  return { page, dialog, asked, errors, button: name => dialog.getByRole("button", { name, exact: true }), message: dialog.locator("p[role=status]") };
}

const fresh = { locked: false, kek_backend: "none", role: "admin" };

test("Home keys: setup, unlock and who is asked", { timeout: 60_000 }, async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  try {
    await t.test("setup ends with a passphrase typed twice and leaves Home open", async () => {
      const home = { ...fresh }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      // What it protects and what is lost with it come before the first letter.
      assert.match(await view.message.innerText(), /^It protects your private files and Wallet\. If you forget it and have no Recovery Kit, they are lost for good\. Save the kit next\. Choose 12 to 128 characters\./);
      const [first, second] = [view.dialog.locator("input").nth(0), view.dialog.locator("input").nth(1)];
      await first.fill(PHRASE);
      await second.fill(PHRASE + "x");
      await view.button("Set passphrase").click();
      await view.message.getByText("The two passphrases differ").waitFor();
      assert.deepEqual(view.asked, []);
      await second.fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Set passphrase").click();
      await reloaded;
      assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
      assert.equal(home.locked, false);
      await view.page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.errors, []);
    });

    // The page reads its summary once the app Runtime started, and at each piece of
    // news. Either can fall into the moment in which the new passphrase locks Home.
    for (const news of ["the app Runtime has started", "Home has news"]) {
      await t.test(`setup leaves Home open also when ${news} while it is locked for a moment`, async () => {
        const home = { ...fresh }, view = await openPage(browser, home), { page } = view;
        const hold = async path => {
          let open;
          const held = new Promise(resolve => { open = resolve; });
          await page.route(path, async route => { await held; await route.fallback(); });
          return open;
        };
        await view.button("Set passphrase").waitFor();
        await page.waitForLoadState("networkidle");
        const started = await hold("**/api/apps/home/runtime/ensure");
        await page.reload();
        await view.button("Set passphrase").waitFor();
        const finish = await hold("**/api/auth/home/unlock");
        let loads = 0;
        page.on("domcontentloaded", () => { loads += 1; });
        for (const index of [0, 1]) await view.dialog.locator("input").nth(index).fill(PHRASE);
        const unlock = page.waitForRequest("**/api/auth/home/unlock");
        await view.button("Set passphrase").click();
        await unlock;
        assert.equal(home.locked, true);
        const refused = page.waitForResponse(answer => answer.url().endsWith("/api/apps/home/summary") && answer.status() === 423);
        if (news === "Home has news") await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
        else started();
        await refused;
        await page.waitForTimeout(300);
        assert.equal(loads, 0, "the page stays until its own unlock is answered");
        const reloaded = page.waitForEvent("domcontentloaded");
        finish();
        await reloaded;
        started();
        await page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
        assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
        assert.equal(home.locked, false);
        assert.equal(await view.dialog.isVisible(), false);
        assert.deepEqual(view.errors, []);
      });
    }

    await t.test("an installed journey does not take a locked Home for an open one", async () => {
      const home = { ...fresh }, { page, button } = await openPage(browser, home);
      await button("Set passphrase").waitFor();
      // The page is lost before its unlock is answered, so Home stays locked.
      await page.route("**/api/auth/home/unlock", () => page.evaluate(() => { location.reload(); }));
      await assert.rejects(openInstalledHomeKeys(page, "Set passphrase", 5_000, PHRASE), { name: "TimeoutError" });
      assert.equal(home.locked, true);
      assert.deepEqual(await page.evaluate(() => [document.body.dataset.homeStatus, document.body.dataset.homeAuthority]), ["ready", "signed"]);
      assert.equal(await button("Unlock Home").isVisible(), true);
    });

    await t.test("an open page shows the locked Home after a change of the keys that failed", async () => {
      const home = { ...fresh, stuck: true }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      await view.page.waitForLoadState("networkidle");
      for (const index of [0, 1]) await view.dialog.locator("input").nth(index).fill(PHRASE);
      await view.button("Set passphrase").click();
      await view.message.getByText("The wallet did not answer").waitFor();
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      await reloaded;
      await view.button("Unlock Home").waitFor();
      assert.deepEqual(view.errors, []);
    });

    await t.test("a locked Home says that it will finish protecting files", async () => {
      const sentence = "Home was stopped while it protected some of your files. Unlock Home, and it finishes that first.";
      const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id", protectionStopped: sentence };
      const view = await openPage(browser, home);
      await view.message.getByText(sentence).waitFor();
      await view.message.getByText("Home is locked.").waitFor();
      assert.deepEqual(view.errors, []);
    });

    await t.test("a locked Home shows only the unlock prompt", async () => {
      const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, view = await openPage(browser, home);
      await view.button("Unlock Home").waitFor();
      assert.equal(await view.page.locator("#active-shell-frame").getAttribute("src"), null);
      assert.equal(await view.dialog.locator("input").nth(1).isVisible(), false);
      assert.match(await view.message.innerText(), /If the passphrase is lost, Home cannot reset it\. Move this Home's data folder aside, start a new Home and choose Recover account with your Recovery Kit\.$/);
      await view.dialog.locator("input").first().fill("not the passphrase");
      await view.button("Unlock Home").click();
      await view.message.getByText("Home unlock failed").waitFor();
      assert.equal(home.locked, true);
      assert.equal(await view.dialog.locator("input").first().inputValue(), "");
      await view.dialog.locator("input").first().fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Unlock Home").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("an open page asks for the passphrase after Home starts again, also when Home has no page at first", async () => {
      const home = { ...fresh, kek_backend: "passphrase-argon2id" }, view = await openPage(browser, home);
      const { page } = view;
      await page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
      await page.waitForLoadState("networkidle");
      // Home starts again and is locked. It refuses its page once and then stops for
      // a moment, as when an update goes back to the version before.
      const answers = ["refused", "stopped"], given = [];
      await page.route("**/apps/home/index.html", async route => {
        const answer = answers.shift() || "page";
        given.push(answer);
        if (answer === "refused") return route.fulfill({ status: 404, body: "" });
        if (answer === "stopped") return route.abort("connectionrefused");
        return route.fallback();
      });
      home.locked = true;
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      await view.button("Unlock Home").waitFor();
      assert.deepEqual(given.slice(0, 3), ["refused", "stopped", "page"]);
      assert.deepEqual(view.errors, []);
    });

    const updated = { ...fresh, kek_backend: "legacy-plaintext" };
    const typeTwice = async view => { for (const index of [0, 1]) await view.dialog.locator("input").nth(index).fill(PHRASE); };

    await t.test("an updated Home asks once, and Later keeps it as it is", async () => {
      const home = { ...updated }, view = await openPage(browser, home);
      await view.button("Later").waitFor();
      await view.message.getByText("Home works as before until you set one").waitFor();
      const saved = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/later"));
      await view.button("Later").click();
      assert.equal((await saved).status(), 200);
      await view.page.waitForFunction(() => !document.querySelector("#home-keys").open);
      await view.page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
      assert.deepEqual(view.asked, [["later", undefined]]);
      assert.equal(home.kek_backend, "legacy-plaintext");
      await view.page.reload();
      await view.page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
      await view.page.waitForLoadState("networkidle");
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("an updated Home with a saved kit sets the passphrase", async () => {
      const home = { ...updated, kit: true }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      await typeTwice(view);
      await view.button("Set passphrase").click();
      // Home made a kit, and only the owner knows whether the file was saved.
      await view.dialog.getByLabel("Everybody named here has their Recovery Kit file").check();
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Set passphrase").click();
      await reloaded;
      assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["wrap-keys", PHRASE, "kit"], ["unlock", PHRASE]]);
      assert.equal(home.locked, false);
    });

    await t.test("a lock that has not ended yet says what Home still does", async () => {
      const home = { ...fresh, stuck: true, unfinished: "Home keeps trying to stop it." }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      await typeTwice(view);
      await view.button("Set passphrase").click();
      await view.message.getByText("Home keeps trying to stop it.").waitFor();
      assert.deepEqual(view.errors, []);
    });

    await t.test("Home counts characters, and an unfinished change shows the next step", async () => {
      const home = { ...fresh, stuck: true }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      const inputs = [0, 1].map(index => view.dialog.locator("input").nth(index));
      for (const input of inputs) await input.fill("🌱".repeat(6));
      await view.button("Set passphrase").click();
      await view.message.getByText("Use 12 to 128 characters").waitFor();
      for (const input of inputs) await input.fill("🌱".repeat(128));
      await view.button("Set passphrase").click();
      await view.button("Unlock Home").waitFor();
      await view.message.getByText("The wallet did not answer").waitFor();
      assert.deepEqual(view.asked.map(row => row[0]), ["wrap-keys"]);
      assert.equal([...view.asked[0][1]].length, 128);
      assert.deepEqual(view.errors, []);
    });

    await t.test("without a saved kit the owner must say so first", async () => {
      const home = { ...updated }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      await typeTwice(view);
      await view.button("Set passphrase").click();
      const accept = view.dialog.getByLabel("I go on without a Recovery Kit for them");
      await accept.waitFor();
      await view.button("Set passphrase").click();
      assert.equal(home.kek_backend, "legacy-plaintext");
      await accept.check();
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Set passphrase").click();
      await reloaded;
      assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["wrap-keys", PHRASE, "no kit"], ["unlock", PHRASE]]);
      assert.deepEqual(view.errors, []);
    });

    await t.test("the owner unlocks from a phone", async () => {
      const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, view = await openPage(browser, home, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
      await view.button("Unlock Home").waitFor();
      for (const part of [view.dialog, view.dialog.locator("input").first(), view.button("Unlock Home"), view.button("Cancel")]) {
        const box = await part.boundingBox();
        assert.ok(box.x >= 0 && box.x + box.width <= 390 && box.y >= 0 && box.y + box.height <= 844, JSON.stringify(box));
      }
      await view.dialog.locator("input").first().fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Unlock Home").tap();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("Home says so when it opens without its wallet", async () => {
      const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id", walletClosed: "Wallet did not answer." }, view = await openPage(browser, home);
      await view.button("Unlock Home").waitFor();
      await view.dialog.locator("input").first().fill(PHRASE);
      await view.button("Unlock Home").click();
      await view.message.getByText("Home is open, but Wallet is closed. Wallet did not answer.").waitFor();
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Continue").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("Home's own sentence about a missing key file is shown", async () => {
      const missing = "This Home has a passphrase, but its key file recovery-archive.key.enc is missing.";
      const view = await openPage(browser, { ...fresh, locked: true, kek_backend: "passphrase-argon2id", statusError: missing });
      await view.message.getByText(missing).waitFor();
      assert.equal(await view.dialog.locator("input:visible").count(), 0);
    });

    await t.test("on a locked Home, Recover says first that it needs the passphrase too", async () => {
      for (const device of [{}, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }]) for (const locked of [true, false]) {
        const view = await openPage(browser, { ...fresh, signedOut: true, locked, kek_backend: "passphrase-argon2id" }, device);
        const checked = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock-status"), { timeout: 5_000 });
        await view.page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
        await view.page.getByLabel("Code from the terminal").waitFor();
        await checked;
        const note = view.page.getByText("This Home is locked. Recovery needs its Home passphrase too. If the passphrase is lost, stop here: move this Home's data folder aside, start a new Home and choose Recover account.", { exact: true });
        await note.waitFor({ state: locked ? "visible" : "hidden" });
        await view.page.locator("#home-recovery-locked").waitFor({ state: locked ? "visible" : "hidden" });
        const primary = view.page.locator("#home-unlock-primary");
        await primary.scrollIntoViewIfNeeded();
        assert.equal(await primary.isVisible(), true);
        if (process.env.SMOKE_SCREENSHOTS) await view.page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/recover-${device.isMobile ? "phone" : "desktop"}-${locked ? "locked" : "open"}.png` });
        assert.deepEqual(view.asked, [], "no passkey was started");
        assert.deepEqual(view.errors, []);
      }
    });

    await t.test("Recover warns about the passphrase until Home says that it is open", async () => {
      for (const unread of [{ statusError: "Home lock status is unavailable" }, { statusHeld: true }]) {
        const view = await openPage(browser, { ...fresh, signedOut: true, locked: true, kek_backend: "passphrase-argon2id", ...unread });
        const refused = unread.statusError && view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock-status"), { timeout: 5_000 });
        await view.page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
        // A held answer never comes. The page gets a moment to use a refusal.
        if (refused) await refused.then(() => view.page.waitForTimeout(200));
        const note = view.page.getByText("Home has not confirmed whether it is locked. If it is, recovery needs its Home passphrase too. If the passphrase is lost, stop here: move this Home's data folder aside, start a new Home and choose Recover account.", { exact: true });
        await note.waitFor({ timeout: 5_000 });
        assert.deepEqual(view.asked, [], "no passkey was started");
        assert.deepEqual(view.errors, []);
      }
    });

    await t.test("a guest is not asked for a Home passphrase", async () => {
      const view = await openPage(browser, { ...fresh, role: "guest" });
      await view.page.waitForFunction(() => document.body.dataset.homeStatus === "ready");
      await view.page.waitForLoadState("networkidle");
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.asked, []);
    });
  } finally {
    await browser.close();
  }
});
