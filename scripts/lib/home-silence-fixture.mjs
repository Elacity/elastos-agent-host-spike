// A Home that can fall silent, for browser tests: the real Home page and
// desktop with invented answers, at Home's own address /home/. `silent("closed")`
// closes the port, "asleep" takes questions and answers none, "between" lets
// somebody in front of Home answer 502 for it, and "" is a Home that works.
import { pageFolder } from "./app-page-folder.mjs";
import { realDesktop } from "./home-desk-server.mjs";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { makeAppearanceRecord } from "../system-uiux-fixture.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";

const root = resolve(fileURLToPath(new URL("../../", import.meta.url)));
const principal = "did:elastos:fixture-silence";
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp", ".woff2": "font/woff2", ".json": "application/json",
  ".webmanifest": "application/manifest+json" };
const HEADERS = { "access-control-allow-origin": "*", "cache-control": "no-store" };
// The name of a Home that another device opens. A real one has https; a
// browser counts this name as just as safe.
export const AWAY_HOST = "home.localhost";

export async function openBrowser() {
  const { chromium, devices } = requireProductSmokePlaywright();
  const options = productSmokeLaunchOptions();
  const browser = await chromium.launch({ ...options, headless: true });
  return { browser, phone: { ...devices["iPhone 13"], defaultBrowserType: undefined } };
}

export async function startHome({ version = "3.1.0", signedIn = true, replace = {} } = {}) {
  const home = { version, signedIn, replace, asked: [], errors: [], streams: new Set() };
  const sockets = new Set();
  let mode = "";
  const summary = () => ({
    home: { route: "/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/home/" },
    identity: { device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: home.signedIn
      ? { signed_in: true, principal_id: principal, session_id: "fixture-session", proof_binding_id: "fixture-proof", wallet_connected: false }
      : { signed_in: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: principal, localhost_root: "localhost://fixture",
      layout: null, recent_targets: [], session: { browser_context_id: "", root_shell: "home-gui", windows: [] } },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk",
      candidates: [{ name: "home-desk", title: "Desktop", description: "Fixture Desktop", route: "",
        role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false }),
    runtime: { running: true, kind: "local", version: home.version, api_url: null, pid: null, running_capsules: [], note: null },
    site: { staged: false, root_uri: "", path: "", active_release: null, active_channel: null, active_bundle_cid: null, release_count: 0 },
    room: { room_slug: "fixture", title: "", member_count: 0, active_member_count: 0, pending_count: 0, active_session_count: 0,
      latest_request_name: null, latest_request_device: null, local_runtime_did: null, local_runtime_role: null,
      canonical_hosted_guest_url: null, ephemeral_hosted_guest_url: null,
      browser_access_allowed: true, browser_access_block_reason: null, pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offer_count: 0, remote_offer_count: 0,
      available_local_offer_count: 0, available_remote_offer_count: 0, local_offers: [], remote_offers: [],
      available_local_offers: [], available_remote_offers: [], grant_model: "principal_scoped_provider_grant",
      carrier_contract: "", capsule_contract: "" },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [],
      counts: { total: 0, installed: 0, launchable: 0, interfaces: 0, methods: 0, apps: 0, viewers: 0, providers: 0, content: 0, shell: 0 },
      policy: { install_state: "", install_note: "", payment_state: "", payment_note: "", drm_state: "", drm_note: "" } },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [],
      counts: { capsules: 0, interfaces: 0, methods: 0, executable_methods: 0 },
      policy: { descriptor_state: "", descriptor_note: "", invocation_state: "", invocation_note: "" } },
    targets: [["documents", "Documents"], ["chat-room", "Chat"], ["library", "Library"], ["people", "People"], ["wallet", "Wallet"],
      ["marketplace", "Marketplace"], ["assistant", "Assistant"], ["system", "System"]]
      .map(([target, title]) => ({ target, title, description: title, role: "app", target_kind: "app", attach_kind: "iframe" })),
  });
  const json = (res, value, status = 200) => {
    res.writeHead(status, { ...HEADERS, "content-type": "application/json" });
    res.end(JSON.stringify(value));
  };
  const body = async (req) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    return Buffer.concat(chunks).toString("utf8");
  };
  async function api(req, res, url) {
    const route = `${req.method} ${url.pathname}`;
    if (req.method === "OPTIONS") {
      res.writeHead(204, { ...HEADERS, "access-control-allow-headers": "content-type,x-elastos-home-token",
        "access-control-allow-methods": "GET,POST,OPTIONS" });
      return res.end();
    }
    const sent = req.method === "POST" ? await body(req) : "";
    switch (route) {
      case "POST /api/auth/sessions/refresh":
        return home.signedIn ? json(res, { home_token: "fixture-home-token", principal_id: principal, session_id: "fixture-session",
          proof_binding_id: "fixture-proof" }) : json(res, { error: "sign in" }, 401);
      case "GET /api/auth/passkeys": return json(res, { passkeys: [] });
      case "GET /api/apps/home/summary": return json(res, summary());
      case "POST /api/apps/home/runtime/ensure": return json(res, { running: true });
      case "GET /api/apps/home/events":
        return json(res, { schema: "elastos.home.events/v1", cursor: "fixture-cursor", events: [], retry_after_ms: 60_000 });
      case "GET /api/apps/home/events/stream":
        res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
        res.write(": open\n\n");
        home.streams.add(res);
        res.on("close", () => home.streams.delete(res));
        return undefined;
      case "POST /api/apps/home/launch": {
        const input = JSON.parse(sent || "{}");
        const query = new URLSearchParams({ ...input.query, home_origin: String(input.query?.home_origin || "") });
        return json(res, { target: input.target, title: "Desktop", attach_kind: "iframe", launch_status: "launched",
          route: `/apps/${input.target}/?${query}#home_token=fixture-shell-token` });
      }
      case "POST /api/apps/home/state": return json(res, { saved: true });
      case "POST /api/home/cli-mint/waiting": return json(res, { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] });
      case "POST /api/home/publisher-trust/waiting": return json(res, { requests: [], trusted_publishers: [] });
      case "GET /api/auth/status": return json(res, {});
      default: return json(res, { error: `the fixture has no ${route}` }, 404);
    }
  }
  const server = realDesktop.createServer(async (req, res) => {
    const url = new URL(req.url, "http://fixture");
    if (mode === "asleep") return;
    if (mode === "between") {
      res.writeHead(502, { "content-type": "text/html" });
      res.end("<h1>502 Bad Gateway</h1>");
      return;
    }
    home.asked.push(`${req.method} ${url.pathname}`);
    try {
      if (url.pathname.startsWith("/api/")) return await api(req, res, url);
      const changed = home.replace[url.pathname];
      if (changed !== undefined) {
        res.writeHead(200, { ...HEADERS, "content-type": TYPES[extname(url.pathname)] || "text/html; charset=utf-8" });
        res.end(changed);
        return;
      }
      const match = url.pathname.match(/^\/(?:apps\/(home)|(home))\/(.*)$/);
      const base = match && resolve(root, pageFolder(match[1] || match[2]));
      const path = match && resolve(base, decodeURIComponent(match[3]) || "index.html");
      if (!path?.startsWith(`${base}${sep}`)) return json(res, { error: "not here" }, 404);
      const bytes = await readFile(path);
      res.writeHead(200, { ...HEADERS, "content-type": TYPES[extname(path)] || "application/octet-stream" });
      res.end(bytes);
    } catch (error) {
      if (error?.code === "ENOENT") return json(res, { error: "not here" }, 404);
      home.errors.push(String(error?.stack || error));
      if (!res.headersSent) json(res, { error: "fixture failure" }, 500);
      else res.end();
    }
  });
  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address();
  const hangUp = () => { for (const socket of sockets) socket.destroy(); };
  return Object.assign(home, {
    port,
    here: `http://localhost:${port}/home/`,
    away: `http://${AWAY_HOST}:${port}/home/`,
    // Home's last word on its event stream, as the Runtime sends it.
    leaves(reason) {
      for (const stream of home.streams) {
        stream.write(`event: home-leaving\ndata: ${JSON.stringify({ schema: "elastos.home.leaving/v1", reason })}\n\n`);
      }
    },
    async silent(next) {
      if (mode === "closed" && next !== "closed") {
        server.listen(port, "127.0.0.1");
        await once(server, "listening");
      }
      mode = next;
      // An asleep computer closes nothing; its open lines only fall silent.
      if (next === "closed") {
        const closed = once(server, "close");
        server.close();
        hangUp();
        await closed;
      } else if (next !== "asleep") {
        hangUp();
      }
    },
    async stop() {
      if (mode !== "closed") {
        const closed = once(server, "close");
        server.close();
        hangUp();
        await closed;
      }
    },
  });
}

export async function until(check, label, timeout = 15_000) {
  const end = Date.now() + timeout;
  for (;;) {
    const got = await check();
    if (got) return got;
    if (Date.now() > end) throw new Error(`Timed out: ${label}`);
    await new Promise((done) => setTimeout(done, 50));
  }
}

export async function homeIsOpen(page) {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready", null, { timeout: 20_000 });
  await page.locator('body[data-home-status="ready"] #desktop').waitFor({ timeout: 20_000 });
}

// The device has the page, and its worker is ready for the next opening.
export const pageIsKept = (page) => until(() => page.evaluate(async () => {
  const registration = await navigator.serviceWorker.getRegistration("/home/");
  return registration?.active?.state === "activated"
    && Boolean(await (await caches.open("elastos-away-1")).match("/home/kept/away.html"));
}), "this device keeps the page", 20_000);
