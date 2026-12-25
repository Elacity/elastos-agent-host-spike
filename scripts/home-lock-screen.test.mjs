import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname } from "node:path";
import test from "node:test";
import { makeAppearanceRecord } from "./system-uiux-fixture.mjs";
import { pressTopPageControl } from "./lib/home-top-page-press.mjs";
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
      layout: null, recent_targets: [], session: home.windows },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-gui", candidates: [{ name: "home-gui", title: "Desktop",
      description: "Desktop", route: "/apps/home-gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false }),
    runtime: { running: true, kind: "local", version: "3.0.0", running_capsules: [] },
    site: { staged: false }, room: { pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], counts: {}, policy: {} },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: {}, policy: {} },
    targets: [{ target: "documents", title: "Documents", description: "Documents", role: "app", target_kind: "app", attach_kind: "iframe" }],
  };
}

async function serve(t) {
  const home = { session: "auth:1", signIns: 1, launches: 0, windows: { browser_context_id: "", root_shell: "home-gui", windows: [] } };
  const answers = {
    "POST /api/auth/sessions/refresh": () => home.session ? { principal_id: PERSON, session_id: home.session, home_token: "fixture.home" } : 401,
    "POST /api/auth/sessions/sign-out": () => {
      if (home.unreachable) return 503;
      home.session = "";
      home.locked = home.passphrase === true;
      return { status: "signed_out" };
    },
    "GET /api/auth/passkeys": () => home.session ? { passkeys: [] } : 401,
    "GET /api/auth/home/lock-status": () => ({ locked: home.locked === true, kek_backend: home.passphrase ? "passphrase-argon2id" : "none" }),
    "POST /api/auth/home/unlock": () => { home.locked = false; return { locked: false }; },
    "GET /api/auth/passkey/status": () => ({ registered: true }),
    "POST /api/auth/passkey/authenticate/begin": () => ({ ceremony_id: "sign-in", options: { publicKey: { challenge: "AAAA" } } }),
    "POST /api/auth/passkey/authenticate/complete": () => {
      home.session = `auth:${home.signIns += 1}`;
      return { principal_id: PERSON, session_id: home.session, home_token: "fixture.home",
        profile_readiness: { schema: "elastos.profile.readiness/v1", status: home.locked ? "unavailable" : "ready" } };
    },
    "GET /api/apps/home/summary": () => summary(home),
    "POST /api/apps/home/state": (body) => {
      if (!home.session) return 401;
      if (body.session) home.windows = body.session;
      return { saved: true };
    },
    "POST /api/apps/home/launch": ({ target, query }) => {
      if (!home.session) return 401;
      const route = target === "home-gui" ? `/apps/home-gui/?${new URLSearchParams(query)}` : "/apps/notes/";
      return { target, title: target, attach_kind: "iframe", launch_status: "launched", expires_at: Math.floor(Date.now() / 1000) + 3600,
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
      const answer = home.session && home.locked && pathname.startsWith("/api/apps/") ? 423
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

async function openHome(context, address) {
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.goto(address);
  return page;
}

async function openDesktop(context, address) {
  const page = await openHome(context, address);
  await desktop(page).locator('body[data-home-status="ready"]').waitFor();
  return page;
}

async function lockScreen(page) {
  await desktop(page).getByRole("button", { name: "ElastOS menu" }).click();
  await desktop(page).getByRole("menuitem", { name: "Lock Screen" }).click();
}

async function answered(page) {
  await question(page).waitFor({ state: "hidden" });
  await desktop(page).locator("#toolbar-identity-menu").waitFor({ state: "hidden" });
}

async function writeNote(page) {
  await desktop(page).locator('.taskbar [data-target="documents"], .desktop-workspace [data-target="documents"]').first().click();
  const note = desktop(page).frameLocator('.window iframe').locator("textarea");
  await note.fill("not saved yet");
  return note;
}

test("Lock Screen ends the session", { timeout: 120_000 }, async (t) => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  // The browser's own passkey sheet is not part of this page.
  const passkey = () => {
    const bytes = new Uint8Array(8).buffer;
    navigator.credentials.get = async () => ({ id: "one", rawId: bytes, type: "public-key",
      response: { clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null } });
  };
  const start = async (options = {}) => {
    const fixture = await serve(t), context = await browser.newContext({ viewport: { width: 1280, height: 800 }, ...options });
    await context.addInitScript(passkey);
    return { ...fixture, context };
  };

  await t.test("a reload and a new tab ask for the passkey", async () => {
    const { home, address, context } = await start(), page = await openDesktop(context, address);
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

  await t.test("an open window is asked about first, and comes back after sign-in", async () => {
    const { home, address, context } = await start(), page = await openDesktop(context, address);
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
    await picture(page).click();
    await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
    assert.equal(home.session, "auth:2");
  });

  await t.test("a Home with a passphrase asks for it after the passkey, then opens as before", async () => {
    const { home, address, context } = await start(), page = await openDesktop(context, address);
    home.passphrase = true;
    await writeNote(page);
    await lockScreen(page);
    assert.match(await question(page).innerText(), /Home may also ask for its passphrase/);
    await pressTopPageControl(question(page).getByRole("button", { name: "Lock Screen" }));
    await picture(page).click();
    const keys = page.getByRole("dialog", { name: "Home keys" });
    // The sign-in has ended when its button works again.
    await page.locator("#home-unlock-person:enabled").waitFor();
    assert.equal(await page.locator("#home-unlock-face-status").innerText(), "Opening Home", "the sign-in did not fail");
    await keys.getByLabel("Home passphrase").fill("a passphrase for Home");
    await keys.getByRole("button", { name: "Unlock Home" }).click();
    await desktop(page).frameLocator(".window iframe").locator("textarea").waitFor();
    assert.equal(home.session, "auth:2");
  });

  await t.test("Home says so when it could not end the session", async () => {
    const { home, address, context } = await start(), page = await openDesktop(context, address);
    home.unreachable = true;
    await lockScreen(page);
    await page.getByRole("heading", { name: "Home did not lock" }).waitFor();
    assert.equal(await page.evaluate(() => Boolean(document.elementFromPoint(innerWidth / 2, 40).closest("#shell-host-recovery"))), true,
      "the message covers the desktop");
    assert.equal(await picture(page).isVisible(), false, "the sign-in picture would say that Home is locked");
  });
});
