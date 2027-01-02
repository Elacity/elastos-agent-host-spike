// The New Desktop on a stage: the page of the desktop, Home's relay and the view
// itself, as they ship (docs/HOME_DESK.md). Only Home's gateway and the apps in
// the windows are stand-ins. The view runs as a program beside it
// (home-desk-view.mjs).
import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import http from "node:http";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createDeskView } from "./home-desk-view.mjs";
import { importProductSmokePlaywright } from "../product-smoke-browser.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const SHOTS = process.env.SMOKE_SCREENSHOTS || "";
const TYPES = { ".css": "text/css", ".js": "text/javascript", ".mjs": "text/javascript", ".svg": "image/svg+xml",
  ".png": "image/png", ".webp": "image/webp", ".html": "text/html; charset=utf-8", ".woff2": "font/woff2" };
const POLICY = "sandbox allow-scripts allow-forms allow-downloads allow-modals allow-pointer-lock";
const BROWSER = `browser:${"a".repeat(32)}`;

// -- Home's gateway, as far as the desktop needs it ----------------------------

// `app` names another program that stands behind this name, but for `view: "page"`: System is an app and Home's own page.
const target = (id, title, more = {}) => ({ target: id, title, role: "app", target_kind: "app", description: `About ${title}`,
  attach_kind: "iframe", window_policy: "single", ...more });

function newHome() {
  return {
    state: { layout: null, session: null, recent_targets: [] },
    summary: {
      authority: { signed_in: true, principal_id: "person:ann" },
      runtime: { version: "3.1.0", update_available: false },
      identity: {
        profile: { display_name: "Ann" },
        profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
        recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
      },
      targets: [
        target("library", "Library", { window_policy: "hybrid" }), target("system", "System"),
        target("chat-room", "Chat"), target("browser", "Browser", { window_policy: "multiple" }),
        target("wallet", "Wallet"), target("inbox", "Inbox"), target("assistant", "Assistant"),
        target("documents", "Documents", { attach_kind: "component", window_policy: "multiple" }),
        target("marketplace", "Marketplace"), target("people", "People", { attach_kind: "component" }),
        { target: "home-gui", title: "Desktop", role: "shell" },
      ],
      desktop_objects: { objects: [
        { uri: "localhost://Users/ann/Desktop/plan.md", name: "plan.md", kind: "file", mime: "text/markdown",
          capabilities: ["open", "properties", "download"], viewers: [{ id: "documents", default: true }] },
        { uri: "localhost://Users/ann/.Trash", name: "Bin", kind: "directory", metadata: { system_kind: "trash", empty: true },
          capabilities: ["open", "list", "empty_trash"] },
      ] },
      notifications: { unread_count: 1, attention_count: 1, entries: [
        { id: "n1", source_app: "people", kind: "contact_request", title: "Bo wants to talk", body: "Say yes in Inbox.",
          created_at: Math.floor(Date.now() / 1000) - 60, read: false },
      ] },
      appearance: { schema: "elastos.home.appearance/v1", revision: 1, theme: "dark", accent: "blue", accent_custom: "#4f7fff",
        dock_auto_hide: false, sounds: false, focus_mode: false },
      active_shell: { active: "home-desk", candidates: [{ name: "home-desk", launchable: true }, { name: "home-gui", launchable: true }] },
    },
  };
}

export async function serve() {
  const home = newHome();
  // `files` is what Home's own list of files has, `silent` cuts the way to Home,
  // and `launch` can hold the start of an app back, or refuse it with the words it gives.
  // `starting` holds the start of the view back: a real one is a program that takes a while.
  // `opening` holds Home's own page for System back, which is loaded into a window that stands there already.
  // `shown` has the running apps whose first picture the page has reported.
  const server = { home, view: createDeskView(), saves: [], loads: [], shown: [], files: [], searches: [], silent: false, late: 0, launch: () => {}, starting: () => {}, opening: () => {} };
  const body = async (request) => {
    let text = "";
    for await (const part of request) text += part;
    return text;
  };
  const files = {
    "/apps/home/gui/": join(root, "capsules/home/browser/gui/"),
    "/apps/home/": join(root, "capsules/home/browser/"),
  };
  const app = (id) => `<!doctype html><meta charset="utf-8"><title>${id}</title>
    <script src="/apps/home/elastos-keyboard.js"></script>
    <body style="font:16px system-ui;margin:24px;background:#fff;color:#111"><h1>${id}</h1><input aria-label="Write here">
    <script>const t=new URLSearchParams(location.hash.slice(1)).get("home_token");
    parent.parent.postMessage({type:"home:app-ready",homeToken:t},"*");
    if (new URLSearchParams(location.search).get("presentation") === "question") {
      parent.postMessage({ type: "inbox:question", state: "shown", height: 180 }, "*");
      const yes = document.createElement("button"); yes.textContent = "Allow";
      yes.onclick = () => parent.postMessage({ type: "inbox:question", state: "over" }, "*"); document.body.append(yes);
    }
    // System as an app: its sections, each with the button that opens Home's own page. A test brings toHome.
    if (${JSON.stringify(id)} === "system-app") for (const [name, button, query] of [["About this Home", "Name and connection", { view: "page", settings: "about" }],
      ["Updates", "Update Home", { settings: "about", focus: "update" }]]) {
      const [part, heading, press] = ["button", "h1", "button"].map((tag) => document.createElement(tag));
      part.setAttribute("role", "option");
      [part.textContent, heading.textContent, press.textContent, heading.hidden, press.hidden] = [name, name, button, true, true];
      part.onclick = () => { heading.hidden = press.hidden = false; };
      press.onclick = () => window.toHome(query);
      document.body.append(part, heading, press);
    }
    // Home's own page of System, which asks where a Recovery Kit goes.
    if (new URLSearchParams(location.search).get("settings") === "security") {
      parent.postMessage({ type: "home:app-ready", homeToken: t, documentNonce: "page-1" }, "*");
      window.addEventListener("message", ({ data, source }) => {
      const answer = { homeToken: t, requestId: data?.requestId, documentNonce: "page-1" };
      if (data?.type === "elastos.system.window-ready.request/v1") source.postMessage({ type: "elastos.system.window-ready.result/v1", ...answer }, "*");
      if (data?.type !== "elastos.system.window.request/v1") return;
      document.querySelector("h1").textContent = "asked: " + data.action;
      source.postMessage({ type: "elastos.system.window.result/v1", ...answer, ok: true }, "*");
    }); }
    window.addEventListener("message",e=>{const p=document.createElement("p");p.className="heard";p.textContent=e.data?.type||"";document.body.append(p);});</script>`;
  // Home's own page for System, where Home draws it: it is loaded, and it answers
  // when it is asked where a Recovery Kit goes. The real one: system-app-desk-smoke.mjs.
  const systemPage = `export async function openPage(place, { token, query, toOwner }) {
    await fetch("/apps/system/?" + new URLSearchParams(query));
    const holder = document.createElement("div"), root = holder.attachShadow({ mode: "open" });
    root.innerHTML = '<h1>system</h1><button data-el-drawer-toggle="system-sidebar">All</button><nav id="system-sidebar" data-el-drawer-state="closed">'
      + '<button class="settings-sidebar-item" data-settings="about">About</button></nav>';
    const title = root.querySelector("h1");
    place.replaceChildren(holder);
    const say = (type, more = {}) => toOwner({ type, homeToken: token, documentNonce: "page-1", ...more });
    say("home:app-ready");
    return { fromHome() {}, focus() {}, back: () => false, asks: async () => true, close: () => place.replaceChildren(), fromOwner({ type, requestId, action }) {
      if (type === "elastos.system.window-ready.request/v1") say("elastos.system.window-ready.result/v1", { requestId });
      if (type !== "elastos.system.window.request/v1") return;
      title.textContent = "asked: " + action;
      say("elastos.system.window.result/v1", { requestId, ok: true });
    } };
  }`;
  const respond = async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    const cors = { "access-control-allow-origin": "null", "access-control-allow-headers": "*", "cache-control": "no-store" };
    const send = (status, headers = {}, bytes = "") => response.writeHead(status, { ...cors, ...headers }).end(bytes);
    if (request.method === "OPTIONS") return send(204);
    if (url.pathname === "/") return send(200, { "content-type": TYPES[".html"] }, host);
    if (url.pathname === "/api/apps/home/summary") {
      return send(200, { "content-type": "application/json" }, JSON.stringify({ ...home.summary, browser_state: home.state }));
    }
    if (url.pathname === "/api/apps/home/state") {
      const patch = JSON.parse(await body(request));
      if (server.silent || !patch) return request.socket.destroy();
      Object.assign(home.state, patch);
      server.saves.push(patch);
      return send(200, { "content-type": "application/json" }, JSON.stringify(home.state));
    }
    if (url.pathname === "/api/apps/home/search") {
      const { text } = JSON.parse(await body(request));
      server.searches.push(text);
      const hits = text ? server.files.filter((file) => file.name.toLowerCase().includes(text.toLowerCase())) : [];
      return send(200, { "content-type": "application/json" }, JSON.stringify({ hits, found: hits.length, waiting: 0 }));
    }
    if (url.pathname === "/api/apps/home/frame/shown") {
      server.shown.push(JSON.parse(await body(request)).app);
      return send(204);
    }
    if (url.pathname === "/launch") {
      const refused = await server.launch(url.searchParams.get("app"));
      return refused ? send(200, {}, refused) : send(204);
    }
    if (url.pathname === "/api/apps/home/desk/launch") {
      await server.starting();
      server.view.start();
      return send(204);
    }
    if (url.pathname === "/api/apps/home/desk") {
      // A real view is another program, and its scene takes a moment.
      if (server.late && request.method === "GET") await new Promise((done) => setTimeout(done, server.late));
      const { status, headers, body: bytes } = await server.view.answer(request.method, url, () => body(request));
      return send(status, headers, bytes);
    }
    if (url.pathname === "/apps/home/settings/here.js") return send(200, { "content-type": TYPES[".js"] }, systemPage);
    const [prefix, folder] = Object.entries(files).find(([start]) => url.pathname.startsWith(start)) || [];
    if (prefix) {
      try {
        const file = await readFile(join(folder, url.pathname.slice(prefix.length)));
        const type = TYPES[extname(url.pathname)] || "application/octet-stream";
        return send(200, { "content-type": type, ...(type.startsWith("text/html") ? { "content-security-policy": POLICY } : {}) }, file);
      } catch {
        return send(404);
      }
    }
    const opened = /^\/apps\/([a-z-]+)\/$/.exec(url.pathname);
    if (opened) {
      if (opened[1] === "system") await server.opening();
      server.loads.push(`${opened[1]}${url.search}`);
      return send(200, { "content-type": TYPES[".html"], "content-security-policy": POLICY }, app(opened[1]));
    }
    return send(404);
  };
  const http1 = http.createServer(async (request, response) => {
    try {
      return await respond(request, response);
    } catch (error) {
      // A page that goes away takes back its unfinished request.
      if (error.code !== "ECONNRESET" || !request.aborted || request.complete) throw error;
    }
  });
  await new Promise((ready, reject) => http1.once("error", reject).listen(0, "127.0.0.1", ready));
  server.url = `http://127.0.0.1:${http1.address().port}/`;
  server.close = async () => {
    server.view.end();
    http1.closeAllConnections();
    await new Promise((done) => http1.close(done));
  };
  return server;
}

// Home's own page. What it does for the desktop is Home's real code; what the
// rest of Home does is a few lines.
const host = `<!doctype html><html lang="en"><meta charset="utf-8"><title>Home</title><meta name="viewport" content="width=device-width, initial-scale=1">
${["elastos-ui", "style", "wallet-signin", "wallet-signin-connection"].map((name) => `<link rel="stylesheet" href="/apps/home/${name}.css">`).join("")}
<script src="/apps/home/elastos-theme.js"></script><script defer src="/apps/home/elastos-keyboard.js"></script>
<body data-home-status="booting" data-home-shell="desktop" data-home-gui="mounted"><div class="home-host-shell"><section id="active-shell-root" class="active-shell-root" aria-live="polite">
<div id="home-desktop" class="home-desk-place" hidden></div></section></div>
<script type="module">
import "/apps/home/words.js";
import { createHomeDesk } from "/apps/home/home-desk-host.js";
import { createDeskStage, deskRoute } from "/apps/home/home-desk-stage.js";
const shell = createDeskStage(document.querySelector("#home-desktop"), { failed: (error) => window.failed.push(error.message) });
const TOKEN = "surface-token";
let serial = 0;
window.asked = [];
window.invite = "Ann invites you to write to each other on Home.\\n\\ndid:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
window.desk = () => desk;
window.failed = [];
const post = (message) => { shell.contentWindow.postMessage(message, "*"); return true; };
const summary = async () => (await fetch("/api/apps/home/summary")).json();
const launch = async (target, query = {}) => {
  serial += 1;
  if (target === "home-desk") {
    await fetch("/api/apps/home/desk/launch", { method: "POST" });
    return { target, attach_kind: "component", launch_status: "launched", capsule_id: "home-desk" };
  }
  // The Runtime gives a running app a name that says nothing of the app.
  const { attach_kind, title: called, app = target } = (await summary()).targets.find((entry) => entry.target === target) || {};
  if (attach_kind === "component") {
    const title = called;
    return { target, title, attach_kind: "component", launch_status: "launched", capsule_id: target, opening: "component-" + target.length + "-" + serial };
  }
  const title = (await summary()).targets.find((entry) => entry.target === target)?.title || target;
  const params = new URLSearchParams({ home_origin: location.origin, ...query });
  return { target, title, attach_kind: "iframe", route: "/apps/" + (query.view === "page" || query.settings ? target : app) + "/?" + params + "#home_token=" + "app-" + serial };
};
const desk = createHomeDesk({
  launch, desktop: () => ({ target: "home-gui", attach_kind: "iframe", route: deskRoute(location.origin, TOKEN) }), fetch: (url, init) => fetch(url, init), token: () => "home-session", post,
  // window.screenOf gives the screen of a running app instead.
  read: async (app) => window.screenOf?.(app) || (app.startsWith("component-6-") ? { revision: 3, nodes: [
    { kind: "heading", level: 1, spans: [{ style: "plain", text: "Invite" }] },
    { kind: "code", text: window.invite },
    { kind: "button", spans: [{ style: "plain", text: "Message" }], action: "open.chat-room." + "a".repeat(24), disabled: false },
    { kind: "file-picker-intent", spans: [{ style: "plain", text: "Choose a photo" }], action: "photo", disabled: false },
  ] } : ({ revision: 1, nodes: [
    { kind: "heading", level: 1, spans: [{ style: "plain", text: "A page of " + app }] },
    { kind: "button", spans: [{ style: "plain", text: "Save" }], action: "save", disabled: false },
  ] })),
  press: async (body, running) => { window.asked.push(["press", body.app, body.action, running]); return { ok: true, status: 204, text: "" }; },
  send: async (kind, body) => { window.asked.push([kind, body]); return {}; },
  copy: async (text) => { window.asked.push(["copy", text]); },
  choose: ({ app, ask }) => { window.asked.push(["choose", app]); window.choice = ask; },
  failed: (error) => window.failed.push(error.message),
  timers: { setTimeout: (run, ms) => setTimeout(run, ms), clearTimeout: (timer) => clearTimeout(timer) },
});
window.addEventListener("message", async (event) => {
  if (event.source !== shell.contentWindow || event.origin !== "null" || event.data?.homeToken !== TOKEN) return;
  const data = event.data;
  const reply = (result, error) => post({ type: "home:shell-response", requestId: data.requestId, result,
    error: error ? error.message : undefined, status: 0 });
  if (desk.message({ kind: "shell-frame", targetId: "home-gui" }, data, reply)) return;
  if (data.type === "home:shell-ready") {
    // Home can ask for an app before the desktop knows who is here.
    const early = new URLSearchParams(location.search).get("early");
    if (early) window.command({ command: "open-target", target: early, query: {} });
    // A browser without a memory of its own has no name either.
    if (!location.search.includes("nameless")) post({ type: "home:shell-context", browserContextId: "${BROWSER}" });
    post({ type: "home:shell-summary", summary: await summary() });
  } else if (data.type === "home:launch-target") {
    window.asked.push(["launch", data.target, data.query, data.inWindow === true]);
    const refused = await (await fetch("/launch?app=" + data.target)).text();
    if (refused) return reply(null, new Error(JSON.stringify({ error: refused })));
    const launched = await launch(data.target, data.query);
    if (launched.attach_kind === "component") desk.opened(launched);
    reply(launched);
  } else if (data.type === "home:refresh-summary") {
    post({ type: "home:shell-summary", summary: await summary() });
  } else if (data.type !== "home:form-factor") {
    window.asked.push([data.type, data.key || (data.lock ? "lock" : ""), data.value || ""]);
    if (data.type === "home:ui-preference") await window.held;
    reply(true);
  }
});
window.command = (message) => post({ type: "home:gui-command", ...message });
window.tellDesk = post;
window.refresh = async () => post({ type: "home:shell-summary", summary: await summary() });
window.place = shell;
window.again = async () => {
  const launched = await desk.launch({ shell_mode: "root" });
  shell.hidden = false;
  shell.src = launched.route;
  launched.shown();
};
await window.again();
</script>`;

// -- the person ----------------------------------------------------------------

// DESK_ENGINE=webkit tries the browser of a Mac, an iPhone and an iPad.
export const ENGINE = process.env.DESK_ENGINE || "chromium";
let browser;
export const endBrowser = async () => (await browser)?.close();
let shots = 0;

/** `quiet` says which words in the console belong to the test. */
export async function open(server, options, { quiet = [], query = "", at = null } = {}) {
  browser ??= importProductSmokePlaywright().then((engines) => engines[ENGINE].launch({ headless: true }));
  const context = await (await browser).newContext(options);
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  // The time that Home reads; without it, the time of the run.
  if (at) await page.clock.setFixedTime(at);
  const wrong = [];
  page.on("pageerror", (error) => wrong.push(error.stack || error.message));
  page.on("console", (message) => {
    // Home's page asks a few times before it starts a view again that ended.
    if (/status of (404|409)/.test(message.text()) && message.location().url?.includes("/api/apps/home/desk?")) return;
    if (quiet.some((known) => known.test(message.text()))) return;
    if (["error", "warning"].includes(message.type())) wrong.push(`${message.text()} ${message.location().url || ""}`);
  });
  await page.goto(`${server.url}${query}`);
  const desk = page;
  await desk.locator(".toolbar").waitFor();
  return {
    page, desk, wrong, context,
    frame: () => page.mainFrame(),
    window: (app) => desk.locator(`.window[data-target="${app}"]:not(.hidden)`),
    // The page of an app in its window.
    inside(app) {
      if (app === "system") return this.window(app).locator('[data-frame="settings"]');
      return this.window(app).frameLocator("iframe");
    },
    dock: (id) => desk.locator(`.taskbar-item[data-id="${id}"]`),
    cell: (id) => desk.locator(`[data-id="${id}"]`),
    async shot(name) {
      if (!SHOTS) return;
      await mkdir(SHOTS, { recursive: true });
      await page.waitForTimeout(300);
      await page.screenshot({ path: join(SHOTS, `${String((shots += 1)).padStart(2, "0")}-${name}.png`) });
    },
    async close() {
      await context.close();
      assert.deepEqual(wrong, [], "the console of the page stays quiet");
    },
  };
}

// `seen` says what was there instead.
export const until = async (what, holds, { ms = 8000, seen = () => "" } = {}) => {
  const end = Date.now() + ms;
  for (;;) {
    let value;
    try { value = await holds(); } catch (error) { value = undefined; if (Date.now() > end) throw error; }
    if (value) return value;
    if (Date.now() > end) assert.fail(`not in ${ms} ms: ${what} ${JSON.stringify(await seen())}`);
    await new Promise((resolve) => setTimeout(resolve, 40));
  }
};
// Where it is when it has come to rest.
export const rect = (locator) => locator.evaluate(async (node) => {
  await Promise.all(node.getAnimations().map((move) => move.finished.catch(() => {})));
  const box = node.getBoundingClientRect();
  return { x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
});
export const drag = async (page, from, to, steps = 8) => {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps });
  await page.mouse.up();
};

