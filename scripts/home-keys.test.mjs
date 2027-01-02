import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { after, before, describe } from "node:test";
import { openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { spoken } from "./words.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 60_000 };
const PHRASE = "a passphrase for Home";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };

// The real Home page against the few routes it asks for keys. `home` is the
// state those routes answer from, and `asked` lists each key change. The page
// ends with `t`, its step: left open, each goes on working beside all later ones.
async function openPage(t, browser, home, device = {}) {
  const context = await browser.newContext(device);
  t.after(() => context.close());
  if (home.clock) await context.clock.install();
  const page = await context.newPage();
  const asked = [], errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const session = { schema: "elastos.auth.session.refresh/v1", principal_id: "person:local:one", proof_binding_id: "proof:one",
    session_id: "auth:one", expires_at: Math.floor(Date.now() / 1000) + 3600, home_token: "fixture.home", system_token: "fixture.system" };
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    const locked = ["passphrase-argon2id", "unsupported"].includes(home.kek_backend) && home.locked;
    const status = () => ({ locked: home.locked, kek_backend: home.kek_backend, legacy_plaintext_keys_present: home.kek_backend === "legacy-plaintext", later: home.later === true, ...(!home.locked && home.walletClosed ? { wallet_closed: home.walletClosed } : {}), ...(home.locked && home.unfinished ? { lock_unfinished: home.unfinished } : {}), ...(home.locked && home.protectionStopped ? { protection_stopped: home.protectionStopped } : {}) });
    if (home.signedOut && pathname === "/api/auth/sessions/refresh") return route.fulfill({ status: 401, json: {} });
    if (home.signedOut && pathname === "/api/apps/home/summary") return route.fulfill({ json: { authority: { signed_in: false }, targets: [] } });
    if (pathname === "/api/auth/passkey/status") return route.fulfill({ json: { registered: true, guest_registration_enabled: home.guests === true } });
    if (pathname.startsWith("/api/auth/owner-recovery/")) asked.push([pathname]);
    if (pathname === "/api/auth/sessions/refresh") return route.fulfill({ json: { ...session, role: home.role } });
    if (pathname === "/api/auth/passkeys") return route.fulfill({ json: { passkeys: [{ current: true, role: home.role }] } });
    if (pathname === "/api/auth/passkey/status") return route.fulfill({ json: { registered: true } });
    if (pathname === "/api/auth/home/lock-status") {
      if (home.statusHeld) return;
      return route.fulfill(home.statusError ? { status: 503, body: home.statusError } : { json: status() });
    }
    // This computer has no key store. home-key-store.test.mjs has the ones that do.
    if (pathname === "/api/auth/home/key-store") return route.fulfill({ status: 404, body: "" });
    if (pathname.startsWith("/api/auth/home/")) {
      const action = pathname.split("/").pop(), { passphrase, without_recovery_kit, recovery_kit_saved } = request.postDataJSON();
      assert.equal(request.headers()["x-elastos-home-token"], "fixture.home");
      asked.push([action, passphrase, ...(without_recovery_kit ? ["no kit"] : recovery_kit_saved ? ["kit"] : [])]);
      if (action === "later") { home.later = true; return route.fulfill({ json: status() }); }
      if (action === "wrap-keys" && home.kek_backend === "legacy-plaintext" && !without_recovery_kit && !(home.kit && recovery_kit_saved)) {
        return route.fulfill({ status: 428, body: home.kit ? "Check that these people have their Recovery Kit file: Alice, Bob. Lost for good." : "No current Recovery Kit is saved for: Bob. Lost for good." });
      }
      if (action === "wrap-keys" && home.stuck) {
        Object.assign(home, { kek_backend: "passphrase-argon2id", locked: true });
        return route.fulfill({ status: 409, body: "The wallet did not answer." });
      }
      if (home.unlockHeld) await home.unlockHeld;
      if (home.spoiled) {
        home.kek_backend = "unsupported";
        return route.fulfill({ status: 503, body: "Home could not check its keys." });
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

// Home answers only on its own computer, and nothing starts it after a power cut.
async function saysHowHomeOpensAgain(view) {
  const text = await view.dialog.innerText();
  assert.match(text, /After a restart or power cut, start Home on its computer and unlock it\./);
  assert.doesNotMatch(text, /another device/);
}

// Both systems hide this folder, and a locked Home opens no page that shows it.
// The page names the usual place; `elastos security unlock` prints the real one.
test("whoever is told to rename the data folder reads where it is", () => {
  const read = path => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
  const [, mac, linux] = read("docs/INSTALL.md").match(/^\| Data directory \| `([^`]+)` \| `([^`]+)`/m);
  const silent = ["capsules/home/browser/index.html", "capsules/home/browser/shell-auth.js",
    "elastos/crates/elastos-server/src/api/home_lock_gateway.rs", "elastos/crates/elastos-server/src/security_cmd.rs",
    "elastos/crates/elastos-server/src/gateway_cmd.rs"].filter(path => {
    const told = read(path).split("give its data folder ").slice(1);
    return !told.length || !told.every(rest => rest.startsWith(`(usually ${mac} on a Mac, ${linux} on Linux) and the program `));
  });
  assert.deepEqual(silent, []);
});

// Home offers a passphrase. These owners write their own.
/** Hears these words of the question once they are on the screen. The page can look at Home by
    itself at any moment, and then they stand only until it loads again. `looks` makes it look then. */
async function hears(view, words, looks = false) {
  const said = view.page.waitForEvent("console", line => line.text().includes(words));
  said.catch(() => {});
  await view.page.evaluate(([words, looks]) => {
    const line = document.querySelector("#home-keys p[role=status]");
    new MutationObserver(() => {
      if (!line.checkVisibility() || !line.textContent.includes(words)) return;
      console.info(line.textContent);
      if (looks) document.dispatchEvent(new Event("visibilitychange"));
    }).observe(line, { childList: true, characterData: true, subtree: true });
  }, [words, looks]);
  return () => said;
}

async function ownWords(view) {
  await view.button("Write my own").click();
  return view.dialog.getByRole("textbox", { name: "Home passphrase", exact: true });
}

// Each step has its own Home and its own page, so they need not wait for each other.
describe("Home keys: setup, unlock and who is asked", { concurrency: 4 }, () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  test("setup ends with one passphrase that the owner sees, and leaves Home open", CASE, async (t) => {
    const home = { ...fresh }, view = await openPage(t, browser, home);
    await view.button("Save the kit and open Home").waitFor();
    // What it opens and that nobody can reset it come before the first letter.
    const said = await view.dialog.innerText();
    for (const words of ["Keep your Home safe", "This passphrase opens your files and your Wallet.",
      "Home made this strong one for you. Write it down now.", "Nobody can reset this passphrase, not even us."]) assert.ok(said.includes(words), words);
    await saysHowHomeOpensAgain(view);
    const first = await ownWords(view), second = view.dialog.getByLabel("Type it again");
    await first.fill(PHRASE);
    assert.equal(await first.getAttribute("type"), "text");
    assert.equal(await second.isVisible(), false);
    // Whoever hides it types blind, and then types it twice.
    await view.dialog.getByRole("button", { name: "Show the passphrase", pressed: true }).click();
    assert.equal(await first.getAttribute("type"), "password");
    await second.fill(PHRASE + "x");
    await view.button("Save the kit and open Home").click();
    await view.message.getByText("The two passphrases differ").waitFor();
    assert.deepEqual(view.asked, []);
    await second.fill(PHRASE);
    // A press that fails first is the one to report. No wait in this file ends its case by itself before that.
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Save the kit and open Home").click();
    // This fixture has no passkey, so the kit waits.
    await view.message.getByText("Your passphrase is set. The kit is not saved yet.").waitFor();
    await view.button("Later").click();
    await reloaded;
    assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
    assert.equal(home.locked, false);
    await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    assert.equal(await view.dialog.isVisible(), false);
    assert.deepEqual(view.errors, []);
  });

  // The page reads its summary once the app Runtime started, and at each piece of
  // news. Either can fall into the moment in which the new passphrase locks Home.
  for (const news of ["the app Runtime has started", "Home has news"]) {
    test(`setup leaves Home open also when ${news} while it is locked for a moment`, CASE, async (t) => {
      const home = { ...fresh }, view = await openPage(t, browser, home), { page } = view;
      const hold = async path => {
        let open;
        const held = new Promise(resolve => { open = resolve; });
        await page.route(path, async route => { await held; await route.fallback(); });
        return open;
      };
      await view.button("Save the kit and open Home").waitFor();
      await page.waitForLoadState("networkidle");
      const started = await hold("**/api/apps/home/runtime/ensure");
      await page.reload();
      await view.button("Save the kit and open Home").waitFor();
      const finish = await hold("**/api/auth/home/unlock");
      let loads = 0;
      page.on("domcontentloaded", () => { loads += 1; });
      await (await ownWords(view)).fill(PHRASE);
      const unlock = page.waitForRequest("**/api/auth/home/unlock");
      unlock.catch(() => {});
      await view.button("Save the kit and open Home").click();
      await unlock;
      assert.equal(home.locked, true);
      const refused = page.waitForResponse(answer => answer.url().endsWith("/api/apps/home/summary") && answer.status() === 423);
      refused.catch(() => {});
      if (news === "Home has news") await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      else started();
      await refused;
      await page.waitForTimeout(300);
      assert.equal(loads, 0, "the page stays until its own unlock is answered");
      const reloaded = page.waitForEvent("domcontentloaded");
      reloaded.catch(() => {});
      finish();
      // This fixture has no passkey, so the kit waits.
      await view.message.getByText("Your passphrase is set. The kit is not saved yet.").waitFor();
      await view.button("Later").click();
      await reloaded;
      started();
      await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
      assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["unlock", PHRASE]]);
      assert.equal(home.locked, false);
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.errors, []);
    });
  }

  test("news from the moment in which Home was locked takes no question away when it is read late", CASE, async (t) => {
    const home = { ...fresh }, view = await openPage(t, browser, home), { page } = view;
    await view.button("Save the kit and open Home").waitFor();
    await page.waitForLoadState("networkidle");
    let tell, open, ask, loads = 0;
    const late = new Promise(resolve => { tell = resolve; }), held = new Promise(resolve => { open = resolve; }),
      asked = new Promise(resolve => { ask = resolve; });
    await page.route("**/api/apps/home/summary", async route => {
      if (!home.locked) return route.fallback();
      ask();
      await late;
      await route.fulfill({ status: 423, json: { code: "home_locked", error: "Unlock Home first." } });
    });
    await page.route("**/api/auth/home/unlock", async route => { await held; await route.fallback(); });
    await (await ownWords(view)).fill(PHRASE);
    const unlock = page.waitForRequest("**/api/auth/home/unlock");
    unlock.catch(() => {});
    await view.button("Save the kit and open Home").click();
    await unlock;
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await asked;
    open();
    const question = view.message.getByText("Your passphrase is set. The kit is not saved yet.");
    await question.waitFor();
    page.on("domcontentloaded", () => { loads += 1; });
    const refused = page.waitForResponse(answer => answer.url().endsWith("/api/apps/home/summary") && answer.status() === 423);
    refused.catch(() => {});
    tell();
    await refused;
    await page.waitForTimeout(300);
    assert.equal(loads, 0, "the page stays until the person has answered");
    assert.equal(await question.isVisible(), true);
    const reloaded = page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Later").click();
    await reloaded;
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    assert.deepEqual(view.errors, []);
  });

  test("an installed journey does not take a locked Home for an open one", CASE, async (t) => {
    const home = { ...fresh }, { page, button } = await openPage(t, browser, home);
    await button("Save the kit and open Home").waitFor();
    // The page is lost before its unlock is answered, so Home stays locked.
    await page.route("**/api/auth/home/unlock", () => page.evaluate(() => { location.reload(); }));
    await assert.rejects(openInstalledHomeKeys(page, "Set passphrase", 5_000, PHRASE), { name: "TimeoutError" });
    // The five seconds can be over before the page stands there again.
    await button("Unlock Home").waitFor();
    assert.equal(home.locked, true);
    assert.deepEqual(await page.evaluate(() => [document.body.dataset.homeStatus, document.body.dataset.homeAuthority]), ["ready", "signed"]);
  });

  test("an open page shows the locked Home after a change of the keys that failed", CASE, async (t) => {
    const home = { ...fresh, stuck: true }, view = await openPage(t, browser, home);
    await view.button("Save the kit and open Home").waitFor();
    await view.page.waitForLoadState("networkidle");
    await (await ownWords(view)).fill(PHRASE);
    const said = await hears(view, "The wallet did not answer", true);
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Save the kit and open Home").click();
    await said();
    await reloaded;
    await view.button("Unlock Home").waitFor();
    assert.deepEqual(view.errors, []);
  });

  test("an installed journey unlocks a Home that was locked behind its open page, and loads nothing itself", CASE, async (t) => {
    const home = { ...fresh, kek_backend: "passphrase-argon2id" }, view = await openPage(t, browser, home), { page } = view;
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed");
    await page.waitForLoadState("networkidle");
    // Until Home has said who may sign in, a card with a "Sign in" that nobody can press stands there.
    let answer;
    const held = new Promise(done => { answer = done; });
    const asking = page.waitForRequest("**/api/auth/passkey/status");
    asking.catch(() => {});
    await page.route("**/api/auth/passkey/status", async route => { await held; await route.fallback(); });
    let loads = 0;
    page.on("domcontentloaded", () => { loads += 1; });
    home.locked = true;
    const opened = openInstalledHomeKeys(page, "Unlock Home", 20_000, PHRASE);
    opened.catch(() => {});
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    const signIn = page.locator("#home-unlock-primary");
    await signIn.waitFor({ state: "visible" });
    assert.equal(await signIn.isEnabled(), false);
    assert.equal(await view.button("Unlock Home").isVisible(), false);
    await asking;
    answer();
    await opened;
    assert.deepEqual([home.locked, view.asked, loads], [false, [["unlock", PHRASE]], 2], "one load shows the question and one opens Home");
    assert.equal(await signIn.isVisible(), false);
    assert.deepEqual(view.errors, []);
  });

  test("a locked Home says that it will finish protecting files", CASE, async (t) => {
    const sentence = "Home was stopped while it protected some of your files. Unlock Home, and it finishes that first.";
    const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id", protectionStopped: sentence };
    const view = await openPage(t, browser, home);
    await view.message.getByText(sentence).waitFor();
    await view.dialog.getByText("Home was restarted, so it asks once.").waitFor();
    assert.deepEqual(view.errors, []);
  });

  test("a locked Home shows only the unlock prompt", CASE, async (t) => {
    const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, view = await openPage(t, browser, home);
    await view.button("Unlock Home").waitFor();
    assert.equal(await view.page.locator("#home-desktop > *").count(), 0, "a desktop stands on a locked Home");
    assert.equal(await view.dialog.getByLabel("Type it again").isVisible(), false);
    // What to do about a lost passphrase is behind its own line.
    const lost = view.dialog.getByText("Nobody can reset it, not even us. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home” with your Recovery Kit.");
    assert.equal(await lost.isVisible(), false);
    await view.button("Forgot the passphrase?").click();
    await lost.waitFor();
    await view.dialog.locator("input").first().fill("not the passphrase");
    await view.button("Unlock Home").click();
    await view.message.getByText("That is not your passphrase.").waitFor();
    assert.equal(home.locked, true);
    assert.equal(await view.dialog.locator("input").first().inputValue(), "not the passphrase", "one letter can be corrected");
    await view.dialog.locator("input").first().fill(PHRASE);
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Unlock Home").click();
    await reloaded;
    assert.equal(home.locked, false);
    assert.deepEqual(view.errors, []);
  });

  // A key file that Home cannot read. There is nothing to type or to press then.
  test("Home keys that are unavailable leave no button without words, and none that does nothing", CASE, async (t) => {
    const left = view => view.dialog.evaluate(dialog => [...dialog.querySelectorAll("button, input")]
      .filter(part => part.checkVisibility()).map(part => part.textContent.trim() || `no words: ${part.id || part.localName}`));
    const view = await openPage(t, browser, { ...fresh, locked: true, kek_backend: "unsupported" });
    await view.message.getByText("Home keys are unavailable.").waitFor();
    assert.deepEqual(await left(view), ["Cancel"]);
    assert.deepEqual(view.errors, []);
    // Home could read the file when it asked, and cannot any more when the owner answers. That is on the sign-in picture.
    const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, later = await openPage(t, browser, home);
    await later.dialog.locator("input").first().fill(PHRASE);
    home.spoiled = true;
    await later.button("Unlock Home").click();
    await later.message.getByText("Home could not check its keys.").waitFor();
    assert.deepEqual(await left(later), []);
    if (process.env.SMOKE_SCREENSHOTS) await later.page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/keys-unavailable.png` });
    assert.deepEqual(later.errors, []);
  });

  test("an open page asks for the passphrase after Home starts again, also when Home has no page at first", CASE, async (t) => {
    const home = { ...fresh, kek_backend: "passphrase-argon2id" }, view = await openPage(t, browser, home);
    const { page } = view;
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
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
  const typeIt = async view => (await ownWords(view)).fill(PHRASE);

  test("an updated Home asks once, and Later keeps it as it is", CASE, async (t) => {
    const home = { ...updated }, view = await openPage(t, browser, home);
    await view.button("Later").waitFor();
    await view.message.getByText("Home works as before until you set one").waitFor();
    await saysHowHomeOpensAgain(view);
    const saved = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/later"));
    saved.catch(() => {});
    await view.button("Later").click();
    assert.equal((await saved).status(), 200);
    await view.page.waitForFunction(() => !document.querySelector("#home-keys").open);
    await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    assert.deepEqual(view.asked, [["later", undefined]]);
    assert.equal(home.kek_backend, "legacy-plaintext");
    await view.page.reload();
    await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    await view.page.waitForLoadState("networkidle");
    assert.equal(await view.dialog.isVisible(), false);
    assert.deepEqual(view.errors, []);
  });

  test("an updated Home with a saved kit sets the passphrase", CASE, async (t) => {
    const home = { ...updated, kit: true }, view = await openPage(t, browser, home);
    await view.button("Set passphrase").waitFor();
    await typeIt(view);
    await view.button("Set passphrase").click();
    // Home made a kit, and only the owner knows whether the file was saved.
    await view.dialog.getByLabel("Everybody named here has their Recovery Kit file").check();
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Set passphrase").click();
    await reloaded;
    assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["wrap-keys", PHRASE, "kit"], ["unlock", PHRASE]]);
    assert.equal(home.locked, false);
  });

  test("a lock that has not ended yet says what Home still does", CASE, async (t) => {
    const home = { ...fresh, stuck: true, unfinished: "Home keeps trying to stop it." }, view = await openPage(t, browser, home);
    await view.button("Save the kit and open Home").waitFor();
    await typeIt(view);
    await view.button("Save the kit and open Home").click();
    await view.message.getByText("Home keeps trying to stop it.").waitFor();
    assert.deepEqual(view.errors, []);
  });

  test("Home counts along, and an unfinished change shows the next step", CASE, async (t) => {
    const home = { ...fresh, stuck: true }, view = await openPage(t, browser, home);
    await view.button("Save the kit and open Home").waitFor();
    // A page that still starts reads its summary then, finds Home locked, and loads again without what it said.
    await view.page.waitForLoadState("networkidle");
    const field = await ownWords(view), count = view.dialog.locator("#keys-letters");
    // The button waits, and so does Enter. The number of characters counts, not their bytes.
    for (const [typed, words, enough] of [["", "12 letters or more", false], ["🌱".repeat(6), "6 more letters 6 of 12", false],
      ["sommarhus-7", "1 more letter 11 of 12", false], ["🌱".repeat(129), "128 letters at most", false],
      ["🌱".repeat(12), "Long enough", true], ["🌱".repeat(128), "Long enough", true]]) {
      await field.fill(typed);
      assert.equal((await count.innerText()).replace(/\s+/g, " ").trim(), words);
      assert.equal(await view.button("Save the kit and open Home").isEnabled(), enough, words);
      if (!enough) await field.press("Enter");
      assert.deepEqual(view.asked, []);
    }
    // The page may be wrong about the length. Then the form itself still refuses.
    await field.fill("🌱".repeat(6));
    await view.dialog.locator("form").evaluate(form => form.dispatchEvent(new Event("submit", { cancelable: true })));
    await view.message.getByText("Use 12 to 128 characters").waitFor();
    await field.fill("🌱".repeat(128));
    const said = await hears(view, "The wallet did not answer");
    await view.button("Save the kit and open Home").click();
    await said();
    await view.button("Unlock Home").waitFor();
    assert.deepEqual(view.asked.map(row => row[0]), ["wrap-keys"]);
    assert.equal([...view.asked[0][1]].length, 128);
    assert.deepEqual(view.errors, []);
  });

  test("a letter counts once, however the keyboard writes it", CASE, async (t) => {
    // "ạ" as one character, and as an "a" with a dot behind it.
    const whole = "\u1ea1".repeat(12), apart = "a\u0323".repeat(12);
    const setup = await openPage(t, browser, { ...fresh, kek_backend: "legacy-plaintext" });
    await setup.button("Set passphrase").waitFor();
    const first = await ownWords(setup), second = setup.dialog.getByLabel("Type it again");
    const count = setup.dialog.locator("#keys-letters");
    await first.fill("a\u0323".repeat(8));
    assert.equal((await count.innerText()).replace(/\s+/g, " ").trim(), "4 more letters 8 of 12");
    assert.equal(await setup.button("Set passphrase").isEnabled(), false);
    await setup.dialog.locator("form").evaluate(form => form.dispatchEvent(new Event("submit", { cancelable: true })));
    await setup.message.getByText("Use 12 to 128 characters").waitFor();
    assert.deepEqual(setup.asked, []);
    // Whoever hides it types it twice.
    await setup.dialog.getByRole("button", { name: "Show the passphrase", pressed: true }).click();
    await first.fill(whole);
    await second.fill(apart);
    await setup.button("Set passphrase").click();
    await setup.dialog.getByLabel("I go on without a Recovery Kit for them").waitFor();
    assert.deepEqual(setup.asked, [["wrap-keys", whole]], "both fields hold the same letters");
    // A Home may have such a passphrase already, so it can be typed to unlock.
    const locked = await openPage(t, browser, { locked: true, kek_backend: "passphrase-argon2id", role: "admin" });
    await locked.button("Unlock Home").waitFor();
    // Another keyboard writes the same letters with fewer characters.
    for (const typed of ["a\u0323".repeat(8), "a\u0323".repeat(100), "\u1ea1".repeat(8)]) {
      await locked.dialog.locator("input").first().fill(typed);
      await locked.button("Unlock Home").click();
      await locked.message.getByText("That is not your passphrase.").waitFor();
      await locked.button("Unlock Home").and(locked.page.locator(":enabled")).waitFor();
      assert.deepEqual(locked.asked.at(-1), ["unlock", typed]);
      locked.asked.length = 0;
    }
  });

  test("without a saved kit the owner must say so first", CASE, async (t) => {
    const home = { ...updated }, view = await openPage(t, browser, home);
    await view.button("Set passphrase").waitFor();
    await typeIt(view);
    await view.button("Set passphrase").click();
    const accept = view.dialog.getByLabel("I go on without a Recovery Kit for them");
    await accept.waitFor();
    await view.button("Set passphrase").click();
    assert.equal(home.kek_backend, "legacy-plaintext");
    await accept.check();
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Set passphrase").click();
    await reloaded;
    assert.deepEqual(view.asked, [["wrap-keys", PHRASE], ["wrap-keys", PHRASE, "no kit"], ["unlock", PHRASE]]);
    assert.deepEqual(view.errors, []);
  });

  test("the owner unlocks from a phone", CASE, async (t) => {
    const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id" }, view = await openPage(t, browser, home, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    await view.button("Unlock Home").waitFor();
    for (const part of [view.dialog, view.dialog.locator("input").first(), view.button("Unlock Home"), view.button("Forgot the passphrase?")]) {
      const box = await part.boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= 390 && box.y >= 0 && box.y + box.height <= 844, JSON.stringify(box));
    }
    await view.dialog.locator("input").first().fill(PHRASE);
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Unlock Home").tap();
    await reloaded;
    assert.equal(home.locked, false);
    assert.deepEqual(view.errors, []);
  });

  test("Home says so when it opens without its wallet", CASE, async (t) => {
    const home = { ...fresh, locked: true, kek_backend: "passphrase-argon2id", walletClosed: "Wallet did not answer." }, view = await openPage(t, browser, home);
    await view.button("Unlock Home").waitFor();
    await view.dialog.locator("input").first().fill(PHRASE);
    await view.button("Unlock Home").click();
    await view.message.getByText("Home is open, but Wallet is closed. Wallet did not answer.").waitFor();
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    await view.button("Continue").click();
    await reloaded;
    assert.equal(home.locked, false);
    assert.deepEqual(view.errors, []);
  });

  // Home took the passphrase already, so whoever asked goes on, and nobody is asked again.
  for (const leave of ["Continue", "Cancel", "Escape"]) {
    test(`whoever asked for the open Home goes on after ${leave} at the news about Wallet`, CASE, async (t) => {
      // Who recovers on a locked Home is signed in for the recovery, and only then Home asks for the passphrase.
      const home = { ...fresh, signedOut: true, locked: true, kek_backend: "passphrase-argon2id", walletClosed: "Wallet did not answer." };
      const view = await openPage(t, browser, home);
      await view.page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
      await view.page.getByLabel("Code from the terminal").waitFor();
      await view.dialog.waitFor({ state: "hidden" });
      const [core] = readFileSync(new URL("../capsules/home/browser/home-keys.js", import.meta.url), "utf8").match(/shell-core\.js[^"]*/);
      await view.page.evaluate(async core => {
        (await import(`/apps/home/${core}`)).setHomeAuthorityToken("fixture.home");
        const keys = await import("/apps/home/home-keys.js");
        window.recovery = "waits";
        keys.openHomeKeysForRecovery().then(() => { window.recovery = "goes on"; }, error => { window.recovery = error.message; });
      }, core);
      await view.dialog.getByLabel("Home passphrase", { exact: true }).fill(PHRASE);
      await view.button("Unlock Home").click();
      await view.message.getByText("Home is open, but Wallet is closed. Wallet did not answer.").waitFor();
      assert.equal(await view.page.evaluate(() => window.recovery), "waits");
      if (leave === "Escape") await view.page.keyboard.press("Escape");
      else await view.button(leave).click();
      await view.page.waitForFunction(() => window.recovery !== "waits", null, { timeout: 5_000 });
      assert.equal(await view.page.evaluate(() => window.recovery), "goes on");
      assert.equal(await view.dialog.isVisible(), false);
      assert.deepEqual(view.asked, [["unlock", PHRASE]]);
      assert.deepEqual(view.errors, []);
    });
  }

  test("the closing of one question, reported late, does not end the next one", CASE, async (t) => {
    const home = { ...fresh, signedOut: true, locked: true, kek_backend: "passphrase-argon2id" };
    const view = await openPage(t, browser, home);
    await view.dialog.locator("input").first().fill("half a passphrase");
    // A busy browser gives the word about it only after the next question is open.
    const [core] = readFileSync(new URL("../capsules/home/browser/home-keys.js", import.meta.url), "utf8").match(/shell-core\.js[^"]*/);
    await view.page.evaluate(async core => {
      (await import(`/apps/home/${core}`)).setHomeAuthorityToken("fixture.home");
      const keys = await import("/apps/home/home-keys.js"), dialog = document.querySelector("#home-keys");
      window.late = 0;
      const hold = event => {
        if (!event.isTrusted) return;
        event.stopImmediatePropagation();
        window.late += 1;
        const tell = () => dialog.open ? dialog.dispatchEvent(new Event("close")) : requestAnimationFrame(tell);
        tell();
      };
      addEventListener("close", hold, { capture: true, once: true });
      window.recovery = "waits";
      dialog.close();
      keys.openHomeKeysForRecovery().then(() => { window.recovery = "goes on"; }, error => { window.recovery = error.message; });
    }, core);
    await view.page.waitForFunction(() => window.late === 1);
    const field = view.dialog.getByLabel("Home passphrase", { exact: true });
    await field.waitFor();
    assert.equal(await field.inputValue(), "", "what was typed for the first question went with it");
    await field.fill(PHRASE);
    await view.button("Unlock Home").click();
    await view.page.waitForFunction(() => window.recovery !== "waits");
    assert.equal(await view.page.evaluate(() => window.recovery), "goes on");
    assert.deepEqual(view.asked, [["unlock", PHRASE]]);
    assert.deepEqual(view.errors, []);
  });

  test("Home's own sentence about a missing key file is shown", CASE, async (t) => {
    const missing = "This Home has a passphrase, but its key file recovery-archive.key.enc is missing.";
    const view = await openPage(t, browser, { ...fresh, locked: true, kek_backend: "passphrase-argon2id", statusError: missing });
    await view.message.getByText(missing).waitFor();
    assert.equal(await view.dialog.locator("input:visible").count(), 0);
  });

  test("on a locked Home, Recover says first that it needs the passphrase too", CASE, async (t) => {
    for (const device of [{}, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }]) for (const locked of [true, false]) {
      const view = await openPage(t, browser, { ...fresh, signedOut: true, locked, kek_backend: "passphrase-argon2id" }, device);
      const checked = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock-status"), { timeout: 5_000 });
      checked.catch(() => {});
      await view.page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
      await view.page.getByLabel("Code from the terminal").waitFor();
      await checked;
      const note = view.page.getByText("This Home is locked. Recovery needs its Home passphrase too. If the passphrase is lost, do not recover here. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home”.", { exact: true });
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

  test("Recover warns about the passphrase until Home says that it is open", CASE, async (t) => {
    for (const unread of [{ statusError: "Home lock status is unavailable" }, { statusHeld: true }]) {
      const view = await openPage(t, browser, { ...fresh, signedOut: true, locked: true, kek_backend: "passphrase-argon2id", ...unread });
      const refused = unread.statusError && view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock-status"), { timeout: 5_000 });
      await view.page.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click();
      // A held answer never comes. The page gets a moment to use a refusal.
      if (refused) await refused.then(() => view.page.waitForTimeout(200));
      const note = view.page.getByText("Home has not confirmed whether it is locked. If it is, recovery needs its Home passphrase too. If the passphrase is lost, do not recover here. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home”.", { exact: true });
      await note.waitFor({ timeout: 5_000 });
      assert.deepEqual(view.asked, [], "no passkey was started");
      assert.deepEqual(view.errors, []);
    }
  });

  test("a guest is not asked for a Home passphrase", CASE, async (t) => {
    const view = await openPage(t, browser, { ...fresh, role: "guest" });
    await view.page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    await view.page.waitForLoadState("networkidle");
    assert.equal(await view.dialog.isVisible(), false);
    assert.deepEqual(view.asked, []);
  });
});

describe("a locked Home and somebody who can unlock it elsewhere", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const locked = { ...fresh, locked: true, kek_backend: "passphrase-argon2id", clock: true };
  const LOOK = 10_000;
  const opened = view => view.page.waitForFunction(() => document.body.dataset.homeStatus === "ready" && !document.querySelector("#home-keys").open);

  test("a guest reads whom to ask, and the page opens when Home does", CASE, async (t) => {
    for (const device of [{}, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }]) {
      const home = { ...locked, role: "guest" }, view = await openPage(t, browser, home, device);
      await view.message.getByText("Only an owner of this Home can unlock it. Ask them.").waitFor();
      assert.doesNotMatch(await view.dialog.innerText(), /data folder|passphrase/i);
      assert.equal(await view.dialog.locator("input:visible").count(), 0);
      assert.equal(await view.button("Unlock Home").count(), 0, "a guest cannot unlock Home");
      if (process.env.SMOKE_SCREENSHOTS) await view.page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/guest-${device.isMobile ? "phone" : "desktop"}.png` });
      const looked = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock-status"));
      looked.catch(() => {});
      await view.page.clock.fastForward(LOOK);
      await looked;
      assert.equal(await view.dialog.isVisible(), true, "it waits as long as Home is locked");
      const reloaded = view.page.waitForEvent("domcontentloaded");
      reloaded.catch(() => {});
      home.locked = false;
      await view.page.clock.fastForward(LOOK);
      await reloaded;
      await opened(view);
      assert.deepEqual(view.asked, []);
      assert.deepEqual(view.errors, []);
    }
  });

  test("an owner's page opens too, and an unlock under way here ends first", CASE, async (t) => {
    const home = { ...locked }, view = await openPage(t, browser, home);
    await view.button("Unlock Home").waitFor();
    const reloaded = view.page.waitForEvent("domcontentloaded");
    reloaded.catch(() => {});
    home.locked = false;
    await view.page.clock.fastForward(LOOK);
    await reloaded;
    await opened(view);
    let release;
    const busy = { ...locked, walletClosed: "Wallet did not answer.", unlockHeld: new Promise(resolve => { release = resolve; }) };
    const other = await openPage(t, browser, busy);
    await other.button("Unlock Home").waitFor();
    await other.dialog.locator("input").first().fill(PHRASE);
    const sent = other.page.waitForRequest(request => request.url().endsWith("/api/auth/home/unlock"));
    sent.catch(() => {});
    await other.button("Unlock Home").click();
    await sent;
    busy.locked = false;
    await other.page.clock.fastForward(LOOK);
    release();
    // Only the answer to this unlock says that Wallet stayed closed.
    await other.message.getByText("Home is open, but Wallet is closed. Wallet did not answer.").waitFor();
    assert.deepEqual([...view.errors, ...other.errors], []);
  });

  test("the prompt has no button before Home has said how it stands", CASE, async (t) => {
    const view = await openPage(t, browser, { ...locked, signedOut: true });
    await view.button("Unlock Home").waitFor();
    // The page asks once whether it needs the prompt, and the prompt asks again.
    let looks = 0, answer;
    const held = new Promise(resolve => { answer = resolve; });
    await view.page.route("**/api/auth/home/lock-status", async route => { looks += 1; if (looks > 1) await held; await route.fallback(); });
    const second = view.page.waitForRequest(request => request.url().endsWith("/lock-status") && looks === 1);
    second.catch(() => {});
    await view.page.reload();
    await second;
    // Without a button there may be nothing to see yet.
    await view.page.locator("#home-keys[open]").waitFor({ state: "attached" });
    assert.deepEqual(await view.dialog.getByRole("button").allInnerTexts(), []);
    answer();
    await view.button("Unlock Home").waitFor();
    // Home gives the prompt no answer. The sign-in picture behind it can be reached all the same.
    await view.page.unroute("**/api/auth/home/lock-status");
    looks = 0;
    await view.page.route("**/api/auth/home/lock-status", route => { looks += 1; return looks > 1 ? route.abort() : route.fallback(); });
    await view.page.reload();
    await view.dialog.getByText("Home did not respond.").waitFor();
    assert.deepEqual(await view.dialog.getByRole("button").allInnerTexts(), ["Cancel"]);
    await view.button("Cancel").click();
    await view.dialog.waitFor({ state: "hidden" });
    assert.deepEqual(view.errors, []);
  });

  test("Home keys that cannot be used leave no button without a name", CASE, async (t) => {
    const view = await openPage(t, browser, { ...fresh, locked: true, kek_backend: "unsupported" });
    await view.dialog.getByText("Home keys are unavailable.").waitFor();
    assert.deepEqual(await view.dialog.getByRole("button").allInnerTexts(), ["Cancel"]);
    assert.deepEqual(view.errors, []);
  });

  test("a guest with a saved recovery reads the way that works, and gets no button that Home refuses", CASE, async (t) => {
    const now = Date.now(), key = "elastos.home.pending-registration/v1";
    const response = { id: "AQ", rawId: "AQ", type: "public-key", response: { clientDataJson: "AQ", attestationObject: "AQ" } };
    // This browser may still hold an attempt from before the update, with or without a passkey answer.
    const attempts = [{ ceremony_id: null, response: null }, { ceremony_id: "one", response }];
    for (const guests of [true, false]) for (const attempt of attempts) {
      const view = await openPage(t, browser, { ...locked, signedOut: true, guests }), { page } = view;
      const create = page.getByRole("button", { name: "Create account" }), name = page.locator("#home-unlock-name");
      if (guests) {
        await create.click();
        await name.waitFor();
        assert.equal(await page.getByRole("button", { name: "I already have a Home" }).count(), 0, "a guest cannot bring another account here");
      } else await page.locator("#home-unlock-person").waitFor();
      await page.evaluate(([key, saved]) => sessionStorage.setItem(key, saved), [key, JSON.stringify({ schema: key,
        created_at: now, expires_at: now + 12 * 60 * 60 * 1000, intent: { purpose: "recover" }, ...attempt })]);
      await page.reload();
      await page.getByText(`To bring your old account back, sign in if you have a passkey for this Home. If not, ${guests ? "" : "ask an admin to allow new guest accounts, then "}create a new guest account. Ask an admin to make that account an admin too. Then import your Recovery Kit in This Home.`, { exact: true })
        .filter({ visible: true }).waitFor();
      assert.equal(await page.locator("#home-recovery-kit").isVisible(), false, "Home refuses a kit from a guest");
      assert.equal(await page.getByRole("button", { name: /Choose Recovery Kit|Resume/ }).count(), 0);
      assert.doesNotMatch(await page.locator("#home-unlock").innerText(), /resume recovery|passphrase is lost|data folder/i);
      assert.equal(await name.isVisible(), guests);
      assert.equal(await page.getByRole("button", { name: "Continue", exact: true }).count(), guests ? 1 : 0);
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/guest-recovery-${guests}.png` });
      if (guests) {
        await page.getByRole("button", { name: "Back to sign in" }).click();
        await create.waitFor();
      }
      assert.deepEqual(view.errors, []);
    }
  });

  test("an owner whose saved recovery has no passkey answer reads sign in or Recover, and Recover opens", CASE, async (t) => {
    const now = Date.now(), key = "elastos.home.pending-registration/v1";
    for (const guests of [true, false]) for (const device of [{}, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }]) {
      const view = await openPage(t, browser, { ...locked, signedOut: true, guests }, device), { page } = view;
      await page.locator("#home-unlock-person").waitFor();
      await page.evaluate(([key, saved]) => sessionStorage.setItem(key, saved), [key, JSON.stringify({ schema: key,
        created_at: now, expires_at: now + 12 * 60 * 60 * 1000, intent: { purpose: "recover" }, ceremony_id: null, response: null, owner: true })]);
      await page.reload();
      await page.getByText("This Home is set up. Sign in with your passkey for it. If you have none, choose Recover.", { exact: true })
        .filter({ visible: true }).waitFor();
      assert.equal(await page.locator("#home-unlock-person").isVisible(), true);
      assert.equal(await page.locator("#home-recovery-kit").isVisible(), false);
      assert.doesNotMatch(await page.locator("#home-unlock").innerText(), /ask an admin|guest account|resume/i);
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/owner-recovery-${guests}-${device.isMobile ? "phone" : "desktop"}.png` });
      await page.locator("#home-recover-owner").click();
      await page.locator("#home-owner-recovery-code").waitFor();
      assert.equal(await page.locator("#home-recovery-kit").isVisible(), true);
      assert.deepEqual(view.errors, []);
    }
  });
});
