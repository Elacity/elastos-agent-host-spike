// Home's desktop in a real browser. The Home page, the desktop page and every
// module are the product's own; the Runtime's answers are a fixture, and each
// app is a stand-in page with a text field that counts how often it loads.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname } from "node:path";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "../product-smoke-browser.mjs";

const root = new URL("../../capsules/", import.meta.url);
const principal = "did:elastos:fixture-desktop";
const homeToken = "fixture-home-token";
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript",
  ".json": "application/json", ".png": "image/png", ".svg": "image/svg+xml", ".webp": "image/webp", ".woff2": "font/woff2" };
const APPS = [["library", "Library"], ["people", "People"], ["system", "System"], ["marketplace", "Marketplace"],
  ["inbox", "Inbox"], ["wallet", "Wallet"], ["assistant", "Assistant"], ["chat-room", "Chat"]];

/** A saved desktop: the Dock's apps, and the icons that lie on the desktop. */
export function savedLayout(desktop = {}) {
  return { taskbar: ["library", "people", "system", "marketplace"], desktop, desktopLabels: {},
    desktopHidden: APPS.map(([id]) => id).filter((id) => !desktop[id]), desktopIconsVisible: true,
    setupReminderDismissed: false };
}

function summaryFor(state) {
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/apps/home/" },
    identity: { device_did: null,
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: { signed_in: true, principal_id: principal, session_id: "fixture-session",
      proof_binding_id: "fixture-binding", wallet_connected: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: principal,
      localhost_root: "localhost://fixture", layout: state.layout, recent_targets: [], session: null },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-gui", candidates: [{ name: "home-gui",
      title: "Desktop", description: "", route: "/apps/home-gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: { schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue",
      accent_custom: "#4f7fff", dock_auto_hide: false, sounds: false, focus_mode: false,
      background_image_url: null, background_overlay_enabled: true, background_overlay_opacity: 0.55 },
    runtime: { running: true, kind: "local", version: null, running_capsules: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    notifications: state.notifications,
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: state.objects || [], stale: false },
    targets: APPS.map(([target, title]) => ({ target, title, description: "", route: `/apps/${target}/`,
      attach_kind: "iframe", role: "app", target_kind: "app", icon: [] })),
  };
}

/**
 * One Home. `launch(target)` may answer a launch in the Runtime's place: it
 * returns `[status, body]`, or nothing for the ordinary answer.
 */
export async function startHome(t, { layout = savedLayout(), launch = async () => null } = {}) {
  const home = { loads: {}, saved: [], errors: [], launch,
    state: { layout, notifications: { unread_count: 0, attention_count: 0, entries: [] } } };
  const json = (response, status, value) => response
    .writeHead(status, { "access-control-allow-origin": "*", "cache-control": "no-store", "content-type": "application/json" })
    .end(JSON.stringify(value));
  const readJson = async (request) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    return chunks.length ? JSON.parse(Buffer.concat(chunks).toString("utf8")) : {};
  };
  const api = {
    "/api/auth/passkeys": (request, response) => json(response, 200, { passkeys: [] }),
    "/api/auth/sessions/refresh": (request, response) => json(response, 200, { ...summaryFor(home.state).authority, home_token: homeToken }),
    "/api/apps/home/runtime/ensure": (request, response) => json(response, 200, { ready: true }),
    "/api/apps/home/events": (request, response) => json(response, 200, { schema: "elastos.home.events/v1", events: [], cursor: "" }),
    "/api/apps/home/events/stream": (request, response) => response
      .writeHead(200, { "access-control-allow-origin": "*", "cache-control": "no-store", "content-type": "text/event-stream" })
      .write(": open\n\n"),
    "/api/apps/home/summary": (request, response) => json(response, 200, summaryFor(home.state)),
    "/api/apps/home/state": async (request, response) => {
      if (request.method === "POST") home.saved.push(await readJson(request));
      json(response, 200, { saved: true });
    },
    // What an app that Home draws itself shows in Home's panel.
    "/api/apps/home/frame": (request, response) => json(response, 200, home.panel || { revision: 0, nodes: [] }),
    "/api/apps/home/launch": async (request, response) => {
      const { target, query = {} } = await readJson(request);
      const [status, body] = await home.launch(target) || [200, { target, attach_kind: "iframe",
        title: APPS.find(([id]) => id === target)?.[1] || "Desktop", capsule_id: target, launch_status: "launched",
        route: `/apps/${target}/?${new URLSearchParams(query)}#home_token=fixture-${target}-token` }];
      json(response, status, body);
    },
  };
  const server = createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://fixture");
    try {
      if (request.method === "OPTIONS") {
        response.writeHead(204, { "access-control-allow-origin": "*", "access-control-allow-methods": "GET,POST,OPTIONS",
          "access-control-allow-headers": "content-type,x-elastos-home-token" }).end();
        return;
      }
      if (pathname.startsWith("/api/")) {
        if (api[pathname]) await api[pathname](request, response);
        else json(response, 404, { error: "not in this fixture" });
        return;
      }
      const [, app, file] = /^\/apps\/([a-z-]+)\/(.*)$/.exec(pathname) || [];
      let body;
      if (APPS.some(([id]) => id === app)) {
        if (!file) {
          home.loads[app] = (home.loads[app] || 0) + 1;
          body = `<!doctype html><title>${app}</title><textarea aria-label="Text"></textarea>`;
        }
      } else if (app) {
        body = await readFile(new URL(`${app}/browser/${file || "index.html"}`, root)).catch(() => undefined);
      }
      if (body === undefined) return response.writeHead(404, { "access-control-allow-origin": "*" }).end();
      response.writeHead(200, { "access-control-allow-origin": "*", "cache-control": "no-store",
        "content-type": file ? types[extname(file)] || "application/octet-stream" : "text/html; charset=utf-8" }).end(body);
    } catch (error) {
      home.errors.push(String(error?.stack || error));
      if (!response.headersSent) json(response, 500, { error: "fixture failure" });
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  /** Opens Home once more, in a browser of its own. */
  home.visit = async ({ viewport = { width: 1440, height: 900 }, phone = false } = {}) => {
    const context = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    page.on("pageerror", (error) => home.errors.push(String(error?.stack || error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/apps/home/`);
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.src.includes("/apps/home-gui/"));
    const desktop = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
    await desktop.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    return visitor(home, page, desktop);
  };
  return home;
}

function visitor(home, page, desktop) {
  const windowOf = (target) => desktop.locator(`.window[data-target="${target}"]`);
  return {
    page, desktop, windowOf,
    dock: (target) => desktop.locator(`#taskbar-targets .taskbar-item[data-target="${target}"]`),
    /** Opens an app from the Dock and waits until its page is there. */
    async open(target) {
      await desktop.locator(`#taskbar-targets .taskbar-item[data-target="${target}"]`).click();
      const frame = await (await windowOf(target).locator("iframe.window-frame[src]").elementHandle()).contentFrame();
      await frame.locator("textarea").waitFor();
      return frame;
    },
    /** Presses a button of the window's title bar once Home takes the press: a new window ignores the first moment. */
    async press(target, action) {
      const guard = action === "close" ? "closeGuardUntil" : "controlGuardUntil";
      await desktop.waitForFunction(([id, guard]) =>
        performance.now() >= (Number(document.querySelector(`.window[data-target="${id}"]`).dataset[guard]) || 0), [target, guard]);
      await windowOf(target).locator(`[data-action="${action}"]`).click();
    },
    /** What the app's page holds now, whichever document that is. */
    async textIn(target) {
      const frame = await (await windowOf(target).locator("iframe.window-frame").elementHandle()).contentFrame();
      return frame.locator("textarea").inputValue();
    },
    /** Home fetches its summary again, as it does when anything happens; resolves when the desktop shows it. */
    async refresh(notifications) {
      home.state.notifications = notifications;
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      const badge = String(notifications.attention_count || "");
      await desktop.waitForFunction((text) => document.querySelector("#toolbar-inbox-count").textContent === text, badge);
    },
    async overview() {
      // In a fullscreen app the bar comes down when the pointer reaches the top edge.
      await page.mouse.move(700, 300);
      await page.mouse.move(700, 2);
      await desktop.locator("#toolbar-mission-control").click();
      await desktop.locator("body.expose-active").waitFor();
    },
    async noErrors() {
      assert.deepEqual(home.errors, [], "Home ran without script errors");
    },
  };
}
