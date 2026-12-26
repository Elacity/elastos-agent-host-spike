#!/usr/bin/env node
// After a Home update only System reloads itself; the Home page, the shell and
// open windows keep the code they loaded. This runs the real Home page and
// Desktop shell: while an update is on its way one bar says that Home restarts
// soon, and when the Runtime comes back on another version the bar asks
// for a reload and its Reload button reloads the page. The bar stays away on
// the first load, after a restart on the same version, while a Home sheet is
// shown and when the person is signed out. It then runs the real System: the
// update finishing reloads System, which says to reload Home.
// Screenshots: HOME_UPDATE_RELOAD_SCREENSHOTS=<dir> writes reload-bar-desktop.png
// and reload-bar-phone.png there.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer }
  from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { pressTopPageControl } from "./lib/home-top-page-press.mjs";

const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
const screenshots = process.env.HOME_UPDATE_RELOAD_SCREENSHOTS || "";
const BAR_TEXT = "Home was updated. Reload to finish.";
const SOON_TEXT = "Home restarts soon for an update. Save your work.";
const principal = "did:elastos:fixture-update-reload";

// What the Runtime serves now; a "restart" drops every open event stream.
const runtime = { version: "0.8.0", signedIn: true, restartIsComing: false };
let publishers = [{ did: "did:key:fixture-publisher", fingerprint: "0123-4567-89ab-cdef" }];
const counts = { page: 0, summary: 0 };
const streams = new Set();
const errors = [];

const summary = () => ({
  home: { route: "/apps/home/", attach_kind: "iframe" },
  app: { id: "home", route: "/apps/home/" },
  identity: {
    device_did: null,
    profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
  },
  authority: runtime.signedIn
    ? { signed_in: true, principal_id: principal, session_id: "fixture-session", proof_binding_id: "fixture-proof", wallet_connected: false }
    : { signed_in: false },
  browser_state: {
    schema: "elastos.home.browser-state/v1", principal_id: principal, localhost_root: "localhost://fixture",
    layout: null, recent_targets: [], session: { browser_context_id: "", root_shell: "home-gui", windows: [] },
  },
  active_shell: {
    schema: "elastos.home.active-shell/v1", active: "home-gui",
    candidates: [{ name: "home-gui", title: "Desktop", description: "Fixture Desktop", route: "/apps/home-gui/",
      role: "shell", trust_state: "trusted", launchable: true }],
  },
  appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false }),
  runtime: { running: true, kind: "local", version: runtime.version, api_url: null, pid: null, running_capsules: [], note: null,
    ...(runtime.restartIsComing ? { restart_is_coming: true } : {}) },
  site: { staged: false, root_uri: "", path: "", active_release: null, active_channel: null, active_bundle_cid: null, release_count: 0 },
  room: {
    room_slug: "fixture", title: "", member_count: 0, active_member_count: 0, pending_count: 0, active_session_count: 0,
    latest_request_name: null, latest_request_device: null, local_runtime_did: null, local_runtime_role: null,
    canonical_hosted_guest_url: null, ephemeral_hosted_guest_url: null,
    browser_access_allowed: true, browser_access_block_reason: null, pending_requests: [], active_sessions: [],
  },
  people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
  services: {
    schema: "elastos.runtime.services/v1", local_offer_count: 0, remote_offer_count: 0,
    available_local_offer_count: 0, available_remote_offer_count: 0, local_offers: [], remote_offers: [],
    available_local_offers: [], available_remote_offers: [], grant_model: "principal_scoped_provider_grant",
    carrier_contract: "", capsule_contract: "",
  },
  notifications: { unread_count: 0, attention_count: 0, entries: [] },
  desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
  capsule_catalog: {
    schema: "elastos.capsules.catalog/v1", capsules: [],
    counts: { total: 0, installed: 0, launchable: 0, interfaces: 0, methods: 0, apps: 0, viewers: 0, providers: 0, content: 0, shell: 0 },
    policy: { install_state: "", install_note: "", payment_state: "", payment_note: "", drm_state: "", drm_note: "" },
  },
  capsule_interfaces: {
    schema: "elastos.capsules.interfaces/v1", interfaces: [],
    counts: { capsules: 0, interfaces: 0, methods: 0, executable_methods: 0 },
    policy: { descriptor_state: "", descriptor_note: "", invocation_state: "", invocation_note: "" },
  },
  targets: [["documents", "Documents"], ["chat-room", "Chat"], ["library", "Library"], ["system", "System"]]
    .map(([target, title]) => ({ target, title, description: title, role: "app", target_kind: "app", attach_kind: "iframe" })),
});

// The Desktop shell is an opaque-sandboxed frame, so its module loads are CORS requests.
const HEADERS = { "access-control-allow-origin": "*", "cache-control": "no-store" };
const json = (res, value, status = 200) => {
  res.writeHead(status, { ...HEADERS, "content-type": "application/json" });
  res.end(JSON.stringify(value));
};

async function api(req, res, url) {
  const route = `${req.method} ${url.pathname}`;
  if (req.method === "OPTIONS") {
    res.writeHead(204, { ...HEADERS, "access-control-allow-headers": "content-type,x-elastos-home-token",
      "access-control-allow-methods": "GET,POST,OPTIONS" });
    res.end();
    return;
  }
  // As Runtime answers: a refresh without its person and session counts as another person,
  // and Home then drops a window that is just opening.
  if (route === "POST /api/auth/sessions/refresh") return json(res, { home_token: "fixture-home-token",
    principal_id: principal, session_id: "fixture-session", proof_binding_id: "fixture-proof" });
  // No admin passkey here, so Home does not ask for its passphrase.
  if (route === "GET /api/auth/passkeys") return json(res, { passkeys: [] });
  if (route === "GET /api/apps/home/summary") { counts.summary += 1; return json(res, summary()); }
  if (route === "POST /api/apps/home/runtime/ensure") return json(res, { running: true });
  if (route === "GET /api/apps/home/events") {
    return json(res, { schema: "elastos.home.events/v1", cursor: "fixture-cursor", events: [], retry_after_ms: 60_000 });
  }
  if (route === "GET /api/apps/home/events/stream") {
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
    res.write(": open\n\n");
    streams.add(res);
    res.on("close", () => streams.delete(res));
    return;
  }
  if (route === "POST /api/apps/home/launch") {
    const input = JSON.parse(await body(req) || "{}");
    assert.equal(input.target, "home-gui", "only the Desktop shell launches here");
    const query = new URLSearchParams({ ...input.query, home_origin: String(input.query?.home_origin || "") });
    return json(res, { target: "home-gui", title: "Desktop", attach_kind: "iframe", launch_status: "launched",
      route: `/apps/home-gui/?${query}#home_token=fixture-shell-token` });
  }
  if (route === "POST /api/apps/home/state") { await body(req); return json(res, { saved: true }); }
  // Home asks for terminals waiting on a passkey approval (P2-4 slice 3); this fixture has none.
  if (route === "POST /api/home/cli-mint/waiting") {
    await body(req);
    return json(res, { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] });
  }
  if (route === "POST /api/home/publisher-trust/waiting") {
    await body(req);
    return json(res, { requests: [], trusted_publishers: publishers });
  }
  if (route === "POST /api/home/publisher-trust/revoke") {
    const input = JSON.parse(await body(req));
    assert.equal(input.did, publishers[0].did);
    publishers = [];
    return json(res, { revoked: input.did });
  }
  throw new Error(`Unexpected API request: ${route}`);
}

async function body(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks).toString("utf8");
}

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp", ".woff2": "font/woff2", ".json": "application/json",
  ".webmanifest": "application/manifest+json" };

const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://fixture");
  try {
    if (url.pathname.startsWith("/api/")) { await api(req, res, url); return; }
    if (url.pathname === "/favicon.ico") { res.writeHead(204); res.end(); return; }
    const match = url.pathname.match(/^\/apps\/(home|home-gui)\/(.*)$/);
    assert.ok(match, `Unexpected asset: ${url.pathname}`);
    const base = join(root, "capsules", match[1], "browser");
    const path = resolve(base, decodeURIComponent(match[2]) || "index.html");
    assert.ok(path.startsWith(`${base}${sep}`), `Asset outside its capsule: ${url.pathname}`);
    if (match[1] === "home" && !match[2]) counts.page += 1;
    res.writeHead(200, { ...HEADERS, "content-type": TYPES[extname(path)] || "application/octet-stream" });
    res.end(await readFile(path));
  } catch (error) {
    errors.push(String(error?.message || error));
    if (!res.headersSent) json(res, { error: "fixture failure" }, 500);
    else res.end();
  }
});

// The Runtime restarts (as after an update) on `version`: open event streams
// drop, and Home reconnects and reads the summary again.
async function restart(page, version, { signedIn = true } = {}) {
  Object.assign(runtime, { version, signedIn, restartIsComing: false });
  const before = counts.summary;
  for (const stream of streams) stream.destroy();
  await waitUntil(() => counts.summary > before, `Home read the summary after the restart on ${version}`);
  // Let the host apply the summary it just read.
  await page.waitForTimeout(300);
}

// The update moved on: Home hears it on its open event stream.
let phases = 0;
async function updateIsComing(restartIsComing) {
  Object.assign(runtime, { restartIsComing });
  const before = counts.summary;
  const payload = { schema: "elastos.home.events/v1", cursor: `phase-${phases += 1}`, keepalive: false,
    retry_after_ms: 60_000, events: [{ scope: "home", kind: "home.summary.changed" }] };
  for (const stream of streams) stream.write(`event: runtime-events\ndata: ${JSON.stringify(payload)}\n\n`);
  await waitUntil(() => counts.summary > before, "Home read the summary after the update moved on");
}

async function assertRestartNotice(page, label) {
  await page.waitForFunction((text) => {
    const node = document.querySelector("#home-update-bar");
    return node && !node.hidden && node.querySelector("p").textContent === text;
  }, SOON_TEXT, { timeout: 10_000 });
  assert.equal(await bar(page).isVisible(), true, `${label}: the notice shows`);
  assert.deepEqual(await bar(page).getByRole("button").allTextContents(), [], `${label}: no button`);
  const box = await bar(page).boundingBox();
  const viewport = page.viewportSize();
  assert.ok(box.x >= 0 && box.x + box.width <= viewport.width, `${label}: the notice fits ${JSON.stringify({ box, viewport })}`);
}

async function waitUntil(check, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  while (!(await check())) {
    assert.deepEqual(errors, [], label);
    if (Date.now() > deadline) throw new Error(`Timed out: ${label}`);
    await new Promise((done) => setTimeout(done, 50));
  }
}

async function openHome(browser, origin, options) {
  const context = await browser.newContext(options);
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(`page: ${error}`));
  await page.goto(`${origin}/apps/home/`);
  await homeStands(page);
  await waitUntil(() => streams.size > 0, "Home opened its event stream");
  return page;
}

// Home puts its own cards away until its Desktop is ready, so a card shown before that goes again.
async function homeStands(page) {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.querySelector("#active-shell-frame")?.hidden === false, null, { timeout: 15_000 });
  const shell = () => page.frames().find((frame) => frame.url().includes("/apps/home-gui/"));
  await waitUntil(() => shell(), "Home mounted the Desktop shell");
  await shell().waitForFunction(() => document.body?.dataset.homeStatus === "ready", null, { timeout: 15_000 });
}

const bar = (page) => page.locator("#home-update-bar");

async function assertNoBar(page, label) {
  assert.equal(await bar(page).isVisible(), false, label);
}

async function assertOneBar(page, label) {
  await bar(page).waitFor({ state: "visible" });
  assert.equal(await page.locator("#home-update-bar").count(), 1, `${label}: one bar`);
  assert.equal(await bar(page).isVisible(), true, `${label}: the bar shows`);
  assert.equal((await bar(page).locator("p").textContent()).trim(), BAR_TEXT, label);
  assert.deepEqual(await bar(page).getByRole("button").allTextContents(), ["Reload"], `${label}: one Reload button`);
  const box = await bar(page).boundingBox();
  const viewport = page.viewportSize();
  assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= viewport.width && box.y + box.height <= viewport.height,
    `${label}: the bar fits the screen ${JSON.stringify({ box, viewport })}`);
  // The shell frame fills the page, so its boxes share the page's coordinates.
  const shell = page.frameLocator("#active-shell-frame");
  for (const chrome of ["header.toolbar", "footer.taskbar"]) {
    const other = await shell.locator(chrome).boundingBox();
    if (!other) continue;
    const apart = box.y + box.height <= other.y || other.y + other.height <= box.y
      || box.x + box.width <= other.x || other.x + other.width <= box.x;
    assert.ok(apart, `${label}: the bar leaves ${chrome} uncovered ${JSON.stringify({ box, other })}`);
  }
}

// This row uses the real Home host, active Desktop iframe and stylesheet.
// Visibility alone misses a covered button, so also test the actual hit target.
async function assertPublisherApprovals(page) {
  publishers = [{ did: "did:key:fixture-publisher", fingerprint: "0123-4567-89ab-cdef" }];
  await page.reload();
  await homeStands(page);
  const manage = page.locator("#home-publisher-trust-manage");
  const panel = page.locator("#home-publisher-trust-prompt");
  async function reachable() {
    await manage.waitFor({ state: "visible" });
    assert.equal(await panel.isVisible(), false);
    assert.equal(await manage.evaluate((node) => {
      const rect = node.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && rect.left >= 0 && rect.top >= 0
        && rect.right <= innerWidth && rect.bottom <= innerHeight
        && node.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
    }), true, "Publisher approvals receives the pointer above the active shell");
  }
  await reachable();
  await manage.click();
  await panel.waitFor({ state: "visible" });
  await panel.getByRole("button", { name: "Close", exact: true }).click();
  await reachable();
  await page.reload();
  await homeStands(page);
  await reachable();
  for (const overlay of ["#home-unlock", "#shell-host-recovery", "#home-link-prompt"]) {
    const sheet = page.locator(overlay);
    await sheet.evaluate((node) => { node.hidden = false; });
    assert.equal(await manage.isVisible(), false, `Publisher approvals gives way to ${overlay}`);
    await sheet.evaluate((node) => { node.hidden = true; });
    await reachable();
  }
  await manage.click();
  await panel.getByRole("button", { name: "Undo approval", exact: true }).click();
  await panel.locator("#home-publisher-trust-status").filter({ hasText: "Publisher approval removed." }).waitFor();
  await panel.getByRole("button", { name: "Close", exact: true }).click();
  assert.equal(await page.locator("#home-publisher-trust-status").textContent(), "");
  assert.equal(await panel.isVisible(), false);
  assert.deepEqual(publishers, []);
}

let browser, stage = "launch";
let systemFixture = null;
try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const origin = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });

  stage = "first load";
  const page = await openHome(browser, origin, { viewport: { width: 1280, height: 800 } });
  await assertNoBar(page, "no bar on the first load");

  stage = "publisher approvals above the active shell";
  await assertPublisherApprovals(page);

  stage = "restart on the same version";
  await restart(page, "0.8.0");
  await assertNoBar(page, "no bar after a restart on the same version");

  stage = "first start after an update, before the second one";
  await restart(page, null);
  await assertNoBar(page, "no bar while Home names no version");

  stage = "an update on its way";
  await updateIsComing(true);
  await assertRestartNotice(page, "while an update is on its way");
  if (screenshots) await page.screenshot({ path: join(screenshots, "restart-notice-desktop.png") });
  await updateIsComing(false);
  await page.waitForFunction(() => document.querySelector("#home-update-bar").hidden, null, { timeout: 10_000 });
  await updateIsComing(true);
  await assertRestartNotice(page, "another update on its way");

  stage = "restart on a new version";
  await restart(page, "0.8.1");
  await assertOneBar(page, "after the update");
  if (screenshots) await page.screenshot({ path: join(screenshots, "reload-bar-desktop.png") });
  await restart(page, "0.8.1");
  await assertOneBar(page, "after another reconnect");

  stage = "a Home sheet on screen";
  for (const sheet of ["#home-link-prompt", "#home-clipboard-prompt"]) {
    await page.locator(sheet).evaluate((node) => { node.hidden = false; });
    await assertNoBar(page, `the bar gives way to ${sheet}`);
    await page.locator(sheet).evaluate((node) => { node.hidden = true; });
    await assertOneBar(page, `after ${sheet} closes`);
  }

  stage = "Reload";
  const pagesBefore = counts.page;
  await page.evaluate(() => { window.__beforeReload = true; });
  // The bar is drawn over the shell frame and has just come back from under a
  // sheet: the helper sees the pointer reach Home's page before the press.
  await pressTopPageControl(bar(page).getByRole("button", { name: "Reload" }), { label: "Reload on the update bar" });
  await page.waitForFunction(() => window.__beforeReload !== true && document.body?.dataset.homeStatus === "ready",
    null, { timeout: 15_000 });
  assert.equal(counts.page, pagesBefore + 1, "Reload loads the Home page again");
  await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.hidden === false, null, { timeout: 15_000 });
  await assertNoBar(page, "no bar once the page runs the updated code");

  stage = "signed out";
  await restart(page, "0.8.2", { signedIn: false });
  await assertNoBar(page, "no bar while signed out");
  await page.context().close();

  stage = "phone";
  Object.assign(runtime, { version: "0.8.0", signedIn: true, restartIsComing: false });
  const phone = await openHome(browser, origin,
    { viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
  await assertNoBar(phone, "no bar on the first phone load");
  await assertPublisherApprovals(phone);
  await updateIsComing(true);
  await assertRestartNotice(phone, "phone while an update is on its way");
  if (screenshots) await phone.screenshot({ path: join(screenshots, "restart-notice-phone.png") });
  await restart(phone, "0.8.1");
  await assertOneBar(phone, "phone after the update");
  if (screenshots) await phone.screenshot({ path: join(screenshots, "reload-bar-phone.png") });
  await phone.context().close();

  stage = "System after its update";
  const controller = { id: "a".repeat(32), current_version: "0.8.0", new_version: "0.8.1" };
  let updatePhase = "restarting";
  let startNeeded = null;
  systemFixture = await startSystemFixtureServer({
    title: "System update reload fixture",
    async onApiRequest({ response, url }) {
      if (url.pathname !== "/api/apps/system/summary") return false;
      const done = updatePhase === "updated";
      jsonResponse(response, {
        ...makeSystemSummary(makeAppearanceRecord()),
        runtime_update: {
          configured: true, available: false, can_apply: false, current_version: done ? "0.8.1" : "0.8.0",
          start_needed: startNeeded,
          // What Home found when it last looked, as the running Home says it (update_account_view).
          message: done ? "Home is up to date." : "Checking for updates.",
          controller: { ...controller, phase: updatePhase, message: done ? "Home is up to date." : "Restarting." },
        },
      });
      return true;
    },
  });
  const systemPage = await (await browser.newContext({ viewport: { width: 1100, height: 760 } })).newPage();
  systemPage.on("pageerror", (error) => errors.push(`System page: ${error}`));
  await systemPage.goto(`${systemFixture.baseUrl}/fixture?settings=about`);
  const system = systemPage.frameLocator("#system-frame");
  const status = system.locator("#runtime-update-status");
  await status.filter({ hasText: "Restarting to finish the update." }).waitFor({ timeout: 10_000 });
  // The restarted Home answers on the new version: System reloads itself.
  updatePhase = "updated";
  await status.filter({ hasText: "Updated to 0.8.1. Reload Home to finish." }).waitFor({ timeout: 15_000 });
  // Opened again (a new navigation), System just reports the result.
  await systemPage.reload();
  await status.filter({ hasText: "Home is up to date." }).waitFor({ timeout: 10_000 });
  // Home repaired its apps too late for a second start: System says what is left to do.
  startNeeded = "Home repaired its apps late. Stop Home and start it again to use them.";
  await status.filter({ hasText: startNeeded }).waitFor({ timeout: 10_000 });

  assert.deepEqual(errors, []);
  assert.deepEqual(systemFixture.requestFailures, []);
  await systemFixture.close();

  stage = "System opened while Home finishes the update";
  // Home's first start holds the summary, then Home is away, then its second start answers.
  let home = "finishing";
  const accountReads = [];
  systemFixture = await startSystemFixtureServer({
    title: "System opened during an update",
    async onApiRequest({ response, url }) {
      if (url.pathname === "/api/auth/passkeys") accountReads.push(home);
      if (home === "away") { response.destroy(); return true; }
      if (url.pathname !== "/api/apps/system/summary") return false;
      // Home refuses an ended session without letting this window read the answer.
      if (home === "refusing") { response.writeHead(403); response.end(); return true; }
      if (home === "ready") { jsonResponse(response, makeSystemSummary(makeAppearanceRecord())); return true; }
      response.writeHead(503, HEADERS);
      response.end("Home is finishing the update.");
      return true;
    },
  });
  await systemPage.goto(`${systemFixture.baseUrl}/fixture?settings=account`);
  const notice = system.locator(".system-error");
  await notice.filter({ hasText: "Home is finishing the update. System opens when Home is ready." }).waitFor({ timeout: 10_000 });
  home = "away";
  await new Promise((done) => setTimeout(done, 3_000));
  assert.equal(await notice.isVisible(), true, "System gave up while Home was away");
  assert.deepEqual(accountReads, []);
  assert.equal(await system.locator('[data-field="community-status"]').filter({ hasText: "unavailable" }).count(), 0);
  home = "ready";
  await system.locator("#account-list").filter({ hasNotText: "Loading sign-in methods" }).waitFor({ timeout: 10_000 });
  await notice.waitFor({ state: "hidden", timeout: 10_000 });
  assert.ok(accountReads.includes("ready"), "System did not load the accounts after the update");

  stage = "session ended while Home finishes the update";
  home = "finishing";
  await systemPage.reload();
  await notice.filter({ hasText: "Home is finishing the update." }).waitFor({ timeout: 10_000 });
  home = "refusing";
  await notice.filter({ hasText: "System could not be loaded." }).waitFor({ timeout: 20_000 });
  // Longer than one poll: a System that did not start asks no more.
  await new Promise((done) => setTimeout(done, 6_000));
  assert.equal(await system.locator('[data-field="community-status"]').filter({ hasText: "unavailable" }).count(), 0);
  assert.deepEqual(errors, []);
  assert.deepEqual(systemFixture.requestFailures, []);
  console.log("PASS Home update reload: a notice while an update is on its way, one Reload bar after a version change (not on first load, same version, under a sheet or signed out), Reload reloads Home; System reloaded by its update says to reload Home");
} catch (error) {
  console.error(`Home update reload smoke failed at ${stage}`);
  console.error(JSON.stringify({ errors, failures: systemFixture?.requestFailures || [] }, null, 1));
  throw error;
} finally {
  await browser?.close();
  await systemFixture?.close();
  for (const stream of streams) stream.destroy();
  server.close();
}
