// Home in a real browser: the Home page, the desktop and Library are the
// product's own files. What the computer would answer is invented here. Every
// other app is a plain stand-in page.
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "./home-desk-server.mjs";
import { extname } from "node:path";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "../product-smoke-browser.mjs";
import { appAndFile, appRoute, pageFile } from "./app-page-folder.mjs";

const TYPES = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript",
  ".json": "application/json", ".png": "image/png", ".svg": "image/svg+xml", ".webp": "image/webp", ".woff2": "font/woff2" };
const PRINCIPAL = "did:elastos:fixture-pages";
const USER = "localhost://Users/fixture";
export const DOCUMENTS = `${USER}/Documents`;

/** The apps of a new Home, with the names the computer gives them. */
export const APPS = Object.freeze({
  assistant: "Assistant", "chat-room": "Chat", browser: "Browser", system: "System", library: "Library",
  marketplace: "Marketplace", wallet: "Wallet", documents: "Documents", people: "People", inbox: "Inbox",
});

const DAY = 86_400;

/** One file or folder as the computer lists it. */
export function libraryItem(name, mime, { size = 1024, daysAgo = 0, uri = `${DOCUMENTS}/${name}`, ...extra } = {}) {
  const directory = mime === "inode/directory";
  return {
    schema: "elastos.library.object/v1", uri, name, kind: directory ? "directory" : "file", mime,
    size: directory ? 0 : size, created_at: Math.floor(Date.now() / 1000) - daysAgo * DAY,
    modified_at: Math.floor(Date.now() / 1000) - daysAgo * DAY, revision: `rev:${name}`, viewer: null,
    viewers: mime.startsWith("text/") ? [{ id: "documents", label: "Documents" }] : [], availability: "local-only",
    published: false, shared: false,
    capabilities: ["open", "rename", "move", "copy", "trash", "properties", ...(directory ? ["list"] : ["download", "publish"])],
    ...extra,
  };
}

/** Presses a button as a person does: when it can be seen. The browser sends a press to what it has drawn. A question that
    came just now is not drawn yet, and one that went just now still is: the press would go to the other page. So the
    pointer moves over the button until the button itself hears of it, also when it is drawn anew meanwhile. */
export async function pressSeen(button, options) {
  await pointerSeen(button, options);
  await button.click();
}

/** Puts the pointer on a button and comes back once the button has heard of it. */
export async function pointerSeen(button, { timeout = 30_000 } = {}) {
  const until = performance.now() + timeout;
  let why;
  for (let step = 0; ; step += 1) {
    const at = await button.evaluate((node, first) => {
      if (first || node.heard === undefined) {
        node.heard = false;
        node.addEventListener("pointermove", () => { node.heard = true; }, { once: true });
      }
      const { width, height } = node.getBoundingClientRect();
      return node.heard ? null : { x: width / 2, y: height / 2 };
    }, step === 0);
    if (!at) break;
    const left = until - performance.now();
    if (left <= 0) throw new Error(`the pointer never reached ${button}`, { cause: why });
    // What has no size yet has no middle. And it is measured anew when half the time is over: it may have another one by
    // then. Not sooner, because a page behind another draws only now and then.
    if (!at.x) { await new Promise((again) => setTimeout(again, 20)); continue; }
    await button.hover({ position: { x: at.x + (step % 2), y: at.y }, timeout: Math.max(left / 2, Math.min(left, 500)) })
      .catch((error) => { if (error.name !== "TimeoutError") throw error; why = error; });
  }
}

/** Starts one browser and one Home. `capsules` may name another copy of the page files. */
export async function startHomePages(t, { capsules = new URL("../../capsules/", import.meta.url), titles = APPS } = {}) {
  const home = {
    errors: [], launches: [], saved: [], uploads: [], requests: [], items: [], layout: undefined, homeWrites: [],
    trash: { empty: true },
    /** Pages that stand in for an app, by its name. */
    standIns: {},
  };
  const icon = (app) => {
    const folder = ["browser/icons/", "icons/"].find((path) => existsSync(new URL(`${app}/${path}icon-64.png`, capsules)));
    return folder ? [64, 128].map((size) => ({ size, route: `/apps/${app}/icons/icon-${size}.png` })) : [];
  };
  const summary = () => ({
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: { device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: { signed_in: true, principal_id: PRINCIPAL, session_id: "session", proof_binding_id: "binding", wallet_connected: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: PRINCIPAL, localhost_root: USER,
      ...(home.layout ? { layout: home.layout } : {}), recent_targets: [], session: null },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{ name: "home-desk", title: "Desktop",
      description: "", route: "/apps/home/gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: { schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff",
      dock_auto_hide: false, sounds: false, focus_mode: false, background_image_url: null, background_overlay_enabled: true,
      background_overlay_opacity: 0.55 },
    runtime: { running: true, kind: "local", version: null, running_capsules: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: `${USER}/Desktop`, stale: false, objects: [
      { ...libraryItem("Trash", "inode/directory", { uri: `${USER}/.Trash` }), capabilities: ["open", "properties"],
        metadata: { system_kind: "trash", empty: home.trash.empty } },
    ] },
    targets: Object.entries(titles).map(([target, title]) => ({ target, title, description: "", route: appRoute(target),
      attach_kind: "iframe", role: target === "documents" ? "viewer" : "app", target_kind: "app", icon: icon(target) })),
  });

  const cors = { "access-control-allow-origin": "*", "cache-control": "no-store",
    "access-control-allow-methods": "GET,POST,PUT,OPTIONS", "access-control-allow-headers": "*" };
  const json = (response, status, value) => response
    .writeHead(status, { ...cors, "content-type": "application/json" }).end(JSON.stringify(value));
  const read = async (request) => {
    const parts = [];
    for await (const part of request) parts.push(part);
    return Buffer.concat(parts);
  };
  const stream = (response) => response.writeHead(200, { ...cors, "content-type": "text/event-stream" }).write(": open\n\n");
  const library = async (operation, request, response) => {
    if (operation === "events/stream") return stream(response);
    const bytes = await read(request);
    // A stored file is in its folder from then on.
    if (operation === "upload") {
      const uri = new URL(request.url, "http://fixture").searchParams.get("uri");
      home.uploads.push([uri, bytes.toString("utf8")]);
      home.items.push(libraryItem(uri.split("/").at(-1), String(request.headers["content-type"]), { uri, size: bytes.length }));
      return json(response, 200, { status: "ok", data: { object: home.items.at(-1) } });
    }
    const type = String(request.headers["content-type"] || "");
    const payload = type.includes("json") && bytes.length ? JSON.parse(bytes) : {};
    home.requests.push([operation, payload.uri || ""]);
    const ok = (data) => json(response, 200, { status: "ok", data });
    if (operation === "roots") {
      return ok({ roots: ["Home", "Desktop", "Documents", "Pictures", "Videos", "Music", "Downloads"].map((label) => ({
        schema: "elastos.library.root/v1", id: label.toLowerCase(), label, uri: label === "Home" ? USER : `${USER}/${label}`,
        kind: label === "Home" ? "principal-root" : "directory" })).concat([{ schema: "elastos.library.root/v1", id: "trash",
        label: "Trash", uri: `${USER}/.Trash`, kind: "directory", metadata: { empty: home.trash.empty } }]) });
    }
    if (operation === "list") {
      const uri = payload.uri || DOCUMENTS;
      return ok({ uri, objects: home.items.filter((item) => item.uri.slice(0, item.uri.lastIndexOf("/")) === uri),
        object: { ...libraryItem(uri.split("/").at(-1), "inode/directory", { uri }), metadata: { readonly: uri.endsWith("/.Trash") } } });
    }
    if (operation === "mkdir") {
      home.items.push(libraryItem(payload.name, "inode/directory", { uri: `${payload.parent_uri}/${payload.name}` }));
    }
    return ok({});
  };
  const api = {
    "/api/auth/passkeys": { passkeys: [] },
    "/api/auth/sessions/refresh": { home_token: "home-token", principal_id: PRINCIPAL, session_id: "session", proof_binding_id: "binding" },
    "/api/apps/home/runtime/ensure": { ready: true },
    "/api/home/publisher-trust/waiting": { requests: [], trusted_publishers: [] },
    "/api/apps/home/events": { schema: "elastos.home.events/v1", events: [], cursor: "" },
  };
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://fixture"), { pathname } = url;
    try {
      if (request.method === "OPTIONS") return response.writeHead(204, cors).end();
      if (pathname.startsWith("/api/provider/object/")) {
        return await library(pathname.slice("/api/provider/object/".length), request, response);
      }
      if (pathname === "/api/apps/home/events/stream") return stream(response);
      if (pathname === "/api/apps/home/summary") return json(response, 200, summary());
      if (pathname === "/api/apps/home/state") {
        if (request.method === "POST") home.saved.push(JSON.parse(await read(request)));
        return json(response, 200, { saved: true });
      }
      if (pathname === "/api/apps/home/launch") {
        const { target, query = {} } = JSON.parse(await read(request));
        home.launches.push([target, query]);
        // Documents opens one file and nothing by itself, as the computer has it.
        if (target === "documents" && !query.uri && !query.objectUri) {
          return json(response, 200, { target, capsule_id: target, attach_kind: "iframe", title: titles[target], route: "",
            launch_status: "failed", launch_detail: "documents launch requires a selected document" });
        }
        return json(response, 200, { target, attach_kind: "iframe", title: titles[target] || "Desktop", capsule_id: target,
          launch_status: "launched", route: `${appRoute(target, query)}#home_token=${target}-token-${home.launches.length}` });
      }
      if (api[pathname]) return json(response, 200, api[pathname]);
      if (pathname.startsWith("/api/")) return json(response, 404, { error: "not in this fixture" });
      const [app, name] = appAndFile(url).map(decodeURIComponent);
      const real = ["home", "home-gui", "library"].includes(app);
      if (app && !real && !name) {
        return response.writeHead(200, { ...cors, "content-type": "text/html; charset=utf-8" })
          .end(home.standIns[app] || `<!doctype html><title>${app}</title><h1>${titles[app] || app}</h1><textarea aria-label="Text"></textarea>`);
      }
      const file = app && !name.includes("..") && [`../${pageFile(app, name)}`, `${app}/${name}`]
        .map((path) => new URL(path, capsules)).find((path) => existsSync(path));
      if (!file) return response.writeHead(404, cors).end();
      response.writeHead(200, { ...cors, "content-type": TYPES[extname(name || "index.html")] || "application/octet-stream" })
        .end(await readFile(file));
    } catch (error) {
      home.errors.push(String(error?.stack || error));
      if (!response.headersSent) json(response, 500, { error: "fixture failure" });
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const { chromium } = await importProductSmokePlaywright();
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  /** Opens Home. `phone` gives a phone's size and touch. */
  home.visit = async ({ phone = false, viewport = phone ? { width: 390, height: 844 } : { width: 1440, height: 900 }, ...options } = {}) => {
    const context = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, colorScheme: "dark", ...options });
    const page = await context.newPage();
    page.on("pageerror", (error) => home.errors.push(String(error?.stack || error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/apps/home/`);
    await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.src.includes("/apps/home/gui/"));
    const desktop = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
    // The frame may still have no page at all.
    await desktop.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    await desktop.locator("#taskbar-targets .taskbar-item").first().waitFor();
    // The first desktop asks what the person would like to do first. They look around.
    if (!home.layout) {
      const wishes = desktop.locator("#setup-sheet");
      await pressSeen(wishes.getByRole("button", { name: "Just look around", exact: true }));
      await wishes.waitFor({ state: "hidden" });
    }
    return {
      context, page, desktop,
      dock: (target) => desktop.locator(`#taskbar-targets .taskbar-item[data-target="${target}"]`),
      windowOf: (target) => desktop.locator(`.window[data-target="${target}"]`),
      /** Opens an app from its icon and gives back its page. */
      async open(target) {
        const place = desktop.locator(`.taskbar-item[data-target="${target}"]:visible, .phone-home-app[data-target="${target}"]:visible`).first();
        await (phone ? place.tap() : pressSeen(place));
        const frame = desktop.locator(`.window[data-target="${target}"] iframe.window-frame[src]`);
        const content = await (await frame.elementHandle()).contentFrame();
        await content.locator("body").waitFor();
        return content;
      },
      /** Library, once its list or its empty page stands. */
      async openLibrary() {
        const content = await this.open("library");
        await content.locator(".item, [data-empty-action]").first().waitFor();
        // The desktop tells it by a message that this is a phone.
        if (phone) await content.locator('html[data-el-form-factor="phone"]').waitFor();
        return content;
      },
    };
  };
  return home;
}
