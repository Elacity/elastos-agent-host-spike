#!/usr/bin/env node
// The person's own picture behind the desktop. Browser fixture, not installed
// Runtime proof: Home's page and the desktop are the product's; the server models
// the gateway's actor checks, SameSite and isolation headers. home-desk-page.test.mjs
// has the page's part for a picture that comes late or belongs to somebody else.
import { realDesktop } from "./lib/home-desk-server.mjs";
import { readFile } from "node:fs/promises";
import { extname, resolve, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, untilPageSays } from "./product-smoke-browser.mjs";
import { chromium, makeSystemSummary, inertSystemApiResponse } from "./system-uiux-fixture.mjs";
import assert from "node:assert/strict";
import { pageFolder } from "./lib/app-page-folder.mjs";

const repo = fileURLToPath(new URL("../", import.meta.url));
const principalRoot = "localhost://Users/fixture";
const TITLES = { system: "System", library: "Library" };
const records = new Map();
const tokens = new Map();
const reads = [];
const errors = [];
let serial = 0;
let now = 0;
const hour = 3600;
const sessionIdentity = (actor) => ({
  principal_id: actor, session_id: `fixture-session-${actor}`, proof_binding_id: `fixture-proof-${actor}`,
});
let delayRead = null;
let completedReads = 0;
let summaries = 0;
let refuseReads = false;
const imageKey = (actor) => records.has(actor)
  ? `/api/apps/home/appearance/background-image?scope=${actor}&v=${records.get(actor).version}` : null;
function homeSummary(actor) {
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/apps/home/" },
    identity: {
      device_did: null,
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
    },
    authority: { signed_in: true, ...sessionIdentity(actor), wallet_connected: false },
    browser_state: {
      schema: "elastos.home.browser-state/v1", principal_id: actor, localhost_root: principalRoot, layout: null, recent_targets: [],
      session: { browser_context_id: "browser:00112233445566778899aabbccddeeff", root_shell: "home-desk", windows: [] },
    },
    active_shell: {
      schema: "elastos.home.active-shell/v1", active: "home-desk",
      candidates: [{ name: "home-desk", title: "Desktop", description: "Fixture Desktop", route: "/apps/home/gui/", role: "shell", trust_state: "trusted", launchable: true }],
    },
    appearance: {
      schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff", dock_auto_hide: false, sounds: false,
      focus_mode: false, background_image_url: imageKey(actor), background_overlay_enabled: true, background_overlay_opacity: 0.55,
    },
    runtime: { running: true, kind: "local", version: null, api_url: null, pid: null, running_capsules: [], note: null },
    site: { staged: false, root_uri: "", path: "", active_release: null, active_channel: null, active_bundle_cid: null, release_count: 0 },
    room: {
      room_slug: "fixture", title: "", member_count: 0, active_member_count: 0, pending_count: 0, active_session_count: 0, latest_request_name: null,
      latest_request_device: null, local_runtime_did: null, local_runtime_role: null, canonical_hosted_guest_url: null, ephemeral_hosted_guest_url: null,
      browser_access_allowed: true, browser_access_block_reason: null, pending_requests: [], active_sessions: [],
    },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: {
      schema: "elastos.runtime.services/v1", local_offer_count: 0, remote_offer_count: 0, available_local_offer_count: 0, available_remote_offer_count: 0,
      local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [], grant_model: "principal_scoped_provider_grant",
      carrier_contract: "", capsule_contract: "",
    },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: `${principalRoot}/Desktop`, objects: [], stale: false },
    capsule_catalog: {
      schema: "elastos.capsules.catalog/v1", capsules: [],
      counts: { total: 0, installed: 0, launchable: 0, interfaces: 0, methods: 0, apps: 0, viewers: 0, providers: 0, content: 0, shell: 0 },
      policy: { install_state: "signed-app-install-pending", install_note: "", payment_state: "provider-rail-required", payment_note: "", drm_state: "provider-rail-required", drm_note: "" },
    },
    capsule_interfaces: {
      schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: { capsules: 0, interfaces: 0, methods: 0, executable_methods: 0 },
      policy: { descriptor_state: "manifest-declared", descriptor_note: "", invocation_state: "runtime-gated", invocation_note: "" },
    },
    // As the gateway lists them: Archive is launchable but not a Home target.
    targets: ["system", "library"].map((target) => ({
      target, title: TITLES[target], description: "", role: "app", target_kind: "app", attach_kind: "screen", route: "",
    })),
  };
}

function headers(req, extra = {}) {
  return { "cache-control": "no-store", "cross-origin-opener-policy": "same-origin",
    "cross-origin-embedder-policy": "require-corp",
    ...(req.headers.origin === "null" ? { "access-control-allow-origin": "null" } : {}), ...extra };
}
function send(req, res, status, body, extra = {}) {
  res.writeHead(status, headers(req, extra)); res.end(body);
}
function json(req, res, body, status = 200) {
  send(req, res, status, JSON.stringify(body), { "content-type": "application/json" });
}
async function body(req) {
  const chunks = []; for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks);
}
const server = realDesktop.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, `http://${req.headers.host}`);
    const cookieActor = /fixture-session=(admin|guest)/.exec(req.headers.cookie || "")?.[1];
    const token = tokens.get(req.headers["x-elastos-home-token"]);
    const actor = token?.actor || cookieActor;
    if (req.method === "OPTIONS") return send(req, res, 204, "", {
      "access-control-allow-methods": "GET,POST,DELETE,OPTIONS",
      "access-control-allow-headers": "content-type,x-elastos-home-token",
    });
    if (url.pathname === "/api/auth/sessions/refresh") {
      const homeToken = `home-${cookieActor}-${++serial}`;
      tokens.set(homeToken, { actor: cookieActor, target: "home", expires: now + 12 * hour });
      return json(req, res, { home_token: homeToken, ...sessionIdentity(cookieActor) });
    }
    if (url.pathname === "/api/apps/home/summary") {
      res.on("finish", () => { summaries += 1; });
      return json(req, res, homeSummary(actor));
    }
    if (url.pathname === "/api/apps/home/runtime/ensure") return json(req, res, { ready: true });
    if (url.pathname === "/api/apps/home/events/stream") {
      res.writeHead(200, headers(req, { "content-type": "text/event-stream" })); res.write(": fixture\n\n"); return;
    }
    if (url.pathname === "/api/apps/home/events") return json(req, res, { events: [], cursor: "" });
    if (url.pathname === "/api/apps/home/state") return json(req, res, { saved: true });
    if (url.pathname === "/api/apps/home/launch") {
      const { target, query = {} } = JSON.parse(await body(req));
      assert.equal(token?.target, "home");
      assert.equal(target, "system", "only System opens here");
      const launch = `${actor}-${target}-${++serial}`;
      tokens.set(launch, { actor, target });
      return json(req, res, { target, title: TITLES[target], attach_kind: "settings", launch_status: "launched",
        route: "", app: target, window: 0, app_token: launch, query });
    }
    if (url.pathname === "/api/apps/home/appearance/background-image") {
      const allowed = (req.headers["x-elastos-home-token"]
        ? token?.target === "home" && token.actor === cookieActor && token.expires > now
        : cookieActor)
        && req.headers["sec-fetch-site"] === "same-origin"
        && (!req.headers.origin || req.headers.origin === url.origin)
        && (!req.headers.referer || new URL(req.headers.referer).origin === url.origin);
      const record = records.get(actor);
      const status = !allowed || refuseReads ? 403 : record ? 200 : 404;
      reads.push({ actor, status, target: token?.target || "cookie-or-none",
        site: req.headers["sec-fetch-site"], origin: req.headers.origin || "", cookie: !!cookieActor, cookieActor });
      const wait = delayRead; delayRead = null;
      if (wait) await wait;
      completedReads += 1;
      return send(req, res, status, status === 200 ? record.bytes : "Image unavailable", {
        "content-type": status === 200 ? record.type : "text/plain",
        "cross-origin-resource-policy": "cross-origin", "x-content-type-options": "nosniff",
      });
    }
    if (url.pathname === "/api/apps/system/appearance/background-image") {
      if (token?.target !== "system") return json(req, res, { error: "System authority required" }, 403);
      if (req.method === "POST") records.set(actor, { bytes: await body(req), type: req.headers["content-type"], version: ++serial });
      else if (req.method === "DELETE") records.delete(actor);
      else return json(req, res, {}, 405);
      return json(req, res, homeSummary(actor).appearance);
    }
    if (url.pathname === "/api/apps/system/summary") {
      const summary = makeSystemSummary(homeSummary(actor).appearance);
      summary.access.role = actor === "guest" ? "guest" : "admin";
      return json(req, res, summary);
    }
    const inert = inertSystemApiResponse(url.pathname);
    if (inert !== null) return json(req, res, inert);
    if (url.pathname.startsWith("/api/")) return json(req, res, { error: "fixture route missing" }, 404);
    const match = url.pathname.match(/^\/apps\/(home)\/(.*)$/);
    if (!match) return send(req, res, 404, "missing");
    const root = resolve(repo, pageFolder(match[1]));
    const path = resolve(root, match[2] || "index.html");
    assert.ok(!relative(root, path).startsWith(".."));
    const bytes = await readFile(path);
    const mime = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
      ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp", ".woff2": "font/woff2" }[extname(path)];
    send(req, res, 200, bytes, { "content-type": mime || "application/octet-stream", "cross-origin-resource-policy": "cross-origin" });
  } catch (error) { errors.push(String(error.stack || error)); if (!res.headersSent) json(req, res, { error: String(error) }, 500); else res.end(); }
});
await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
const origin = `http://127.0.0.1:${server.address().port}`;
let browser;
try {
  browser = await chromium.launch({ headless: true,
    ...productSmokeLaunchOptions(),
    ...(process.env.ELASTOS_BROWSER_EXECUTABLE ? { executablePath: process.env.ELASTOS_BROWSER_EXECUTABLE } : {}),
    args: ["--no-first-run", "--disable-extensions", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"] });
  async function open(actor) {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    await context.addCookies([{ name: "fixture-session", value: actor, url: origin, sameSite: "Strict", httpOnly: true }]);
    await context.addInitScript(() => {
      const create = URL.createObjectURL.bind(URL), revoke = URL.revokeObjectURL.bind(URL);
      window.imageUrls = new Set();
      URL.createObjectURL = (blob) => { const url = create(blob); window.imageUrls.add(url); return url; };
      URL.revokeObjectURL = (url) => { window.imageUrls.delete(url); revoke(url); };
    });
    const page = await context.newPage();
    page.on("pageerror", (error) => console.error("PAGE", String(error)));
    await page.goto(`${origin}/apps/home/`);
    await stands(page);
    // Home's own page for System, as a window of the desktop.
    async function system() {
      await page.evaluate(() => window.postMessage({ type: "home:open-target", target: "system", query: { settings: "personalization" } }, location.origin));
      await page.locator('section.window[data-target="system"] #open-appearance:not(:disabled)').waitFor({ state: "attached" });
    }
    return { page, context, actor, system };
  }
  const stands = (page) => page.locator('body[data-home-status="ready"] #desktop').waitFor();
  async function waitFor(fn) {
    for (let i = 0; i < 200; i++) { const result = await fn(); if (result) return result; await new Promise((r) => setTimeout(r, 50)); }
    throw new Error(`Timed out; reads=${JSON.stringify(reads)} errors=${JSON.stringify(errors)}`);
  }
  const admin = await open("admin");
  const adminReadCount = () => reads.filter((read) => read.cookieActor === "admin").length;
  await admin.system();
  // A real PNG generated by Chromium, saved with System's right.
  async function png(color) {
    return Buffer.from(await admin.page.evaluate((fill) => {
      const c = document.createElement("canvas"); c.width = c.height = 8;
      const ctx = c.getContext("2d"); ctx.fillStyle = fill; ctx.fillRect(0, 0, 8, 8);
      return c.toDataURL("image/png").split(",")[1];
    }, color), "base64");
  }
  const red = await png("#e02030"), blue = await png("#2050e0");
  const rightOf = (who, target) => [...tokens].reverse().find(([, value]) => value.actor === who.actor && value.target === target)[0];
  // Home looks at its news, as when System says that something changed.
  const look = ({ page }) => page.evaluate(() => { document.dispatchEvent(new Event("visibilitychange")); });
  async function save(who, method, bytes) {
    const status = await who.page.evaluate(async ({ homeToken, method, bytes }) => (await fetch("/api/apps/system/appearance/background-image", { method,
      headers: { "x-elastos-home-token": homeToken, ...(bytes && { "content-type": "image/png" }) },
      body: bytes && new Uint8Array(bytes) })).status, { homeToken: rightOf(who, "system"), method, bytes: bytes && [...bytes] });
    assert.equal(status, 200);
    await look(who);
  }
  const upload = (who, bytes) => save(who, "POST", bytes);
  const reset = (who) => save(who, "DELETE");
  const pictures = ({ page }) => page.evaluate(() => getComputedStyle(document.querySelector(".desktop-backdrop")).backgroundImage.includes("blob:"));
  async function shows({ page, actor }, picture) {
    const address = await untilPageSays(`${actor}: the picture stands on the desktop`, () => page.evaluate(async (expected) => {
      const css = getComputedStyle(document.querySelector(".desktop-backdrop")).backgroundImage;
      if (!css.includes("blob:")) return false;
      const image = new Image(); image.src = css.match(/url\("?(blob:[^"\)]+)/)[1];
      try {
        await image.decode();
        const bytes = new Uint8Array(await (await fetch(image.src)).arrayBuffer());
        return image.naturalWidth === 8 && image.naturalHeight === 8
          && bytes.length === expected.length && bytes.every((v, i) => v === expected[i]) && image.src;
      } catch { return false; }
    }, [...picture]));
    const { live, css } = await page.evaluate(() => ({ live: [...window.imageUrls],
      css: getComputedStyle(document.querySelector(".desktop-backdrop")).backgroundImage }));
    assert.equal(live.length, 1, `${actor}: only the displayed picture stays live (${css})`);
    assert.equal(live[0], address, "the decoded picture owns the remaining URL");
    assert.ok(css.includes(address), "the picture is still on the desktop");
    return address;
  }
  await upload(admin, red);
  const first = await shows(admin, red);
  // Home has heard of the next picture, but has yet to receive its bytes.
  let releaseRead;
  delayRead = new Promise((resolve) => { releaseRead = resolve; });
  const beforeChange = adminReadCount();
  await upload(admin, blue);
  await waitFor(() => adminReadCount() > beforeChange);
  assert.equal(await shows(admin, red), first, "the previous picture stays in place while the next one loads");
  releaseRead();
  assert.notEqual(await shows(admin, blue), first, "the old URL was released");
  // Home renews its right before the first one ends, and the desktop stays open
  // past that end. A picture saved then still reaches it.
  const ending = rightOf(admin, "home");
  now = 11 * hour;
  await admin.page.evaluate(async (address) => (await import(address)).refreshHomeSession(),
    await admin.page.evaluate(() => performance.getEntriesByType("resource").find(({ name }) => name.includes("/shell-auth.js")).name));
  now = 12 * hour + 1;
  const reads403 = (page, homeToken) => page.evaluate(async (homeToken) => (await fetch("/api/apps/home/appearance/background-image", {
    headers: { "x-elastos-home-token": homeToken },
  })).status, homeToken);
  assert.equal(await reads403(admin.page, ending), 403);
  await upload(admin, red);
  await shows(admin, red);
  await upload(admin, blue);
  await shows(admin, blue);
  await admin.page.reload();
  await stands(admin.page);
  await shows(admin, blue);
  await admin.system();
  const guest = await open("guest");
  await guest.system();
  assert.equal(await pictures(guest), false);
  await upload(guest, red);
  await shows(guest, red);
  await shows(admin, blue);
  const guestRead = await guest.page.evaluate(async () => {
    const response = await fetch("/api/apps/home/appearance/background-image?scope=admin&v=1");
    return { status: response.status, bytes: [...new Uint8Array(await response.arrayBuffer())] };
  });
  assert.equal(guestRead.status, 200); assert.deepEqual(Buffer.from(guestRead.bytes), red);
  // System may save a picture. With its right nobody reads the one of the desktop.
  assert.equal(await reads403(admin.page, rightOf(admin, "system")), 403);
  if (process.env.WALLPAPER_PROOF_DIR) {
    await admin.page.screenshot({ path: `${process.env.WALLPAPER_PROOF_DIR}/admin.png` });
    await guest.page.screenshot({ path: `${process.env.WALLPAPER_PROOF_DIR}/guest.png` });
  }
  await reset(admin);
  await waitFor(async () => !await pictures(admin));
  assert.equal(await admin.page.evaluate(() => window.imageUrls.size), 0);
  await shows(guest, red);
  // Taken away while its bytes are still on the way: they do not bring it back.
  delayRead = new Promise((resolve) => { releaseRead = resolve; });
  const beforeDelay = reads.length;
  await upload(admin, red);
  await waitFor(() => reads.length > beforeDelay);
  const told = summaries;
  await reset(admin);
  await waitFor(() => summaries > told);
  await new Promise((resolve) => setTimeout(resolve, 200)); // The desktop hears the answer from Home.
  const completed = completedReads;
  releaseRead();
  await waitFor(() => completedReads > completed);
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(await pictures(admin), false);
  assert.equal(await admin.page.evaluate(() => window.imageUrls.size), 0);
  // A refused read leaves the standard picture, and Home's next news tries again.
  // That news can come by itself, so Home refuses until it is told otherwise.
  const beforeRefusal = reads.length;
  refuseReads = true;
  await upload(admin, blue);
  await waitFor(() => reads.length > beforeRefusal);
  await look(admin);
  await waitFor(() => reads.length > beforeRefusal + 1 && completedReads === reads.length);
  assert.ok(reads.slice(beforeRefusal).every(({ status }) => status === 403));
  assert.equal(await pictures(admin), false);
  refuseReads = false;
  await look(admin);
  await shows(admin, blue);
  assert.ok(adminReadCount() > 0 && reads.filter((r) => r.status === 200).every((r) => r.site === "same-origin"));
  assert.deepEqual(errors, []);
  console.log("PASS browser fixture: saved picture, decoded desktop bytes, replacement, reload, token renewal and end, guest isolation, delayed reset, refused read and retry");
  // Both people leave with the browser below. Chromium 147 on a Mac crashes when one of two contexts with such pictures closes.
} catch (error) {
  console.error("Fixture evidence", JSON.stringify({ reads, errors }));
  throw error;
} finally {
  await browser?.close();
  server.closeAllConnections();
  await new Promise((resolveClose) => server.close(resolveClose));
}
