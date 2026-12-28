import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { makeAppearanceRecord } from "./system-uiux-fixture.mjs";
import { bringPageToFront, pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// The real Home page and the real Desktop; the Runtime's answers are a fixture.
// It keeps one session, as the Runtime does: sign-out ends it, and only a
// passkey starts another. A Home with a passphrase locks with its last owner.
const PERSON = "person:local:one";
const root = new URL("../capsules/", import.meta.url);
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const open = { "access-control-allow-origin": "*", "access-control-allow-headers": "*", "cache-control": "no-store" };
// An app window in which the person writes.
const notes = `<!doctype html><label>Note <textarea></textarea></label><script>
  const homeToken = new URLSearchParams(location.hash.slice(1)).get("home_token");
  top.postMessage({ type: "home:app-ready", homeToken }, "*");
</script>`;

function summary(home) {
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/apps/home/" },
    identity: { profile: { display_name: "Alice" },
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: home.session
      ? { signed_in: true, principal_id: PERSON, session_id: home.session, proof_binding_id: "proof:one" } : { signed_in: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: PERSON, localhost_root: "localhost://fixture",
      // This person has used Home before, so no first question is open.
      layout: { taskbar: ["library"], firstWishDue: false }, recent_targets: [], session: home.windows },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-gui", candidates: [{ name: "home-gui", title: "Desktop",
      description: "Desktop", route: "/apps/home-gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false }),
    runtime: { running: true, kind: "local", version: "3.0.0", running_capsules: [] },
    site: { staged: false }, room: { pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false, ...home.desktop },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], counts: {}, policy: {} },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: {}, policy: {} },
    targets: [{ target: "library", title: "Library", description: "Library", role: "app", target_kind: "app", attach_kind: "iframe" }],
  };
}

async function serve(t) {
  // `asleep` moves the Runtime's clock along with the page's.
  const home = { session: "auth:1", signIns: 1, signOuts: 0, launches: 0, asleep: 0, windows: { browser_context_id: "", root_shell: "home-gui", windows: [] } };
  const seconds = () => Math.floor((Date.now() + home.asleep) / 1000);
  const answers = {
    "POST /api/auth/sessions/refresh": () => home.session ? { principal_id: PERSON, session_id: home.session, proof_binding_id: "proof:one", home_token: "fixture.home", role: home.role || "admin",
      expires_at: seconds() + 12 * 3600 } : 401,
    "POST /api/auth/sessions/sign-out": () => {
      home.signOuts += 1;
      if (home.unreachable) return 503;
      if (!home.session) return 401;
      home.session = "";
      home.locked = home.passphrase === true;
      return home.failsLate ? 409 : { status: "signed_out", ...(home.unfinished ? { lock_unfinished: home.unfinished } : {}) };
    },
    "GET /api/auth/passkeys": () => home.session && !home.refused ? { passkeys: [] } : 401,
    "GET /api/auth/home/lock-status": () => ({ locked: home.locked === true, kek_backend: home.passphrase ? "passphrase-argon2id" : "none",
      ...(home.locked && home.unfinished ? { lock_unfinished: home.unfinished } : {}) }),
    "POST /api/auth/home/unlock": () => { home.locked = false; return { locked: false }; },
    "GET /api/auth/passkey/status": () => ({ registered: true }),
    "POST /api/auth/passkey/authenticate/begin": () => ({ ceremony_id: "sign-in", options: { publicKey: { challenge: "AAAA" } } }),
    "POST /api/auth/passkey/authenticate/complete": () => {
      home.session = `auth:${home.signIns += 1}`;
      return { principal_id: PERSON, session_id: home.session, proof_binding_id: "proof:one", home_token: "fixture.home",
        profile_readiness: { schema: "elastos.profile.readiness/v1", status: home.locked ? "unavailable" : "ready" } };
    },
    "GET /api/apps/home/summary": () => home.session ? summary(home) : 403,
    "POST /api/apps/home/state": (body) => {
      if (!home.session) return 401;
      if (body.session) home.windows = body.session;
      return { saved: true };
    },
    "POST /api/apps/home/launch": ({ target, query }) => {
      if (!home.session) return 401;
      const route = target === "home-gui" ? `/apps/home-gui/?${new URLSearchParams(query)}` : "/apps/notes/";
      return { target, title: target, attach_kind: "iframe", launch_status: "launched", expires_at: seconds() + 3600,
        route: `${route}#home_token=fixture-${target}-${home.launches += 1}` };
    },
    "POST /api/home/cli-mint/waiting": () => ({ schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] }),
    "POST /api/home/publisher-trust/waiting": () => ({ requests: [], trusted_publishers: [] }),
    "GET /api/apps/home/events": () => ({ schema: "elastos.home.events/v1", cursor: "one", events: [], retry_after_ms: 60_000 }),
  };
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (request.method === "OPTIONS") return response.writeHead(204, open).end();
    if (pathname.startsWith("/api/")) {
      const route = `${request.method} ${pathname}`, chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      if (pathname.endsWith("/events/stream")) return response.writeHead(404, open).end();
      const answer = home.session && home.locked && (pathname.startsWith("/api/apps/") || pathname === "/api/auth/passkeys") ? 423
        : answers[route]?.(JSON.parse(Buffer.concat(chunks).toString() || "{}")) ?? {};
      const refused = typeof answer === "number";
      return response.writeHead(refused ? answer : 200, { ...open, "content-type": "application/json" }).end(JSON.stringify(refused ? { error: "refused" } : answer));
    }
    if (pathname === "/apps/notes/") return response.writeHead(200, { ...open, "content-type": "text/html" }).end(notes);
    try {
      const [, app, path] = pathname.match(/^\/apps\/(home|home-gui)\/([\w./-]*)$/);
      const name = path || "index.html", file = await readFile(new URL(`${app}/browser/${name}`, root));
      response.writeHead(200, { ...open, "content-type": types[extname(name)] || "application/octet-stream" }).end(file);
    } catch {
      response.writeHead(404, open).end();
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); return new Promise((done) => server.close(done)); });
  return { home, address: `http://localhost:${server.address().port}/apps/home/` };
}

const desktop = (page) => page.frameLocator("#active-shell-frame");
const question = (page) => page.getByRole("dialog", { name: "Lock Screen?" });
const picture = (page) => page.locator("#home-unlock-person");
const keys = (page) => page.getByRole("dialog", { name: "Home keys" });

// A browser whose own passkey sheet, no part of this page, says yes at once.
// `t` is the step itself: its pages end with it. Left open, each goes on asking its Home for news beside all later steps.
async function start(t, browser, options = {}) {
  const fixture = await serve(t), context = await browser.newContext({ viewport: { width: 1280, height: 800 }, ...options });
  t.after(() => context.close());
  await context.addInitScript(() => {
    const bytes = new Uint8Array(8).buffer;
    navigator.credentials.get = async () => ({ id: "one", rawId: bytes, type: "public-key",
      response: { clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null } });
  });
  return { ...fixture, context };
}

async function openHome(context, address) {
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.goto(address);
  return page;
}

// A press goes to what the browser has drawn, and what came just now is not drawn yet. The time of a test can stand still,
// and with it the page's own word that it is drawn, so this takes a picture first.
async function press(page, place) {
  await place.waitFor();
  await page.screenshot();
  await place.click();
}

async function openDesktop(context, address) {
  const page = await openHome(context, address);
  await desktop(page).locator('body[data-home-status="ready"]').waitFor();
  return page;
}

async function lockScreen(page) {
  await press(page, desktop(page).getByRole("button", { name: "ElastOS menu" }));
  await press(page, desktop(page).getByRole("menuitem", { name: "Lock Screen" }));
}

async function signOut(page) {
  await press(page, desktop(page).getByRole("button", { name: "ElastOS menu" }));
  await press(page, desktop(page).locator("#identity-menu-sign-out"));
}

async function answered(page) {
  await question(page).waitFor({ state: "hidden" });
  await desktop(page).locator("#toolbar-identity-menu").waitFor({ state: "hidden" });
}

// Home works on the next request to `path` at once, and its answer reaches the page only with `letGo()`.
async function holdAnswer(page, path) {
  let letGo, worked, held = false;
  const free = new Promise((resolve) => { letGo = resolve; }), done = new Promise((resolve) => { worked = resolve; });
  // The route stays for the life of the page: taking it away while the page reloads can leave the reload without an answer.
  await page.route(`**${path}`, async (route) => {
    if (held) return route.continue();
    held = true;
    const response = await route.fetch();
    worked();
    await free;
    // The page may have ended the request itself.
    await route.fulfill({ response }).catch(() => {});
  });
  return { letGo, done };
}

async function writeNote(page) {
  await press(page, desktop(page).locator('.taskbar [data-target="library"], .desktop-workspace [data-target="library"]').first());
  const note = desktop(page).frameLocator('.window iframe').locator("textarea");
  await note.fill("not saved yet");
  return note;
}

test("Lock Screen ends the session", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  await t.test("Home offers what works, and nothing that only shows something made up", async (t) => {
    const { address, context } = await start(t, browser), page = await openDesktop(context, address), home = desktop(page);
    await home.getByRole("button", { name: "ElastOS menu" }).click();
    await home.getByRole("menuitem", { name: "Shortcuts" }).waitFor();
    const madeUp = (await home.getByRole("menuitem").allInnerTexts()).filter((words) => /versions|approval/i.test(words));
    // Documents is the only app that this Runtime has.
    const apps = await home.locator("#launcher-grid .launcher-card").evaluateAll((all) => all.map((one) => one.dataset.target));
    assert.deepEqual([...madeUp, ...apps.filter((target) => target !== "documents")], []);
  });

  await t.test("a reload and a new tab ask for the passkey", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    await lockScreen(page);
    await picture(page).waitFor();
    const sessionAtPicture = home.session;
    await page.reload();
    await picture(page).waitFor();
    assert.equal(await page.locator("#active-shell-frame").isVisible(), false);
    const tab = await openHome(context, address);
    await picture(tab).waitFor();
    assert.equal(await tab.locator("#active-shell-frame").isVisible(), false);
    assert.equal(sessionAtPicture, "", "the session is over when the sign-in picture is shown");
  });

  await t.test("an open window is asked about first, and comes back after sign-in", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    const note = await writeNote(page);
    await lockScreen(page);
    await question(page).waitFor();
    assert.match(await question(page).innerText(), /Text you have not saved or sent is lost\./);
    // Enter answers Cancel, and so does Escape: the text is still there.
    await page.keyboard.press("Enter");
    await answered(page);
    await lockScreen(page);
    await question(page).waitFor();
    await page.keyboard.press("Escape");
    await answered(page);
    assert.equal(await note.inputValue(), "not saved yet");
    assert.equal(home.session, "auth:1");
    assert.equal(await page.locator("#home-unlock").isVisible(), false);
    await lockScreen(page);
    await pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
    await picture(page).waitFor();
    assert.equal(home.session, "");
    await press(page, picture(page));
    await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
    assert.equal(home.session, "auth:2");
  });

  await t.test("a Home with a passphrase asks for it after the passkey, then opens as before", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    home.passphrase = true;
    await writeNote(page);
    await lockScreen(page);
    assert.match(await question(page).innerText(), /Home may also ask for its passphrase/);
    await pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
    await press(page, picture(page));
    // The sign-in has ended when its button works again.
    await page.locator("#home-unlock-person:enabled").waitFor();
    await page.locator("#home-unlock-face-status").waitFor({ state: "hidden" });
    assert.equal(home.session, "auth:2", "the sign-in did not fail");
    await page.getByText(/^Good (morning|afternoon|evening), Alice$/).waitFor();
    await keys(page).getByText("Home was locked, so it asks once.").waitFor();
    await keys(page).getByRole("textbox", { name: "Home passphrase" }).fill("a passphrase for Home");
    await press(page, keys(page).getByRole("button", { name: "Unlock Home" }));
    await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
    assert.equal(home.session, "auth:2");
  });

  // Home ends the session, then stops apps, and only then it answers. By then the page has found the sign-in over by itself.
  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) {
    await t.test(`${entry} asks for the passkey only when Home has answered, so nothing closes the next sign-in`, async (t) => {
      const { home, address, context } = await start(t, browser);
      await context.clock.install();
      const page = await openDesktop(context, address), { letGo, done } = await holdAnswer(page, "/api/auth/sessions/sign-out");
      await leave(page);
      await done;
      const looked = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkeys"));
      await context.clock.fastForward(10_000);
      assert.equal((await looked).status(), 401);
      await page.evaluate(() => fetch("/api/auth/passkey/status"));
      assert.equal(await page.locator("#home-unlock").isVisible(), false, "Home's late answer would end a sign-in made now");
      letGo();
      await press(page, picture(page));
      await page.locator("#home-unlock").waitFor({ state: "hidden" });
      const note = await writeNote(page);
      await context.clock.fastForward(10_000);
      await page.evaluate(() => fetch("/api/auth/passkey/status"));
      assert.equal(await note.inputValue(), "not saved yet");
      assert.equal(home.signIns, 2);
    });
  }

  // The desktop stays in view until Home has answered, so a person presses again.
  const answerLock = (page) => pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
  const confirmLock = async (page) => {
    await lockScreen(page);
    await answerLock(page);
  };
  // The press on Sign Out was on its way when the question of Lock Screen opened.
  const signOutBehindQuestion = async (page) => {
    await lockScreen(page);
    await question(page).waitFor();
    await desktop(page).locator("#identity-menu-sign-out").evaluate((button) => button.click());
  };
  for (const [name, writes, leave, ...again] of [
    ["Lock Screen, then Lock Screen and Sign Out", false, lockScreen, lockScreen, signOut],
    ["Sign Out, then Sign Out and Lock Screen", false, signOut, signOut, lockScreen],
    ["Lock Screen with an open window, then Lock Screen and Sign Out", true, confirmLock, lockScreen, signOut],
    ["Sign Out behind the question of Lock Screen, then its answer", true, signOutBehindQuestion, answerLock],
  ]) {
    await t.test(`a second and a third press wait for the first answer: ${name}`, async (t) => {
      const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
      if (writes) await writeNote(page);
      const { letGo, done } = await holdAnswer(page, "/api/auth/sessions/sign-out");
      await leave(page);
      await done;
      for (const pressAgain of again) {
        await pressAgain(page);
        await page.evaluate(() => fetch("/api/auth/passkey/status"));
        assert.equal(await question(page).isVisible(), false, "Home asks nothing again");
        await answered(page);
        assert.equal(await page.locator("#home-unlock").isVisible(), false, "Home's late answer would end a sign-in made now");
      }
      letGo();
      await press(page, picture(page));
      await page.locator("#home-unlock").waitFor({ state: "hidden" });
      await desktop(page).locator('body[data-home-status="ready"]').waitFor();
      if (!writes) await writeNote(page);
      await page.evaluate(() => fetch("/api/auth/passkey/status"));
      await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
      assert.deepEqual([home.signOuts, home.session], [1, "auth:2"]);
    });
  }

  await t.test("the next sign-in does not wait for a look at Home from before the lock", async (t) => {
    const { address, context } = await start(t, browser), page = await openDesktop(context, address);
    await page.waitForLoadState("networkidle");
    const { letGo, done } = await holdAnswer(page, "/api/apps/home/summary"), loads = [];
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await done;
    await lockScreen(page);
    await picture(page).waitFor();
    page.on("request", (request) => { if (request.isNavigationRequest() && request.url().includes("/apps/home-gui/")) loads.push(request.url()); });
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    const note = await writeNote(page);
    letGo();
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await note.inputValue(), "not saved yet");
    assert.equal(loads.length, 1, "the new desktop loads once");
  });

  await t.test("Home says so when it could not end the session", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    home.unreachable = true;
    await lockScreen(page);
    await page.getByRole("heading", { name: "Home did not lock" }).waitFor();
    assert.equal(await page.evaluate(() => Boolean(document.elementFromPoint(innerWidth / 2, 40).closest("#shell-host-recovery"))), true,
      "the message covers the desktop");
    assert.equal(await picture(page).isVisible(), false, "the sign-in picture would say that Home is locked");
  });

  await t.test("a sign-in that has ended is not called open, whatever Home could not do after it", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    home.failsLate = true;
    await page.evaluate(() => {
      const panel = document.querySelector("#shell-host-recovery");
      window.saidOpen = false;
      new MutationObserver(() => { window.saidOpen ||= !panel.hidden; }).observe(panel, { attributes: true });
    });
    await lockScreen(page);
    await picture(page).waitFor();
    assert.equal(await page.evaluate(() => window.saidOpen), false, "Home said that it did not lock");
  });

  const unfinished = "Home is locked and gives out no keys, but an app or the wallet may still be running. Home keeps trying to stop it. To be sure, stop Home.";
  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) {
    await t.test(`after ${entry} the sign-in picture says what Home still stops`, async (t) => {
      const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
      home.unfinished = unfinished;
      const loads = [];
      page.on("request", (request) => { if (request.isNavigationRequest() && request.url().includes("/apps/home-gui/")) loads.push(request.url()); });
      await leave(page);
      await picture(page).waitFor();
      await page.locator("#home-unlock-face-status").getByText(unfinished, { exact: true }).waitFor();
      if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/unfinished-${entry.replace(" ", "-")}.png`, animations: "disabled" });
      assert.deepEqual(loads, [], "the desktop of the session that ended does not load again");
      await press(page, picture(page));
      await desktop(page).locator('body[data-home-status="ready"]').waitFor();
      await page.locator("#home-unlock").waitFor({ state: "hidden" });
    });
  }

  await t.test("the passphrase prompt says what Home still stops, and nothing says it twice", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    Object.assign(home, { passphrase: true, unfinished });
    await lockScreen(page);
    await keys(page).getByText(unfinished, { exact: true }).waitFor();
    await page.locator("#home-unlock-face-status").waitFor({ state: "hidden" });
  });

  await t.test("a guest reads whom to ask, and an owner goes on with what was typed", async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    Object.assign(home, { passphrase: true, role: "guest" });
    await lockScreen(page);
    const field = keys(page).getByRole("textbox", { name: "Home passphrase" });
    await field.fill("a passphrase for Home");
    await press(page, picture(page));
    await keys(page).getByText("Only an owner of this Home can unlock it. Ask them.").waitFor();
    assert.equal(await field.isVisible(), false);
    assert.equal(await keys(page).getByRole("button", { name: "Unlock Home" }).count(), 0);
    home.role = "admin";
    await press(page, picture(page));
    await field.waitFor();
    assert.equal(await field.inputValue(), "a passphrase for Home");
    await press(page, keys(page).getByRole("button", { name: "Unlock Home" }));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
  });

  await t.test("a passkey prompt ends before the page follows a Home that somebody else opened", async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    home.passphrase = true;
    await lockScreen(page);
    await keys(page).getByRole("button", { name: "Unlock Home" }).waitFor();
    await page.evaluate(() => { navigator.credentials.get = () => new Promise((_, fail) => { window.dismissPasskey = () => fail(new DOMException("", "NotAllowedError")); }); });
    await press(page, picture(page));
    await page.getByText("Choose your passkey.").first().waitFor();
    home.locked = false;
    await context.clock.fastForward(10_000);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await page.locator("#home-unlock-face-status").innerText(), "Choose your passkey.");
    await page.evaluate(() => window.dismissPasskey());
    await page.locator("#home-unlock-person:enabled").waitFor();
    await context.clock.fastForward(10_000);
    await keys(page).waitFor({ state: "hidden" });
    await picture(page).waitFor();
  });
});

// Somebody locks Home from another device while this page stays in view.
test("Home locked behind an open desktop shows the unlock prompt without a tab switch", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const updates = "**/api/apps/home/events**", check = "**/api/auth/passkeys";
  // Each of the three ways has to notice it alone, so the others get no answer.
  for (const [way, silent, wait] of [
    ["the check every ten seconds", [updates], 10_000],
    ["the renewal every ten minutes", [updates, check], 10 * 60_000],
    ["the live updates", [check], 0],
  ]) await t.test(way, async (t) => {
    const { home, address, context } = await start(t, browser);
    for (const path of silent) await context.route(path, () => {});
    await context.clock.install();
    const page = await openDesktop(context, address);
    await writeNote(page);
    Object.assign(home, { passphrase: true, locked: true });
    if (wait) await context.clock.fastForward(wait);
    await keys(page).getByRole("button", { name: "Unlock Home" }).waitFor();
    assert.equal(await page.locator("#active-shell-frame").isVisible(), false, "the open windows are gone");
    // The prompt stays for whoever is typing in it.
    const field = keys(page).getByLabel("Home passphrase");
    await field.fill("half a passphrase");
    await context.clock.fastForward(10 * 60_000);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
  });

  await t.test("a prompt that opened after sign-in on this page stays too", async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    home.passphrase = true;
    await lockScreen(page);
    await press(page, picture(page));
    // The page knows that somebody is signed in, and that Home is locked.
    await page.locator('body[data-home-authority="signed"]').waitFor();
    const field = keys(page).getByLabel("Home passphrase");
    await field.fill("half a passphrase");
    // They look up the passphrase in another tab and come back.
    const looked = page.waitForResponse((response) => response.url().endsWith("/api/apps/home/summary"));
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await context.clock.fastForward(1_000);
    assert.equal((await looked).status(), 423);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
    const checked = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkeys"));
    await context.clock.fastForward(10_000);
    assert.equal((await checked).status(), 423);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
  });
});

// One browser has one sign-in, so two of its tabs lock and open together.
test("a sign-in in one tab opens the other tab, and neither closes the other", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const TICK = 10_000;
  const twoTabs = async (t, openSecond) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const first = await openDesktop(context, address);
    const second = openSecond === openDesktop ? await openDesktop(context, address) : null;
    await lockScreen(first);
    await picture(first).waitFor();
    const other = second ?? await openHome(context, address);
    await context.clock.fastForward(TICK);
    await picture(other).waitFor();
    return { home, context, first, other };
  };
  const signInAndWrite = async (page) => {
    // Whoever signs in here has this tab in front. A press on a new desktop in a tab behind another one does not reach it.
    await bringPageToFront(page);
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    return writeNote(page);
  };
  const ready = (page) => desktop(page).locator('body[data-home-status="ready"]').waitFor();
  // A tab that comes to the front looks at Home at once. For the driver every tab is always in view, so the test says it.
  const comeIntoView = async (page) => {
    await bringPageToFront(page);
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  };

  for (const [name, openSecond] of [["a tab that was locked", openDesktop], ["a tab that opened at the sign-in picture", openHome]]) {
    await t.test(name, async (t) => {
      const { home, context, first, other } = await twoTabs(t, openSecond);
      const note = await signInAndWrite(first);
      await context.clock.fastForward(TICK);
      await ready(other);
      assert.equal(home.signIns, 2, "nobody signed in a second time");
      // The renewal is where the first tab would notice another session.
      const renewed = first.waitForResponse((response) => response.url().endsWith("/api/auth/sessions/refresh"));
      await context.clock.fastForward(10 * 60_000);
      await renewed;
      await context.clock.fastForward(TICK);
      assert.equal(await note.inputValue(), "not saved yet");
    });
  }

  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) {
    await t.test(`${entry} pressed again while Home still answers does not end the sign-in in the other tab`, async (t) => {
      const { home, address, context } = await start(t, browser);
      await context.clock.install();
      const first = await openDesktop(context, address), other = await openDesktop(context, address);
      await bringPageToFront(first);
      const { letGo, done } = await holdAnswer(first, "/api/auth/sessions/sign-out");
      await leave(first);
      await done;
      // The other tab finds the sign-in over and shows the sign-in picture.
      await comeIntoView(other);
      const note = await signInAndWrite(other);
      // This tab looks at Home and finds the sign-in of the other one.
      const looked = first.waitForResponse((response) => response.url().endsWith("/api/apps/home/summary"));
      await comeIntoView(first);
      assert.equal((await looked).status(), 200);
      await first.evaluate(() => fetch("/api/auth/passkey/status"));
      for (const again of [lockScreen, signOut]) {
        await again(first);
        await first.evaluate(() => fetch("/api/auth/passkey/status"));
        assert.equal(home.session, "auth:2", "the press belongs to the sign-in that ends");
      }
      // A reload looks at Home at once, the sign-in picture with its next look. Until then the old desktop still says "ready".
      const over = leave === signOut ? first.waitForEvent("load") : picture(first).waitFor();
      letGo();
      await over;
      if (leave === lockScreen) await context.clock.fastForward(TICK);
      await ready(first);
      await first.locator("#home-unlock").waitFor({ state: "hidden" });
      assert.equal(await note.inputValue(), "not saved yet");
      assert.deepEqual([home.signOuts, home.signIns, home.session], [1, 2, "auth:2"]);
    });
  }

  await t.test("a tab that comes into view looks at once", async (t) => {
    const { first, other } = await twoTabs(t, openDesktop);
    await signInAndWrite(first);
    const asked = other.waitForRequest((request) => request.url().endsWith("/api/apps/home/summary"), { timeout: 5_000 });
    await other.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await asked;
    await ready(other);
  });

  await t.test("a tab with an open passkey prompt is left alone", async (t) => {
    const { context, first, other } = await twoTabs(t, openDesktop);
    await other.evaluate(() => { navigator.credentials.get = () => new Promise(() => {}); });
    await press(other, picture(other));
    await other.getByText("Choose your passkey.").first().waitFor();
    await signInAndWrite(first);
    await context.clock.fastForward(TICK);
    await other.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await other.locator("#home-unlock-face-status").innerText(), "Choose your passkey.");
    assert.equal(await other.locator("#active-shell-frame").isVisible(), false);
  });

  await t.test("the sign-in that the lock closed does not open it", async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    home.refused = true;
    await context.clock.fastForward(TICK);
    await picture(page).waitFor();
    const asked = page.waitForResponse((response) => response.url().endsWith("/api/apps/home/summary"));
    await context.clock.fastForward(TICK);
    assert.equal((await asked).status(), 200);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await picture(page).isVisible(), true);
    assert.equal(await page.locator("#active-shell-frame").isVisible(), false);
  });
});

// A sign-in lasts twelve hours, and Home then empties every window.
test("the sign-in picture says why the windows are gone", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const HOUR = 3_600_000, over = "Your sign-in ended after 12 hours";
  for (const [name, writes, asleep, sentence] of [
    ["after a night with a text", true, 13 * HOUR, `${over}, so Home closed your windows. Text you had not saved or sent is lost.`],
    ["after a night without a window", false, 13 * HOUR, `${over}.`],
    ["not after somebody ended the sign-in earlier", true, 10_000, ""],
  ]) await t.test(name, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    if (writes) await writeNote(page);
    // What the page asks while it starts is answered before the night begins.
    await page.waitForLoadState("networkidle");
    Object.assign(home, { session: "", asleep });
    // The lid opens: every check and renewal that fell due runs once.
    await context.clock.fastForward(asleep);
    await page.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await page.locator("#home-unlock-face-status").textContent(), sentence);
    if (process.env.SMOKE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SMOKE_SCREENSHOTS}/ran-out-${asleep}-${writes}.png`, animations: "disabled" });
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    // The next lock has another reason.
    if (writes) {
      await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
      await lockScreen(page);
      await pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
      await page.locator("#home-unlock-person:enabled").waitFor();
      assert.equal(await page.locator("#home-unlock-face-status").textContent(), "");
    }
  });
});

test("a reload while Home reads the Desktop folder says so until it is read", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const { home, address } = await serve(t), context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const file = { uri: "localhost://fixture/Desktop/photo.jpg", name: "photo.jpg", kind: "file" };
  home.desktop = { objects: [file] };
  const page = await openDesktop(context, address);
  const photo = desktop(page).locator(".desktop-shortcut").filter({ hasText: "photo.jpg" });
  const note = desktop(page).getByText("Reading the files on your Desktop…");
  await photo.waitFor();
  assert.equal(await note.count(), 0);

  const reload = async () => {
    home.desktop = { objects: [], stale: true, error: null };
    await page.reload();
    await note.waitFor();
    assert.equal(await photo.count(), 0);
  };
  // The page asks again by itself.
  await reload();
  home.desktop = { objects: [file] };
  await photo.waitFor({ timeout: 60_000 });
  assert.equal(await note.count(), 0);

  await reload();
  home.desktop = {};
  await note.waitFor({ state: "detached", timeout: 60_000 });
});
