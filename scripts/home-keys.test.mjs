import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PHRASE = "a passphrase for Home";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };

// The real Home page against the few routes it asks for keys. `home` is the
// state those routes answer from, and `asked` lists each key change.
async function openPage(browser, home) {
  const context = await browser.newContext({ serviceWorkers: "block" });
  const page = await context.newPage();
  const asked = [], errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const session = { schema: "elastos.auth.session.refresh/v1", principal_id: "person:local:one", proof_binding_id: "proof:one",
    session_id: "auth:one", expires_at: Math.floor(Date.now() / 1000) + 3600, home_token: "fixture.home", system_token: "fixture.system" };
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    const locked = home.kek_backend === "passphrase-argon2id" && home.locked;
    if (pathname === "/api/auth/sessions/refresh") return route.fulfill({ json: session });
    if (pathname === "/api/auth/passkeys") return route.fulfill({ json: { passkeys: [{ current: true, role: home.role }] } });
    if (pathname === "/api/auth/home/lock-status") return route.fulfill({ json: { locked: home.locked, kek_backend: home.kek_backend, legacy_plaintext_keys_present: false } });
    if (pathname.startsWith("/api/auth/home/")) {
      const action = pathname.split("/").pop(), { passphrase } = request.postDataJSON();
      assert.equal(request.headers()["x-elastos-home-token"], "fixture.home");
      asked.push([action, passphrase]);
      if (action !== "lock" && passphrase !== PHRASE) return route.fulfill({ status: 401, body: "Home unlock failed" });
      home.kek_backend = "passphrase-argon2id";
      home.locked = action !== "unlock";
      return route.fulfill({ json: { locked: home.locked, kek_backend: home.kek_backend, legacy_plaintext_keys_present: false } });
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

    await t.test("a locked Home shows only the unlock prompt", async () => {
      const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, view = await openPage(browser, home);
      await view.button("Unlock Home").waitFor();
      assert.equal(await view.page.locator("#active-shell-frame").getAttribute("src"), null);
      assert.equal(await view.dialog.locator("input").nth(1).isVisible(), false);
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

    await t.test("an updated Home says its files are waiting for the passphrase", async () => {
      const home = { ...fresh, locked: true, kek_backend: "legacy-plaintext" }, view = await openPage(browser, home);
      await view.button("Set passphrase").waitFor();
      await view.message.getByText("private files and Wallet are here and stay closed until you set a passphrase").waitFor();
      for (const index of [0, 1]) await view.dialog.locator("input").nth(index).fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Set passphrase").click();
      await reloaded;
      assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
      assert.equal(home.locked, false);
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
