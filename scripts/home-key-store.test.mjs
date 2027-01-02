import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PHRASE = "a passphrase for Home", NEXT = "another passphrase for Home";
const LOCKED = "The Keychain of the Mac that runs this Home is locked. Unlock it there, or open Home with your passphrase.";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };
const phone = { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true };

// `home_key_slot/tests.rs` opens a copy of Home with the store of its computer,
// and with its passphrase where the store does not have the key.
test("SECURITY.md says which copies of a Home still need the passphrase", () => {
  const words = readFileSync(new URL("../SECURITY.md", import.meta.url), "utf8").replace(/\s+/g, " ");
  const copies = words.split("An owner can also let the key store of the computer")[1].split("Home asks the store only after")[0];
  assert.match(copies, /Any later copy of the Home folder, be it a backup or a moved folder, has the file without that key\./);
  assert.match(copies, /In the same account of this computer the key store opens the copy as it opens this Home, for as long as it keeps that key\./);
  assert.match(copies, /On another computer, or in another account, the copy needs the passphrase\./);
  // One rule for every copy: a backup has no other sentence of its own.
  assert.equal(copies.match(/backup/gi).length, 1);
  assert.doesNotMatch(words, /A copied disk, a backup or a moved Home folder/);
});

// The real Home page. `home` is what the Runtime would answer from, and `asked`
// lists each change in the order in which the page asked for it.
async function openPage(browser, home, device = {}) {
  const context = await browser.newContext(device);
  const page = await context.newPage();
  const asked = [], errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const session = { schema: "elastos.auth.session.refresh/v1", principal_id: "person:local:one", proof_binding_id: "proof:one",
    session_id: "auth:one", expires_at: Math.floor(Date.now() / 1000) + 3600, home_token: "fixture.home", system_token: "fixture.system" };
  home.phrase ??= PHRASE;
  const status = () => ({ locked: home.locked, kek_backend: home.kek_backend, legacy_plaintext_keys_present: false, later: false,
    ...(!home.locked && home.walletClosed ? { wallet_closed: home.walletClosed } : {}) });
  const store = () => ({ on: home.on === true, offered: home.offered !== false, name: "Keychain", place: "the Keychain of the Mac that runs this Home",
    signed_in: home.signedIn !== false, ...(home.problem ? { problem: home.problem } : {}), ...(home.left ? { left_behind: home.left } : {}) });
  const doors = {
    "/api/auth/home/lock-status": () => { home.statusAsked?.(); return status(); },
    "/api/auth/home/wrap-keys": () => { home.kek_backend = "passphrase-argon2id"; home.locked = true; return status(); },
    "/api/auth/home/unlock": body => {
      if (body.passphrase !== home.phrase) return [401, "Home unlock failed"];
      home.locked = false;
      return status();
    },
    "/api/auth/home/lock": () => { home.locked = true; return status(); },
    "/api/auth/home/change-passphrase": body => {
      if (body.passphrase !== undefined && body.passphrase !== home.phrase) return [401, "That is not the passphrase of this Home. Nothing was changed."];
      if (body.passphrase === undefined && body.step_up_token !== "confirmed") return [428, "Type your present passphrase, or confirm with your passkey."];
      home.phrase = body.new_passphrase;
      return status();
    },
    "/api/auth/home/key-store": () => store(),
    "/api/auth/home/key-store/turn-on": body => {
      if (body.passphrase !== home.phrase) return [401, "That is not the passphrase of this Home. Nothing was changed."];
      if (home.refuses) return [409, home.refuses];
      home.on = true;
      return store();
    },
    "/api/auth/home/key-store/turn-off": body => {
      if (body.passphrase !== home.phrase) return [401, "That is not the passphrase of this Home. Nothing was changed."];
      home.on = false;
      return store();
    },
    "/api/auth/home/key-store/unlock": () => {
      if (home.refuses) { home.problem = home.refuses; return [409, home.refuses]; }
      home.locked = false;
      return status();
    },
    "/api/auth/passkey-step-up/begin": body => {
      asked.push(["passkey", body.operation, body.request.schema, body.app_token]);
      return { schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "one", options: { publicKey: { challenge: "AAAA", allowCredentials: [], timeout: 1000 } } };
    },
    "/api/auth/passkey-step-up/complete": () => ({ schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: "confirmed" }),
    "/api/auth/passkey-step-up/cancel": () => ({}),
  };
  await page.addInitScript(refused => {
    const bytes = new Uint8Array([1]).buffer;
    navigator.credentials.get = async () => {
      if (refused) throw new DOMException("not now", "NotAllowedError");
      return { id: "AQ", rawId: bytes, type: "public-key", getClientExtensionResults: () => ({}),
        response: { authenticatorData: bytes, clientDataJSON: bytes, signature: bytes, userHandle: null } };
    };
  }, home.passkeyRefuses === true);
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    if (doors[pathname]) {
      const body = request.method() === "POST" ? request.postDataJSON() ?? {} : {};
      const change = pathname.replace("/api/auth/", "");
      if (request.method() === "POST" && pathname !== "/api/auth/home/key-store" && !pathname.includes("step-up")) {
        assert.equal(request.headers()["x-elastos-home-token"], "fixture.home");
        asked.push([change, ...Object.entries(body).map(([name, value]) => `${name}=${value}`)]);
      }
      if (pathname === "/api/auth/home/key-store" && home.storeFails) return route.fulfill({ status: 503, body: "" });
      const answer = doors[pathname](body);
      return Array.isArray(answer) ? route.fulfill({ status: answer[0], body: answer[1] }) : route.fulfill({ json: answer });
    }
    if (home.signedOut && pathname === "/api/auth/sessions/refresh") return route.fulfill({ status: 401, json: {} });
    if (pathname === "/api/auth/passkey/status") return route.fulfill({ json: { registered: true } });
    if (pathname === "/api/auth/sessions/refresh") return route.fulfill({ json: session });
    if (pathname === "/api/auth/passkeys") return route.fulfill({ json: { passkeys: [{ current: true, role: "admin" }] } });
    if (home.locked && !home.quiet && home.kek_backend !== "none" && pathname.startsWith("/api/apps/")) return route.fulfill({ status: 423, json: { code: "home_locked", error: "Unlock Home first." } });
    if (pathname === "/api/apps/home/summary") return route.fulfill({ json: { authority: { signed_in: true, proof_binding_id: "proof:one", principal_id: "person:local:one" }, targets: [] } });
    if (pathname.startsWith("/api/")) return route.fulfill({ json: {} });
    if (!pathname.startsWith("/apps/home/")) return route.fulfill({ contentType: "text/html", body: "<!doctype html>" });
    const path = pathname.slice("/apps/home/".length);
    assert.ok(!path.includes(".."));
    return route.fulfill({ contentType: types[path.split(".").pop()] || "application/octet-stream",
      body: readFileSync(new URL(`../capsules/home/browser/${path}`, import.meta.url)) });
  });
  await page.goto("https://home-keys.test/apps/home/index.html");
  const dialog = page.locator("#home-keys"), choice = page.locator("#home-key-choice"), sheet = page.locator("#home-passphrase");
  const named = box => name => box.getByRole("button", { name, exact: true });
  return { page, dialog, choice, asked, errors, button: named(dialog), option: named(choice), message: dialog.locator("p[role=status]"),
    sheet, sheetButton: named(sheet), told: sheet.locator("#pass-said"), typed: name => sheet.getByRole("textbox", { name, exact: true }),
    note: dialog.locator(".home-keys-more p"), said: choice.locator("p[role=status]"),
    // Home keys opens from the ElastOS menu, with the page's own passkey.
    keys: () => page.evaluate(async () => {
      const [keys, auth] = await Promise.all([import("/apps/home/home-keys.js"), import("/apps/home/shell-auth.js?v=home-sixth-1")]);
      const { changeHomePassphrase } = await import("/apps/home/home-passphrase-change.js");
      void keys.manageHomeKeys(() => {}, undefined, { changePassphrase: () => changeHomePassphrase(auth.requestPasskeyStepUp), signIn: () => { document.body.dataset.signIn = "asked"; } });
    }) };
}

const locked = { locked: true, kek_backend: "passphrase-argon2id" };
const open = { locked: false, kek_backend: "passphrase-argon2id" };

test("Home keys: the key store beside the passphrase", { timeout: 120_000 }, async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const fits = async (view, parts) => {
    for (const part of parts) {
      await part.scrollIntoViewIfNeeded();
      const box = await part.boundingBox();
      assert.ok(box && box.x >= 0 && box.x + box.width <= 390 && box.y >= 0 && box.y + box.height <= 844, JSON.stringify(box));
    }
  };
  try {
    await t.test("an owner who just signed in to a locked Home types nothing", async () => {
      const home = { ...locked, on: true }, view = await openPage(browser, home);
      await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
      // The sheet comes a moment after the page, so first the store opens Home.
      for (let looks = 0; home.locked && looks < 250; looks += 1) await view.page.waitForTimeout(20);
      await view.page.waitForFunction(() => !document.querySelector("#home-keys").open);
      assert.equal(home.locked, false);
      assert.deepEqual(view.asked, [["home/key-store/unlock"]]);
      assert.deepEqual(view.errors, []);
    });

    await t.test("a store that does not help says why, and the passphrase opens Home", async () => {
      const home = { ...locked, on: true, refuses: LOCKED }, view = await openPage(browser, home);
      await view.note.getByText(LOCKED).waitFor();
      await view.dialog.getByText("Home was restarted, so it asks once.").waitFor();
      await view.button("Open with the Keychain").waitFor();
      // A try by itself happens once, and never after the store said no.
      assert.deepEqual(view.asked, [["home/key-store/unlock"]]);
      await view.dialog.locator("input").first().fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Unlock Home").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.asked.at(-1), ["home/unlock", `passphrase=${PHRASE}`]);
      assert.deepEqual(view.errors, []);
    });

    await t.test("the owner unlocks the store and tries it again", async () => {
      const home = { ...locked, on: true, problem: LOCKED }, view = await openPage(browser, home);
      await view.note.getByText(LOCKED).waitFor();
      assert.deepEqual(view.asked, []);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Open with the Keychain").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("after Lock Home the store asks for a new sign-in", async () => {
      const home = { ...locked, on: true, signedIn: false }, view = await openPage(browser, home);
      const asksPasskey = view.page.waitForRequest("**/api/auth/passkey/authenticate/begin");
      await view.button("Sign in again to use the Keychain").click();
      await asksPasskey;
      // The question stands on the sign-in picture itself and waits there.
      assert.equal(await view.page.locator("#home-unlock #home-keys").isVisible(), true);
      assert.deepEqual(view.asked, []);
      assert.equal(home.locked, true);
      assert.deepEqual(view.errors, []);
    });

    await t.test("the same from the menu, where nobody waits for the sheet", async () => {
      // The page asks once by itself whether to open the sheet. Home is open then.
      const home = { ...open }, pageAsked = new Promise(resolve => { home.statusAsked = resolve; }), view = await openPage(browser, home);
      await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
      await pageAsked;
      // The page itself does not hear of the lock here, or it would show its own question.
      Object.assign(home, { locked: true, quiet: true, on: true, signedIn: false });
      await view.keys();
      await view.button("Sign in again to use the Keychain").click();
      await view.page.waitForFunction(() => document.body?.dataset.signIn === "asked");
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("setup and unlock can turn it on with the passphrase that was just typed", async () => {
      for (const device of [{}, phone]) for (const first of [{ locked: false, kek_backend: "none" }, locked]) {
        const home = { ...first }, view = await openPage(browser, home, device), setup = first.kek_backend === "none";
        const keep = view.dialog.getByLabel("Keep the key in the Keychain of the Mac that runs this Home too. Your passkey alone then opens Home, also from another device");
        await keep.waitFor();
        assert.equal(await keep.isChecked(), false);
        if (setup) await view.button("Write my own").click();
        const field = view.dialog.locator("input").first();
        await field.fill(PHRASE);
        await keep.check();
        const button = view.button(setup ? "Save the kit and open Home" : "Unlock Home");
        if (device === phone) await fits(view, [field, keep, button]);
        const reloaded = view.page.waitForEvent("domcontentloaded");
        await button.click();
        if (setup) await view.message.getByText("Do you have the file?").waitFor();
        if (setup) await view.button("Later").click();
        await reloaded;
        assert.deepEqual(view.asked.slice(setup ? 1 : 0, setup ? 3 : 2), [["home/unlock", `passphrase=${PHRASE}`], ["home/key-store/turn-on", `passphrase=${PHRASE}`]]);
        assert.equal(home.on, true);
        assert.deepEqual(view.errors, []);
      }
    });

    await t.test("Home is open even when the store did not take its key", async () => {
      const home = { ...locked, refuses: LOCKED, walletClosed: "Wallet did not answer." }, view = await openPage(browser, home);
      await view.dialog.getByLabel(/Keep the key/).check();
      await view.dialog.locator("input").first().fill(PHRASE);
      await view.button("Unlock Home").click();
      await view.message.getByText(`Home is open, but Wallet is closed. Wallet did not answer. Also, the Keychain does not have its key. ${LOCKED}`).waitFor();
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Continue").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });

    await t.test("an open Home turns it on and off again with the passphrase", async () => {
      const home = { ...open, left: "The Keychain of the Mac that runs this Home still has an entry called ElastOS Home key." }, view = await openPage(browser, home, phone);
      await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
      await view.keys();
      await fits(view, [view.button("Lock Home"), view.button("Use the Keychain"), view.button("Change passphrase")]);
      await view.button("Use the Keychain").tap();
      await view.choice.getByText("your passkey alone then opens Home, also from another device").waitFor();
      await fits(view, [view.choice.locator("input").first(), view.option("Turn on"), view.option("Back")]);
      assert.equal(await view.choice.locator("input:visible").count(), 1);
      await view.choice.getByLabel("Present passphrase").fill("not the passphrase");
      await view.option("Turn on").tap();
      await view.said.getByText("That is not the passphrase of this Home. Nothing was changed.").waitFor();
      assert.equal(await view.choice.getByLabel("Present passphrase").inputValue(), "");
      await view.choice.getByLabel("Present passphrase").fill(PHRASE);
      await view.option("Turn on").tap();
      await view.choice.getByRole("heading", { name: "The Keychain opens this Home" }).waitFor();
      assert.equal(await view.choice.locator("input:visible").count(), 0);
      await view.option("Done").tap();
      await view.button("Stop using the Keychain").tap();
      // Fifty letters of a keyboard that writes each in three parts are one passphrase, not one too long.
      home.phrase = "\uac01".normalize("NFD").repeat(50);
      assert.equal(home.phrase.length, 150);
      await view.choice.getByLabel("Present passphrase").fill(home.phrase);
      await view.option("Turn off").tap();
      await view.choice.getByText("still has an entry called ElastOS Home key").waitFor();
      assert.equal(home.on, false);
      await view.option("Done").tap();
      await view.button("Use the Keychain").waitFor();
      assert.deepEqual(view.errors, []);
    });

    await t.test("a new passphrase with the old one", async () => {
      const home = { ...open, offered: false }, view = await openPage(browser, home, phone);
      await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
      await view.keys();
      await view.button("Change passphrase").tap();
      const [present, next, repeat] = ["Passphrase you have now", "New passphrase", "New passphrase again"].map(view.typed);
      const go = view.sheetButton("Change the passphrase");
      await fits(view, [present, next, repeat, go, view.sheetButton("I forgot the passphrase"), view.sheetButton("Cancel")]);
      await present.fill(PHRASE);
      await next.fill("too short");
      await repeat.fill("too short");
      await go.tap();
      await view.told.getByText("12 to 128 letters").waitFor();
      await next.fill(NEXT);
      await repeat.fill(NEXT + "x");
      await go.tap();
      await view.told.getByText("The two new passphrases differ").waitFor();
      assert.deepEqual(view.asked, []);
      await repeat.fill(NEXT);
      await go.tap();
      await view.sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
      assert.equal(home.phrase, NEXT);
      assert.deepEqual(view.asked, [["passkey", "home.passphrase.change", undefined, "fixture.home"],
        ["home/change-passphrase", `passphrase=${PHRASE}`, `new_passphrase=${NEXT}`, "step_up_token=confirmed"]]);
      // There is no store here, so nothing offers one.
      await view.sheetButton("Done").tap();
      await view.button("Lock Home").waitFor();
      assert.equal(await view.dialog.getByRole("button", { name: /Keychain|key store/ }).count(), 0);
      assert.deepEqual(view.errors, []);
    });

    await t.test("a forgotten passphrase is replaced with the passkey", async () => {
      for (const passkeyRefuses of [true, false]) {
        const home = { ...open, passkeyRefuses }, view = await openPage(browser, home);
        await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
        await view.keys();
        await view.button("Change passphrase").click();
        await view.sheetButton("I forgot the passphrase").click();
        assert.equal(await view.typed("Passphrase you have now").isVisible(), false);
        for (const name of ["New passphrase", "New passphrase again"]) await view.typed(name).fill(NEXT);
        await view.sheetButton("Change the passphrase").click();
        const confirmed = ["passkey", "home.passphrase.replace", "elastos.home.passphrase.replace.intent/v1", "fixture.home"];
        if (passkeyRefuses) {
          await view.page.waitForFunction(() => !document.querySelector("#home-passphrase form > button").disabled);
          assert.match(await view.told.textContent(), /cancel|did not|not confirm/i);
          assert.deepEqual(view.asked, [confirmed]);
          assert.equal(home.phrase, PHRASE);
        } else {
          await view.sheet.getByRole("heading", { name: "Your new passphrase is set" }).waitFor();
          assert.deepEqual(view.asked, [confirmed, ["home/change-passphrase", `new_passphrase=${NEXT}`, "step_up_token=confirmed"]]);
          assert.equal(home.phrase, NEXT);
        }
        assert.deepEqual(view.errors, []);
      }
    });

    await t.test("without an answer about the store the sheet is the one from before", async () => {
      const home = { ...locked, on: true, storeFails: true }, view = await openPage(browser, home);
      await view.button("Unlock Home").waitFor();
      await view.page.waitForLoadState("networkidle");
      assert.equal(await view.dialog.getByRole("button", { name: /Keychain|key store|Change passphrase/ }).count(), 0);
      assert.equal(await view.dialog.locator("input:visible").count(), 1);
      await view.dialog.locator("input").first().fill(PHRASE);
      const reloaded = view.page.waitForEvent("domcontentloaded");
      await view.button("Unlock Home").click();
      await reloaded;
      assert.equal(home.locked, false);
      assert.deepEqual(view.errors, []);
    });
  } finally {
    await browser.close();
  }
});
