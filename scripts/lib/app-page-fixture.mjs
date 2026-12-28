// Serves the real page files of Home's apps to a real browser. What the
// computer would answer is given by each test.
import { createServer } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import { extname } from "node:path";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "../product-smoke-browser.mjs";
import { closeSmokeServer } from "./browser-smoke-ready.mjs";

const capsules = new URL("../../capsules/", import.meta.url);
const TYPES = {
  ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript",
  ".png": "image/png", ".svg": "image/svg+xml", ".wasm": "application/wasm", ".webp": "image/webp", ".woff2": "font/woff2",
};

/** Starts one Chromium and one server for `/apps/<app>/...`. `standIns` holds pages served in place of an app's own. */
export async function openAppPages() {
  const standIns = new Map();
  const server = createServer((request, response) => {
    const path = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
    const [, app, name] = /^\/apps\/([a-z0-9-]+)\/(.*)$/.exec(path) || [];
    const file = app && !name.includes("..") && new URL(`${app}/browser/${name || "index.html"}`, capsules);
    if (!standIns.has(path) && (!file || !existsSync(file))) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      // Home shows its apps in frames without an origin of their own.
      "access-control-allow-origin": "*", "cache-control": "no-store",
      "content-type": TYPES[extname(name || "index.html")] || "application/octet-stream",
    });
    response.end(standIns.get(path) || readFileSync(file));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { chromium } = await importProductSmokePlaywright();
    const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
    return {
      browser,
      standIns,
      origin: `http://127.0.0.1:${server.address().port}`,
      async close() {
        await browser.close();
        await closeSmokeServer(server);
      },
    };
  } catch (error) {
    await closeSmokeServer(server);
    throw error;
  }
}

export const json = (route, body, status = 200, headers = {}) =>
  route.fulfill({ status, headers, contentType: "application/json", body: JSON.stringify(body) });

const LIBRARY_HOME = "localhost://Users/fixture";
export const LIBRARY_DOCUMENTS = `${LIBRARY_HOME}/Documents`;

const libraryObject = (name, kind) => ({
  schema: "elastos.library.object/v1", uri: `${LIBRARY_DOCUMENTS}/${name}`, name, kind,
  mime: kind === "directory" ? "inode/directory" : "text/plain", size: kind === "directory" ? 0 : 128,
  created_at: 1_780_000_000, modified_at: 1_780_000_000, revision: `rev:${name}`, viewer: null, viewers: [],
  availability: "local-only", published: false, shared: false,
  capabilities: ["open", "rename", "move", "copy", "trash", "properties", ...(kind === "directory" ? [] : ["download", "publish"])],
});

/** Library with one folder and two files. `calls` lists every request as "operation address". */
export async function openLibraryPage({ browser, origin }, { query = "", before, ...options } = {}) {
  const context = await browser.newContext({ viewport: { width: 1000, height: 700 }, ...options });
  const page = await context.newPage();
  const calls = [];
  await page.route("**/api/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/events/stream")) return route.fulfill({ status: 200, contentType: "text/event-stream", body: "" });
    const operation = /^\/api\/provider\/object\/([^/]+)$/.exec(path)?.[1];
    if (!operation) return json(route, {}, 404);
    const { uri = "" } = route.request().postDataJSON() || {};
    calls.push(`${operation} ${uri}`);
    let data = {};
    if (operation === "roots") {
      data = { roots: [
        { schema: "elastos.library.root/v1", id: "home", label: "Home", uri: LIBRARY_HOME, kind: "principal-root" },
        { schema: "elastos.library.root/v1", id: "documents", label: "Documents", uri: LIBRARY_DOCUMENTS, kind: "directory" },
      ] };
    }
    if (operation === "list") {
      data = {
        uri,
        objects: uri === LIBRARY_DOCUMENTS
          ? [libraryObject("Beta Folder", "directory"), libraryObject("Alpha.txt", "file"), libraryObject("Gamma.txt", "file")]
          : [],
        object: { ...libraryObject(uri.split("/").at(-1), "directory"), uri, metadata: { readonly: false } },
      };
    }
    return json(route, { status: "ok", data });
  });
  await before?.(page);
  await page.goto(`${origin}/apps/library/?home_origin=${encodeURIComponent("https://home.example")}${query}#home_token=fixture`);
  await page.locator(".item").nth(2).waitFor();
  return { calls, context, page, item: (name) => page.locator(".item").filter({ hasText: name }) };
}

const BROWSER_PAGE = {
  schema: "elastos.browser.engine.page/v1", page_id: "page-1", view: {},
  url: "https://example.com/", actual_url: "https://example.com/", title: "Example",
  display_session: {
    schema: "elastos.browser.display-session/v1", mode: "webrtc_remote_display",
    signaling_url: "/api/apps/browser/pages/page-1/signal", offerer: "browser",
    input: "runtime_route", input_protocol: "elastos_json", ice_servers: [], audio: false,
  },
};

/**
 * Browser with an open page whose picture is a stand-in. `inputs` lists what the page
 * was sent; `answerInput` may hold an answer back.
 */
export async function openBrowserPage({ browser, origin }, { answerInput = async () => {}, ...options } = {}) {
  const context = await browser.newContext({ viewport: { width: 900, height: 600 }, ...options });
  await context.addInitScript(() => {
    globalThis.RTCPeerConnection = class {
      connectionState = "new"; iceConnectionState = "new"; iceGatheringState = "complete"; localDescription = null;
      addEventListener() {} addTransceiver() {} close() {}
      createDataChannel() { return { readyState: "open", close() {} }; }
      async addIceCandidate() {}
      async createOffer() { return { type: "offer", sdp: "v=0\r\n" }; }
      async getStats() { return new Map(); }
      async setLocalDescription(description) { this.localDescription = description; }
      async setRemoteDescription() {}
    };
  });
  const page = await context.newPage();
  const inputs = [];
  await page.route("**/api/apps/browser/**", async (route) => {
    const path = new URL(route.request().url()).pathname.slice("/api/apps/browser/".length);
    if (path === "internet") return json(route, { status: "granted" });
    if (path === "summary") {
      return json(route, {
        schema: "elastos.browser.runtime/v1", browser_engines: [], remote_carrier_exits: [],
        sessions: { schema: "elastos.browser.session-capacity/v1", status: "configured", fresh_start_allowed: true, recoverable_page: null },
      });
    }
    if (path === "open") {
      return json(route, {
        schema: "elastos.browser.open-result/v1", engine_page: BROWSER_PAGE,
        runtime_cleanup: { schema: "elastos.browser.cleanup-handle/v1", id: "cleanup-1" },
      });
    }
    if (path.endsWith("/signal")) {
      return json(route, { schema: "elastos.browser.webrtc-answer/v1", type: "answer", sdp: "v=0\r\n", candidates: [], end_of_candidates: true });
    }
    if (path.endsWith("/status")) {
      return json(route, { schema: "elastos.browser.page-status/v1", actual_url: BROWSER_PAGE.url, title: BROWSER_PAGE.title, audio: false, video: false });
    }
    if (path.endsWith("/input")) {
      const { event } = route.request().postDataJSON();
      if (event.type !== "resize") {
        inputs.push(event);
        await answerInput(event);
      }
      return json(route, { accepted: true });
    }
    return json(route, {}, 404);
  });
  const query = new URLSearchParams({
    url: BROWSER_PAGE.url, display_mode: "webrtc_remote_display", guarantee_level: "mechanism_microvm",
    browser_instance: "browser:0123456789abcdef0123456789abcdef", home_origin: "https://home.example",
  });
  await page.goto(`${origin}/apps/browser/?${query}#home_token=fixture`);
  // The page is open when the address field can be used again, and it has the keyboard by then.
  await page.waitForFunction(() => document.activeElement?.id === "browser-render-panel" && !document.querySelector("#browser-url").disabled);
  return { context, inputs, page };
}

/**
 * A signed-in Home with its real desktop. `apps` maps an app's name to the page
 * that stands in for it; `answer(path, body)` may answer more of Home's requests.
 */
export async function openHomeDesktop({ browser, origin, standIns }, { apps, answer = () => undefined, ...options }) {
  const context = await browser.newContext({ viewport: { width: 1200, height: 800 }, ...options });
  const page = await context.newPage();
  const names = Object.keys(apps);
  const principal = "did:elastos:fixture";
  const summary = {
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: { device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: { signed_in: true, principal_id: principal, session_id: "session", proof_binding_id: "binding", wallet_connected: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: principal, localhost_root: "localhost://fixture", recent_targets: [], session: null,
      layout: { taskbar: names, desktop: {}, desktopLabels: {}, desktopHidden: names, desktopIconsVisible: true, setupReminderDismissed: true } },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-gui", candidates: [{ name: "home-gui", title: "Desktop", description: "",
      route: "/apps/home-gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: { schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff", dock_auto_hide: false,
      sounds: false, focus_mode: false, background_image_url: null, background_overlay_enabled: true, background_overlay_opacity: 0.55 },
    runtime: { running: true, kind: "local", version: null, running_capsules: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
    targets: names.map((target) => ({ target, title: target, description: "", route: `/apps/${target}/`, attach_kind: "iframe", role: "app", target_kind: "app", icon: [] })),
  };
  await page.route("**/api/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    const body = route.request().method() === "POST" ? route.request().postDataJSON() || {} : {};
    const own = answer(path, body);
    if (own) return json(route, own);
    if (path === "/api/apps/home/events/stream") return route.fulfill({ status: 200, contentType: "text/event-stream", body: ": open\n\n" });
    const known = {
      "/api/auth/passkeys": { passkeys: [] },
      "/api/auth/sessions/refresh": { ...summary.authority, home_token: "home-token" },
      "/api/apps/home/runtime/ensure": { ready: true },
      "/api/apps/home/events": { schema: "elastos.home.events/v1", events: [], cursor: "" },
      "/api/apps/home/summary": summary,
      "/api/apps/home/state": { saved: true },
      "/api/apps/home/launch": { target: body.target, attach_kind: "iframe", title: names.includes(body.target) ? body.target : "Desktop", capsule_id: body.target,
        launch_status: "launched", route: `/apps/${body.target}/?${new URLSearchParams(body.query || {})}#home_token=${body.target}-token` },
    }[path];
    return known ? json(route, known) : json(route, { error: "not in this fixture" }, 404);
  });
  for (const [name, html] of Object.entries(apps)) standIns.set(`/apps/${name}/`, `<!doctype html>${html}`);
  await page.goto(`${origin}/apps/home/`);
  await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.src.includes("/apps/home-gui/"));
  const desktop = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await desktop.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
  return {
    context, desktop, page,
    /** Opens an app from the Dock and returns its page. */
    async open(name) {
      await desktop.locator(`#taskbar-targets .taskbar-item[data-target="${name}"]`).click();
      const app = await (await desktop.locator(`.window[data-target="${name}"] iframe.window-frame[src]`).elementHandle()).contentFrame();
      await app.locator("body").waitFor();
      return app;
    },
  };
}
