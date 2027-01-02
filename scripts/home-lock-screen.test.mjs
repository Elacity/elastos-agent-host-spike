import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { realDesktop as http } from "./lib/home-desk-server.mjs";
import { answerScreens, createHome, element, field, plain } from "./lib/app-screen-fixture.mjs";
import { pointerSeen } from "./lib/home-pages-fixture.mjs";
import { pressIcon } from "./lib/home-place.mjs";
import { extname } from "node:path";
import test, { after, before, describe } from "node:test";
import { makeAppearanceRecord } from "./system-uiux-fixture.mjs";
import { bringPageToFront, pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// Each case has this limit for itself. One limit for all of them together ended whichever case a busy machine had reached.
const CASE = { timeout: 120_000 };

// The real Home page and the real Desktop; the Runtime's answers are a fixture.
// It keeps one session, as the Runtime does: sign-out ends it, and only a
// passkey starts another. A Home with a passphrase locks with its last owner.
const PERSON = "person:local:one";
// Home's own words when the browser belongs to somebody else now.
const OTHER = "Somebody else has signed in to Home in another tab. Their Home stays open.";
const root = new URL("../capsules/", import.meta.url);
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const open = { "access-control-allow-origin": "*", "access-control-allow-headers": "*", "cache-control": "no-store" };
// An app in which the person writes.
const notes = (title) => plain(title, [element("note", "field", field("Note", { kind: "lines" }))]);

function summary(home) {
  const apps = (home.apps || ["Library", ...(home.wallet ? ["Wallet"] : [])]).map((title) => ({ target: title === "Chat" ? "chat-room" : title.toLowerCase(), title,
    description: title, role: "app", target_kind: "app", attach_kind: title === "Notes" ? "component" : "screen", route: "" }));
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/apps/home/" },
    identity: { profile: { display_name: "Alice" },
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: home.session
      ? { signed_in: true, principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one" } : { signed_in: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: home.person, localhost_root: "localhost://fixture",
      // This person has used Home before, so no first question is open.
      layout: { taskbar: apps.map(({ target }) => target), firstWishDue: false }, recent_targets: [], session: home.windows },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{ name: "home-desk", title: "Desktop",
      description: "Desktop", route: "/apps/home/gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false }),
    runtime: { running: true, kind: "local", version: "3.0.0", running_capsules: [] },
    site: { staged: false }, room: { pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false, ...home.desktop },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], counts: {}, policy: {} },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: {}, policy: {} },
    targets: apps,
  };
}

async function serve(t) {
  // `asleep` moves the Runtime's clock along with the page's.
  const home = { person: PERSON, session: "auth:1", signIns: 1, signOuts: 0, launches: 0, asleep: 0, runs: {}, windows: { browser_context_id: "", root_shell: "home-gui", windows: [] } };
  const seconds = () => Math.floor((Date.now() + home.asleep) / 1000);
  const answers = {
    "POST /api/auth/sessions/refresh": () => home.session ? { principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one", home_token: "fixture.home", role: home.role || "admin",
      expires_at: seconds() + 12 * 3600 } : 401,
    "POST /api/auth/sessions/sign-out": ({ lock }, headers) => {
      home.signOuts += 1;
      if (home.unreachable) return 503;
      if (!home.session) return 401;
      const shown = headers["x-elastos-home-person"];
      if (shown && shown !== home.person) return 412;
      home.session = "";
      // Without anybody a Home that opens by itself stays open, and Lock Screen of an owner locks it.
      home.locked = home.passphrase === true && (!home.opensByItself || lock === true && home.role !== "guest");
      if (home.locked) home.locks = (home.locks || 0) + 1;
      return home.failsLate ? 409 : { status: "signed_out", ...(home.unfinished ? { lock_unfinished: home.unfinished } : {}) };
    },
    "GET /api/auth/passkeys": () => home.session && !home.refused ? { passkeys: [] } : 401,
    "GET /api/auth/home/lock-status": () => ({ locked: home.locked === true, since_lock: home.locks || 0, kek_backend: home.passphrase ? "passphrase-argon2id" : "none",
      ...(home.opensByItself ? { opens_by_itself: true } : {}),
      ...(home.locked && home.unfinished ? { lock_unfinished: home.unfinished } : {}) }),
    "POST /api/auth/home/unlock": () => {
      if (home.refusesPhrase) return 401;
      home.locked = false;
      return { locked: false };
    },
    // A Home gets its passphrase and is locked with it.
    "POST /api/auth/home/wrap-keys": () => {
      Object.assign(home, { passphrase: true, locked: true, locks: (home.locks || 0) + 1 });
      return { locked: true, kek_backend: "passphrase-argon2id", since_lock: home.locks };
    },
    "GET /api/auth/passkey/status": () => ({ registered: true }),
    "POST /api/auth/passkey/authenticate/begin": () => ({ ceremony_id: "sign-in", options: { publicKey: { challenge: "AAAA" } } }),
    "POST /api/auth/passkey/authenticate/complete": () => {
      home.session = `auth:${home.signIns += 1}`;
      return { principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one", home_token: "fixture.home",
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
      // A small app: Home draws its one screen in the window.
      if (target === "notes") return { target, title: "Notes", attach_kind: "component", launch_status: "launched", route: "", capsule_id: target, opening: "notes-1" };
      const run = home.runs[query?.run] ? query.run : `run-${home.launches += 1}`, app_token = `fixture-${target}-${home.launches}`;
      const app = home.runs[run] ||= createHome();
      if (!app.revision) app.present(notes(target));
      app.tokens.add(app_token);
      return { target, title: target, attach_kind: "screen", launch_status: "launched", expires_at: seconds() + 3600,
        route: "", capsule_id: run, app: target, run, window: 0, app_token };
    },
    "GET /api/apps/home/frame": () => ({ revision: 1, nodes: [{ kind: "heading", level: 1, spans: [{ style: "plain", text: "A small app" }] }] }),
    "POST /api/home/cli-mint/waiting": () => ({ schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] }),
    "POST /api/home/publisher-trust/waiting": () => ({ requests: [], trusted_publishers: [] }),
    "GET /api/apps/home/events": () => ({ schema: "elastos.home.events/v1", cursor: "one", events: [], retry_after_ms: 60_000 }),
  };
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost"), { pathname } = url;
    if (request.method === "OPTIONS") return response.writeHead(204, open).end();
    if (pathname.startsWith("/api/")) {
      const send = (status, body, type = "application/json") => response.writeHead(status, { ...open, "content-type": type })
        .end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
      if (home.session && !home.locked && await answerScreens(home, { request, response, url, send }) !== false) return undefined;
      const route = `${request.method} ${pathname}`, chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      if (pathname.endsWith("/events/stream")) return response.writeHead(404, open).end();
      const answer = home.session && home.locked && (pathname.startsWith("/api/apps/") || pathname === "/api/auth/passkeys") ? 423
        : answers[route]?.(JSON.parse(Buffer.concat(chunks).toString() || "{}"), request.headers) ?? {};
      const refused = typeof answer === "number";
      return response.writeHead(refused ? answer : 200, { ...open, "content-type": "application/json" }).end(answer === 412 ? OTHER : JSON.stringify(refused ? { error: "refused" } : answer));
    }
    try {
      const [, app, path] = pathname.match(/^\/apps\/(home)\/([\w./-]*)$/);
      const name = path || "index.html", file = await readFile(new URL(`../${pageFolder(app)}/${name}`, root));
      response.writeHead(200, { ...open, "content-type": types[extname(name)] || "application/octet-stream" }).end(file);
    } catch {
      response.writeHead(404, open).end();
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); return new Promise((done) => server.close(done)); });
  return { home, address: `http://localhost:${server.address().port}/apps/home/` };
}

const desktop = (page) => page;
// What the page asks while it starts has its answer. The desktop itself goes on asking for its news.
const settled = (page) => page.waitForTimeout(3_000);
const noteOf = (page) => page.locator("section.window .window-frame").getByRole("textbox", { name: "Note" });
const wallet = (page) => page.locator('[data-rail="wallet"]');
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
// and with it the page's own word that it is drawn. So the pointer moves until the place hears it.
async function press(page, place) {
  await place.waitFor();
  await pointerSeen(place, { timeout: 10_000 });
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
  await press(page, desktop(page).locator('[data-id="home.leave"]'));
}

async function answered(page, asked = question(page)) {
  await asked.waitFor({ state: "hidden" });
  await desktop(page).locator('[data-panel="home-menu"]').waitFor({ state: "hidden" });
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
  await pointerSeen(page.locator('[data-id="dock.app.library"]'), { timeout: 10_000 });
  await pressIcon(desktop(page), "library");
  const note = noteOf(page);
  await note.fill("not saved yet");
  return note;
}

describe("Lock Screen ends the session", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());

  test("Home offers what works, and nothing that only shows something made up", CASE, async (t) => {
    const { address, context } = await start(t, browser), page = await openDesktop(context, address), home = desktop(page);
    await home.getByRole("button", { name: "ElastOS menu" }).click();
    await home.getByRole("menuitem", { name: "Shortcuts" }).waitFor();
    const madeUp = (await home.getByRole("menuitem").allInnerTexts()).filter((words) => /versions|approval/i.test(words));
    // Documents is the only app that this Runtime has.
    const apps = await home.locator('[data-id^="app."]').evaluateAll((all) => all.map((one) => one.dataset.id.slice(4)));
    assert.deepEqual([...madeUp, ...apps.filter((target) => target !== "documents")], []);
  });

  test("a reload and a new tab ask for the passkey", CASE, async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    await lockScreen(page);
    await picture(page).waitFor();
    const sessionAtPicture = home.session;
    await page.reload();
    await picture(page).waitFor();
    assert.equal(await page.locator("#desktop").isVisible(), false);
    const tab = await openHome(context, address);
    await picture(tab).waitFor();
    assert.equal(await tab.locator("#desktop").isVisible(), false);
    assert.equal(sessionAtPicture, "", "the session is over when the sign-in picture is shown");
  });

  test("an open window is asked about first, and comes back after sign-in", CASE, async (t) => {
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
    await noteOf(page).waitFor();
    assert.equal(home.session, "auth:2");
  });

  test("Sign Out asks about an open window too, and Cancel keeps its text", CASE, async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    const note = await writeNote(page), leaving = page.getByRole("dialog", { name: "Sign Out?" });
    for (const key of ["Enter", "Escape"]) {
      await signOut(page);
      await leaving.waitFor();
      assert.match(await leaving.innerText(), /closes your open windows\. Text you have not saved or sent is lost\./);
      await page.keyboard.press(key);
      await answered(page, leaving);
      assert.equal(await note.inputValue(), "not saved yet");
    }
    // Two presses in a row are one question.
    await press(page, desktop(page).getByRole("button", { name: "ElastOS menu" }));
    await desktop(page).locator('[data-id="home.leave"]').evaluate((button) => { button.click(); button.click(); });
    await leaving.waitFor();
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.deepEqual([home.signOuts, home.session], [0, "auth:1"], "nobody was signed out");
    // Lock Screen still asks its own question.
    await page.keyboard.press("Escape");
    await answered(page, leaving);
    await lockScreen(page);
    await question(page).getByRole("button", { name: "Lock Screen" }).waitFor();
    await page.keyboard.press("Escape");
    await answered(page);
    await signOut(page);
    await pressTopPageControl(leaving.getByRole("button", { name: "Sign Out" }));
    await picture(page).waitFor();
    assert.deepEqual([home.signOuts, home.session], [1, ""]);
  });

  test("Wallet beside the windows is an open window from the moment that somebody opens it", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    home.wallet = true;
    const page = await openDesktop(context, address);
    await signOut(page);
    await picture(page).waitFor();
    assert.equal(home.session, "", "nothing was open, so nothing is asked");
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    await press(page, desktop(page).locator('[data-id="bar.wallet"]'));
    await wallet(page).getByRole("textbox", { name: "Note" }).fill("0.5");
    await signOut(page);
    await page.getByRole("dialog", { name: "Sign Out?" }).waitFor();
    assert.equal(home.session, "auth:2");
  });

  test("the window of a small app is an open window too, until it is closed", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    home.apps = ["Library", "Notes"];
    const page = await openDesktop(context, address), leaving = page.getByRole("dialog", { name: "Sign Out?" });
    await page.locator('[data-id="dock.app.notes"]').waitFor();
    await pressIcon(desktop(page), "notes");
    await page.getByRole("heading", { name: "A small app" }).waitFor();
    for (const [leave, asks] of [[lockScreen, question(page)], [signOut, leaving]]) {
      await leave(page);
      await asks.waitFor();
      await page.keyboard.press("Escape");
      await answered(page, asks);
    }
    assert.equal(home.session, "auth:1");
    await page.locator('section.window[data-target="notes"] [data-action="close"]').click();
    await page.locator('section.window[data-target="notes"]').waitFor({ state: "detached" });
    await signOut(page);
    await picture(page).waitFor();
    assert.equal(home.session, "", "nothing was open any more, so nothing is asked");
  });

  test("a Home with a passphrase asks for it after the passkey, then opens as before", CASE, async (t) => {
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
    await noteOf(page).waitFor();
    assert.equal(home.session, "auth:2");
  });

  // Home ends the session, then stops apps, and only then it answers. By then the page has found the sign-in over by itself.
  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) {
    test(`${entry} asks for the passkey only when Home has answered, so nothing closes the next sign-in`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser);
      await context.clock.install();
      const page = await openDesktop(context, address), { letGo, done } = await holdAnswer(page, "/api/auth/sessions/sign-out");
      await leave(page);
      await done;
      // A press that fails first is the one to report. No wait in this file ends its case by itself before that.
      const looked = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkeys"));
      looked.catch(() => {});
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
  for (const [name, writes, leave, ...again] of [
    ["Lock Screen, then Lock Screen and Sign Out", false, lockScreen, lockScreen, signOut],
    ["Sign Out, then Sign Out and Lock Screen", false, signOut, signOut, lockScreen],
    ["Lock Screen with an open window, then Lock Screen and Sign Out", true, confirmLock, lockScreen, signOut],
  ]) {
    test(`a second and a third press wait for the first answer: ${name}`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
      if (writes) await writeNote(page);
      const { letGo, done } = await holdAnswer(page, "/api/auth/sessions/sign-out");
      await leave(page, home);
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
      await noteOf(page).waitFor();
      assert.deepEqual([home.signOuts, home.session], [1, "auth:2"]);
    });
  }

  test("the next sign-in does not wait for a look at Home from before the lock", CASE, async (t) => {
    const { address, context } = await start(t, browser), page = await openDesktop(context, address);
    await settled(page);
    const { letGo, done } = await holdAnswer(page, "/api/apps/home/summary"), loads = [];
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await done;
    await lockScreen(page);
    await picture(page).waitFor();
    page.on("request", (request) => { if (request.url().endsWith("/api/apps/home/launch") && request.postDataJSON().target === "home-desk") loads.push(request.url()); });
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    const note = await writeNote(page);
    letGo();
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await note.inputValue(), "not saved yet");
    assert.equal(loads.length, 1, "the new desktop loads once");
  });

  for (const [entry, leave, title] of [["Lock Screen", lockScreen, "Home did not lock"], ["Sign Out", signOut, "Could not sign out"]]) {
    test(`Home says so when it could not end the session: ${entry}`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
      const covers = () => page.evaluate(() => Boolean(document.elementFromPoint(innerWidth / 2, 40).closest("#shell-host-recovery")));
      home.unreachable = true;
      await leave(page);
      await page.getByRole("heading", { name: title }).waitFor();
      assert.equal(await covers(), true, "the message covers the desktop");
      assert.equal(await picture(page).isVisible(), false, "the sign-in picture would say that Home is locked");
      // The page looks at Home by itself, and when somebody comes back to it. They have to read this first.
      const looked = page.waitForResponse((response) => response.url().endsWith("/api/apps/home/summary"));
      looked.catch(() => {});
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      assert.equal((await looked).status(), 200);
      await page.evaluate(() => fetch("/api/auth/passkey/status").then(() => new Promise((drawn) => requestAnimationFrame(() => setTimeout(drawn)))));
      assert.equal(await covers(), true, "the message stays until somebody has answered it");
      const again = page.waitForEvent("domcontentloaded");
      again.catch(() => {});
      await page.locator("#shell-host-recovery-reload").click();
      await again;
      await desktop(page).locator('body[data-home-status="ready"]').waitFor();
      assert.equal(await covers(), false);
    });
  }

  test("what comes after 'Could not sign out' does not keep the desktop away", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address), title = (name) => page.getByRole("heading", { name });
    const again = page.locator("#shell-host-recovery-home"), launch = "**/api/apps/home/launch";
    await settled(page);
    home.unreachable = true;
    await signOut(page);
    await title("Could not sign out").waitFor();
    assert.equal(await again.isDisabled(), true, "this message is answered with Reload or Sign out");
    // The page loads again, and the desktop does not start.
    await page.route(launch, (route) => route.fulfill({ status: 503, body: "{}" }));
    await page.reload();
    await title("Could not start Desktop").waitFor();
    // Home answers again: the way back opens without a reload.
    home.unreachable = false;
    await page.unroute(launch);
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await context.clock.runFor(1_000);
    await again.click();
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    await page.locator("#shell-host-recovery").waitFor({ state: "hidden" });
  });

  test("a sign-in that has ended is not called open, whatever Home could not do after it", CASE, async (t) => {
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
    test(`after ${entry} the sign-in picture says what Home still stops`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
      home.unfinished = unfinished;
      const loads = [];
      page.on("request", (request) => { if (request.url().endsWith("/api/apps/home/launch") && request.postDataJSON().target === "home-desk") loads.push(request.url()); });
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

  test("Lock Screen locks a Home that opens by itself, and Sign Out leaves it open", CASE, async (t) => {
    const { home, address, context } = await start(t, browser), page = await openDesktop(context, address);
    Object.assign(home, { passphrase: true, opensByItself: true });
    await signOut(page);
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    assert.equal(home.locked, false);
    await lockScreen(page);
    await keys(page).getByText("Home was locked, so it asks once.").waitFor();
    assert.equal(home.locked, true);
  });

  for (const [who, role, sentence] of [["an owner", "admin", "Home may still be open. Sign in and choose Lock Screen again."], ["a guest", "guest", ""]]) {
    test(`${who} whose sign-in had ended before Lock Screen ${sentence ? "reads that Home may be open" : "locks nobody's Home and reads nothing"}`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser);
      Object.assign(home, { passphrase: true, opensByItself: true, role });
      const page = await openDesktop(context, address);
      await settled(page);
      // It ended and the page has not heard of it: on a busy computer the page would notice before both presses are made.
      await page.route("**/api/auth/sessions/sign-out", (route) => { home.session = ""; return route.continue(); });
      await lockScreen(page);
      await picture(page).waitFor();
      const said = page.locator("#home-unlock-face-status");
      if (sentence) await said.getByText(sentence, { exact: true }).waitFor();
      else assert.equal(await said.isVisible(), false);
      assert.deepEqual([home.signOuts, home.locked], [1, undefined]);
    });
  }

  test("the passphrase prompt says what Home still stops, and nothing says it twice", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    Object.assign(home, { passphrase: true, unfinished });
    await lockScreen(page);
    const said = keys(page).getByText(unfinished, { exact: true });
    await said.waitFor();
    await page.locator("#home-unlock-face-status").waitFor({ state: "hidden" });
    // Everything has stopped, so nobody reads the old words any more.
    home.unfinished = "";
    await context.clock.fastForward(10_000);
    await said.waitFor({ state: "hidden" });
    assert.equal(home.locked, true);
  });

  test("the passphrase prompt says no longer what Home has stopped by now", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    Object.assign(home, { passphrase: true, unfinished });
    await lockScreen(page);
    const said = keys(page).getByText(unfinished, { exact: true }), field = keys(page).getByLabel("Home passphrase");
    await said.waitFor();
    await field.fill("half a passphrase");
    const look = async () => {
      const looked = page.waitForResponse((answer) => answer.url().endsWith("/api/auth/home/lock-status"));
      await context.clock.fastForward(10_000);
      await (await looked).finished();
      await page.evaluate(() => fetch("/api/auth/passkey/status"));
    };
    await look();
    assert.equal(await said.isVisible(), true, "Home still stops something");
    home.unfinished = "";
    await look();
    assert.equal(await said.isVisible(), false, "a person would stop Home for nothing");
    assert.equal(await field.inputValue(), "half a passphrase");
  });

  test("a guest reads whom to ask, and an owner goes on with what was typed", CASE, async (t) => {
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

  test("a passkey prompt ends before the page follows a Home that somebody else opened", CASE, async (t) => {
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
describe("Home locked behind an open desktop shows the unlock prompt without a tab switch", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const updates = "**/api/apps/home/events**", check = "**/api/auth/passkeys";
  // Each of the three ways has to notice it alone, so the others get no answer.
  for (const [way, silent, wait] of [
    ["the check every ten seconds", [updates], 10_000],
    ["the renewal every ten minutes", [updates, check], 10 * 60_000],
    ["the live updates", [check], 0],
  ]) test(way, CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    for (const path of silent) await context.route(path, () => {});
    await context.clock.install();
    const page = await openDesktop(context, address);
    await writeNote(page);
    Object.assign(home, { passphrase: true, locked: true });
    if (wait) await context.clock.fastForward(wait);
    await keys(page).getByRole("button", { name: "Unlock Home" }).waitFor();
    assert.equal(await page.locator("#desktop").isVisible(), false, "the open windows are gone");
    // The prompt stays for whoever is typing in it.
    const field = keys(page).getByLabel("Home passphrase");
    await field.fill("half a passphrase");
    await context.clock.fastForward(10 * 60_000);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
  });

  test("a prompt that opened after sign-in on this page stays too", CASE, async (t) => {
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
    looked.catch(() => {});
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await context.clock.fastForward(1_000);
    assert.equal((await looked).status(), 423);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
    const checked = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkeys"));
    checked.catch(() => {});
    await context.clock.fastForward(10_000);
    assert.equal((await checked).status(), 423);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await field.inputValue(), "half a passphrase");
  });
});

// One browser has one sign-in, so two of its tabs lock and open together.
describe("a sign-in in one tab opens the other tab, and neither closes the other", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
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
    test(name, CASE, async (t) => {
      const { home, context, first, other } = await twoTabs(t, openSecond);
      const note = await signInAndWrite(first);
      await context.clock.fastForward(TICK);
      await ready(other);
      assert.equal(home.signIns, 2, "nobody signed in a second time");
      // The renewal is where the first tab would notice another session.
      const renewed = first.waitForResponse((response) => response.url().endsWith("/api/auth/sessions/refresh"));
      renewed.catch(() => {});
      await context.clock.fastForward(10 * 60_000);
      await renewed;
      await context.clock.fastForward(TICK);
      assert.equal(await note.inputValue(), "not saved yet");
    });
  }

  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) {
    test(`${entry} pressed again while Home still answers does not end the sign-in in the other tab`, CASE, async (t) => {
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
      looked.catch(() => {});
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

  // The older tab still shows the first person's desktop until its next look, also when it has renewed the sign-in by then.
  for (const [entry, leave] of [["Lock Screen", lockScreen], ["Sign Out", signOut]]) for (const renewed of [false, true]) {
    test(`${entry} in the older tab ends nothing of the person who signed in after${renewed ? ", also after a renewal" : ""}`, CASE, async (t) => {
      const { home, address, context } = await start(t, browser);
      await context.clock.install();
      const older = await openDesktop(context, address);
      // What the page asks while it starts is answered for the first person, and its next look comes after the press.
      await older.waitForLoadState("networkidle");
      const looks = [], renewal = "/api/auth/sessions/refresh";
      for (const path of [...(renewed ? [] : [renewal]), "/api/apps/home/summary"]) looks.push(await holdAnswer(older, path));
      Object.assign(home, { person: "person:local:two", session: "auth:2" });
      if (renewed) {
        const looked = older.waitForResponse((response) => response.url().endsWith(renewal));
        looked.catch(() => {});
        await context.clock.fastForward(10 * 60_000);
        assert.equal((await (await looked).json()).principal_id, home.person);
        await older.evaluate(() => fetch("/api/auth/passkey/status"));
      }
      await leave(older);
      await older.locator("#home-unlock-face-status").filter({ hasText: OTHER }).waitFor();
      assert.equal(home.session, "auth:2", "the second person is still signed in");
      for (const { letGo } of looks) letGo();
      await context.clock.fastForward(TICK);
      await older.locator("#home-unlock").waitFor({ state: "hidden" });
      await ready(older);
    });
  }

  test("a tab that comes into view looks at once", CASE, async (t) => {
    const { first, other } = await twoTabs(t, openDesktop);
    await signInAndWrite(first);
    const asked = other.waitForRequest((request) => request.url().endsWith("/api/apps/home/summary"), { timeout: 5_000 });
    asked.catch(() => {});
    await other.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await asked;
    await ready(other);
  });

  test("a tab with an open passkey prompt is left alone", CASE, async (t) => {
    const { context, first, other } = await twoTabs(t, openDesktop);
    await other.evaluate(() => { navigator.credentials.get = () => new Promise(() => {}); });
    await press(other, picture(other));
    await other.getByText("Choose your passkey.").first().waitFor();
    await signInAndWrite(first);
    await context.clock.fastForward(TICK);
    await other.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await other.locator("#home-unlock-face-status").innerText(), "Choose your passkey.");
    assert.equal(await other.locator("#desktop").isVisible(), false);
  });

  test("the sign-in that the lock closed does not open it", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    home.refused = true;
    await context.clock.fastForward(TICK);
    await picture(page).waitFor();
    const asked = page.waitForResponse((response) => response.url().endsWith("/api/apps/home/summary"));
    asked.catch(() => {});
    await context.clock.fastForward(TICK);
    assert.equal((await asked).status(), 200);
    await page.evaluate(() => fetch("/api/auth/passkey/status"));
    assert.equal(await picture(page).isVisible(), true);
    assert.equal(await page.locator("#desktop").isVisible(), false);
  });
});

// A sign-in lasts twelve hours, and Home then empties every window.
describe("the sign-in picture says why the windows are gone", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const HOUR = 3_600_000, over = "Your sign-in ended after 12 hours";
  for (const [name, writes, asleep, sentence] of [
    ["after a night with a text", true, 13 * HOUR, `${over}, so Home closed your windows. Text you had not saved or sent is lost.`],
    ["after a night without a window", false, 13 * HOUR, `${over}.`],
    ["not after somebody ended the sign-in earlier", true, 10_000, ""],
  ]) test(name, CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    if (writes) await writeNote(page);
    // What the page asks while it starts is answered before the night begins.
    await settled(page);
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
      await noteOf(page).waitFor();
      await lockScreen(page);
      await pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
      await page.locator("#home-unlock-person:enabled").waitFor();
      assert.equal(await page.locator("#home-unlock-face-status").textContent(), "");
    }
  });
});

// The page of yesterday is loaded again, or opened anew in another tab.
describe("a page that loads after the sign-in ended says that it ended", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const HOUR = 3_600_000, over = "Your sign-in ended after 12 hours.";
  const night = async (t, before = async () => {}) => {
    const { home, address, context } = await start(t, browser);
    await context.clock.install();
    const page = await openDesktop(context, address);
    await settled(page);
    await before(page, home);
    await page.close();
    Object.assign(home, { session: "", asleep: 13 * HOUR });
    await context.clock.fastForward(13 * HOUR);
    const next = await openHome(context, address);
    await next.locator("#home-unlock-person:enabled").waitFor();
    return { home, address, context, page: next, said: () => next.locator("#home-unlock-face-status").textContent() };
  };

  test("after a night, also when somebody loads the page once more", CASE, async (t) => {
    const { page, said, context, address } = await night(t);
    assert.equal(await said(), over);
    await page.reload();
    await page.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await said(), over);
    await press(page, picture(page));
    await desktop(page).locator('body[data-home-status="ready"]').waitFor();
    // Signed in again, there is nothing to say, and a sign-out is no surprise.
    await signOut(page);
    await page.locator("#home-unlock-person:enabled").waitFor();
    await context.clock.fastForward(13 * HOUR);
    const later = await openHome(context, address);
    await later.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await later.locator("#home-unlock-face-status").textContent(), "");
  });

  test("not after somebody locked Home before the night", CASE, async (t) => {
    const { said } = await night(t, async (page) => {
      await lockScreen(page);
      await page.locator("#home-unlock-person:enabled").waitFor();
    });
    assert.equal(await said(), "");
    // Nor when they signed out, and the page went before it could open again.
    const gone = await night(t, async (page) => {
      const again = Promise.withResolvers();
      await page.route("**/apps/home/", () => again.resolve());
      await signOut(page);
      await again.promise;
    });
    assert.equal(await gone.said(), "");
  });

  test("not when the sign-in had ended for another reason, and not for somebody else", CASE, async (t) => {
    const { said } = await night(t, async (page, home) => {
      home.session = "";
      await page.reload();
      await page.locator("#home-unlock-person:enabled").waitFor();
      assert.equal(await page.locator("#home-unlock-face-status").textContent(), "");
    });
    assert.equal(await said(), "");
    const other = await night(t);
    assert.equal(await other.said(), over);
    await other.page.getByRole("button", { name: "Not me" }).click();
    assert.equal(await other.said(), "", "who is asked next had no sign-in here");
    await other.page.reload();
    await other.page.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await other.said(), "");
  });
});

// Somebody left the sign-in form of one window half filled in, and works in another one.
describe("the sign-in form of every window is empty after a lock and after a sign-out", () => {
  let browser;
  before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() }); }, CASE);
  after(() => browser?.close());
  const KIT = { schema: "elastos.full-recovery-bundle.package/v1", ciphertext: "a-kit-of-nobody" };
  const EXPIRED = "Recovery Kit selection expired. Choose the kit again.";
  const fill = async (page) => {
    if (!await page.locator("#home-recovery-kit").isVisible()) await press(page, page.locator("#home-recover-owner"));
    await page.locator("#home-owner-recovery-code").fill("a-code-of-nobody");
    await page.locator("#home-recovery-file").setInputFiles({ name: "kit.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(KIT)) });
    await page.locator("#home-recovery-password").fill("a password of nobody");
  };
  const stands = (page) => page.evaluate(() => [...["#home-owner-recovery-code", "#home-recovery-password"].map((at) => document.querySelector(at).value),
    document.querySelector("#home-unlock-primary").textContent]);
  const FULL = ["a-code-of-nobody", "a password of nobody", "Continue with passkey"], EMPTY = ["", "", "Choose Recovery Kit"];
  const looked = (page) => page.waitForResponse((response) => response.url().endsWith("/api/auth/home/lock-status"));

  for (const [name, leave, elsewhere, staysOpen] of [
    ["Lock Screen in another window", lockScreen, false],
    ["Sign Out in another window, and Home stays open", signOut, false, true],
    ["Lock Screen in another browser", lockScreen, true],
  ]) test(name, CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    home.session = "";
    home.passphrase = true;
    home.opensByItself = staysOpen;
    let own = context;
    if (elsewhere) {
      own = await browser.newContext({ viewport: { width: 1280, height: 800 } });
      t.after(() => own.close());
    }
    const form = await openHome(own, address);
    await picture(form).waitFor();
    await fill(form);
    home.session = "auth:1";
    const desk = await openDesktop(context, address);
    // It stays while somebody only signs in, and while Home says that it is open.
    await looked(form);
    await looked(form);
    assert.deepEqual(await stands(form), FULL);
    await leave(desk);
    await form.locator("#home-unlock-status").getByText(EXPIRED, { exact: true }).waitFor();
    assert.deepEqual(await stands(form), EMPTY);
    assert.equal(home.locked, !staysOpen);
    // The next one stays: the lock was about the one before.
    await fill(form);
    await looked(form);
    await looked(form);
    assert.deepEqual(await stands(form), FULL);
  });

  // The recovery in this window ends the sign-in of the other one (Home revokes it), and that one finds it refused.
  test("the form stays when Home only refuses the sign-in of another window", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    home.session = "";
    const form = await openHome(context, address);
    await picture(form).waitFor();
    await fill(form);
    home.session = "auth:1";
    const desk = await openDesktop(context, address);
    await settled(desk);
    home.refused = true;
    await desk.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await picture(desk).waitFor();
    await looked(form);
    await looked(form);
    assert.deepEqual(await stands(form), FULL);
    // A window that asked Home last does not hide the sign-out that comes after it.
    home.refused = false;
    await press(desk, picture(desk));
    await desktop(desk).locator('body[data-home-status="ready"]').waitFor();
    await signOut(desk);
    await form.locator("#home-unlock-status").getByText(EXPIRED, { exact: true }).waitFor();
    assert.deepEqual(await stands(form), EMPTY);
  });

  // Whoever typed half of the passphrase here and opened Home there comes back after a lock.
  for (const elsewhere of [false, true]) test(`the passphrase on the sign-in picture, ${elsewhere ? "another browser" : "another window"}`, CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    Object.assign(home, { session: "", passphrase: true, locked: true, locks: 1 });
    let own = context;
    if (elsewhere) {
      own = await browser.newContext({ viewport: { width: 1280, height: 800 } });
      t.after(() => own.close());
    }
    const form = await openHome(own, address), phrase = keys(form).getByLabel("Home passphrase");
    await phrase.fill("half a passphrase");
    // Nobody looks at this page, so it does not hear that Home was opened.
    await form.evaluate(() => Object.defineProperty(document, "hidden", { configurable: true, get: () => true }));
    Object.assign(home, { session: "auth:1", locked: false });
    const desk = await openDesktop(context, address);
    assert.equal(await phrase.inputValue(), "half a passphrase");
    await lockScreen(desk);
    await form.waitForFunction(() => document.querySelector("#keys-phrase").value === "");
    assert.equal(await phrase.isVisible(), true, "and it can be typed again");
  });

  // A Home without a passphrase gets one during the recovery, and is locked for a moment. That is a step of it.
  test("the lock of a new passphrase does not end the recovery that asked for it", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    home.session = "";
    const page = await openHome(context, address);
    await picture(page).waitFor();
    await page.evaluate(() => {
      const bytes = new Uint8Array(8).buffer;
      navigator.credentials.create = async () => ({ id: "one", rawId: bytes, type: "public-key", response: { clientDataJSON: bytes, attestationObject: bytes } });
    });
    const answer = (path, json) => page.route(`**/api/auth/${path}`, (route) => route.fulfill({ json }));
    await answer("owner-recovery/begin", { schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "new",
      options: { publicKey: { challenge: "AA", user: { id: "AQ", name: "Maya", displayName: "Maya" } } } });
    await answer("owner-recovery/complete", { schema: "elastos.auth.passkey.verify/v2", principal_id: PERSON, session_id: "auth:new", home_token: "fixture.home" });
    await answer("recovery/status", { principal_id: PERSON, localhost_root: "localhost://Users/one" });
    await fill(page);
    await page.locator("#home-unlock-primary").click();
    const sheet = page.locator("#home-keys");
    await sheet.getByRole("button", { name: "Write my own" }).click();
    await sheet.locator("#keys-phrase").fill("a passphrase of nobody");
    // Next the page asks for the new passkey, and with that it brings the kit in.
    const goesOn = page.waitForRequest((request) => request.url().endsWith("/api/auth/passkey-step-up/begin"));
    await sheet.getByRole("button", { name: "Set passphrase" }).click();
    await goesOn;
    assert.deepEqual([home.locked, home.locks], [false, 1]);
  });

  // Somebody locks Home in another browser while the passphrase is on its way, and it was not the right one.
  // Home's answer names the new lock, so nothing typed before that lock stays.
  test("a lock from another browser during an unlock counts too", CASE, async (t) => {
    const { home, address, context } = await start(t, browser);
    Object.assign(home, { session: "auth:1", passphrase: true, locked: true, locks: 1, refusesPhrase: true });
    const page = await openHome(context, address), phrase = keys(page).getByLabel("Home passphrase");
    await phrase.fill("one wrong passphrase");
    await keys(page).getByRole("button", { name: "Unlock Home" }).click();
    await keys(page).getByText("That is not your passphrase.", { exact: false }).waitFor();
    assert.equal(await phrase.inputValue(), "one wrong passphrase", "no lock, so one letter can be corrected");
    const answer = await holdAnswer(page, "/api/auth/home/unlock");
    await keys(page).getByRole("button", { name: "Unlock Home" }).click();
    await answer.done;
    home.locks += 1;
    answer.letGo();
    await page.waitForFunction(() => document.querySelector("#keys-phrase").value === "");
  });
});

test("a reload while Home reads the Desktop folder says so until it is read", CASE, async (t) => {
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
