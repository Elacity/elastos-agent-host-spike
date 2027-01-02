#!/usr/bin/env node
// Share one file with one person, through the real Home host and the real
// desktop in Chromium. The fixture gateway keeps who has what; it answers the
// sheet as gateway_share_person.rs does. Library is an app that Home draws, and
// only names the file: every request of the sheet carries Home's own token.

import { realDesktop } from "./lib/home-desk-server.mjs";
import { answerScreens, createHome, plain } from "./lib/app-screen-fixture.mjs";
import { existsSync, readFileSync } from "node:fs";
import { extname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const capsuleRoot = join(fileURLToPath(new URL("../", import.meta.url)), "capsules");
// Prints each finished screen as a line "PNG <name> <base64>".
const pictures = process.env.HOME_SHARE_PICTURES === "1";
const HOME_TOKEN = "fixture-home-authority";
const principalRoot = "localhost://Users/fixture";
const documentsUri = `${principalRoot}/Documents`;
const contractUri = `${documentsUri}/Rent contract 2027.pdf`;
const listUri = `${documentsUri}/Birthday list.txt`;
const TITLES = { library: "Library", people: "People", "chat-room": "Chat" };
// The apps that Home draws, by their runs.
const apps = { runs: {}, library: null };
const HOUR_AGO = Math.floor(Date.now() / 1000) - 3600;

const people = [
  { id: "did:key:z6MkJonasA", name: "Jonas", mark: null },
  { id: "did:key:z6MkAinoB", name: "Aino", mark: null },
  { id: "did:key:z6MkPriyaE", name: "Priya", mark: null },
  { id: "did:key:z6MkMum", name: "Mum", mark: null },
];
const files = new Map([
  [contractUri, { mime: "application/pdf", size: 482_000, revision: "rev:contract", access: [], everyone: null }],
  [listUri, { mime: "text/plain", size: 1_024, revision: "rev:list", access: [], everyone: { contacts: 4 } }],
  [`${documentsUri}/Cinnamon buns.txt`, { mime: "text/plain", size: 2_048, revision: "rev:buns", access: [], everyone: null }],
]);
const state = { launches: [], unknown: [], errors: [], shares: [], refuse: null };
const pageErrors = [];
let launchSerial = 0;

function assert(condition, message, details = undefined) {
  if (condition) return;
  throw new Error(`${message}${details === undefined ? "" : `\n${JSON.stringify(details, null, 2)}`}`);
}

function isolationHeaders(req, extra = {}) {
  const headers = {
    "cache-control": "no-store",
    "cross-origin-opener-policy": "same-origin",
    "cross-origin-embedder-policy": "require-corp",
    ...extra,
  };
  if (req.headers.origin === "null") {
    headers["access-control-allow-origin"] = "null";
    headers.vary = "Origin";
  }
  return headers;
}

function send(req, res, status, body, headers) {
  res.writeHead(status, isolationHeaders(req, { "content-length": body.length, ...headers }));
  res.end(body);
}

function json(req, res, status, value) {
  send(req, res, status, Buffer.from(JSON.stringify(value)), { "content-type": "application/json; charset=utf-8" });
  return true;
}

const TYPES = {
  ".css": "text/css; charset=utf-8", ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8", ".json": "application/json; charset=utf-8", ".png": "image/png",
  ".svg": "image/svg+xml", ".webp": "image/webp", ".woff2": "font/woff2",
};

function staticPath(pathname) {
  for (const [prefix, root] of [
    ["/apps/home/", join(capsuleRoot, "home/browser")],
  ]) {
    if (!pathname.startsWith(prefix)) continue;
    const candidate = resolve(root, decodeURIComponent(pathname.slice(prefix.length)) || "index.html");
    const escaped = relative(root, candidate);
    return escaped.startsWith(`..${sep}`) || escaped === ".." || isAbsolute(escaped) ? null : candidate;
  }
  return null;
}

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const text = Buffer.concat(chunks).toString("utf8");
  return text ? JSON.parse(text) : null;
}

const nameOf = (uri) => uri.split("/").pop();

function shareApi(req, res, what, body) {
  state.shares.push({ what, body, token: req.headers["x-elastos-home-token"] || "" });
  if (req.headers["x-elastos-home-token"] !== HOME_TOKEN) return json(req, res, 403, { error: "home only" });
  const refused = (status, code, message) => json(req, res, status, { status: "error", code, message });
  if (state.refuse?.what === what) {
    const { status, code, message } = state.refuse;
    state.refuse = null;
    return refused(status, code, message);
  }
  const schema = "elastos.home.share-file/v1";
  if (what === "list") {
    const shared = [...files].filter(([, file]) => file.access.length || file.everyone);
    return json(req, res, 200, { schema, files: shared.map(([uri, file]) => ({
      uri, name: nameOf(uri), size_bytes: file.size, here: true, since: HOUR_AGO, everyone: file.everyone, access: file.access,
    })) });
  }
  const file = files.get(body.uri);
  if (!file) return refused(404, "not_found", "This file is no longer in your Library.");
  if (what === "look") {
    return json(req, res, 200, {
      schema, people, access: file.access, everyone: file.everyone,
      file: { uri: body.uri, name: nameOf(body.uri), size_bytes: file.size, mime: file.mime, revision: file.revision },
    });
  }
  if (what === "send") {
    const person = people.find((one) => one.id === body.person);
    if (!file.access.some((one) => one.id === person.id)) {
      file.access.unshift({ id: person.id, name: person.name, since: HOUR_AGO, earlier_version: false, contact: true });
    }
    return json(req, res, 200, {
      schema, name: person.name, conversation: "direct:jonas", arrived: true, note_sent: body.note ? true : null,
    });
  }
  if (body.person) file.access = file.access.filter((one) => one.id !== body.person);
  else file.everyone = null;
  return json(req, res, 200, { schema, stopped: true });
}

function homeSummary() {
  const none = { local_offer_count: 0, remote_offer_count: 0, available_local_offer_count: 0, available_remote_offer_count: 0 };
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" },
    app: { id: "home", route: "/apps/home/" },
    identity: {
      device_did: null, profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
    },
    authority: { signed_in: true, principal_id: "did:elastos:fixture-share", session_id: "fixture-session", proof_binding_id: "fixture-binding", wallet_connected: false },
    browser_state: {
      schema: "elastos.home.browser-state/v1", principal_id: "did:elastos:fixture-share", localhost_root: principalRoot, layout: null, recent_targets: [],
      session: { browser_context_id: "browser:00112233445566778899aabbccddeeff", root_shell: "home-desk", windows: [] },
    },
    active_shell: {
      schema: "elastos.home.active-shell/v1", active: "home-desk",
      candidates: [{ name: "home-desk", title: "Desktop", description: "Fixture Desktop", route: "/apps/home/gui/", role: "shell", trust_state: "trusted", launchable: true }],
    },
    appearance: {
      schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff", dock_auto_hide: false, sounds: false,
      focus_mode: false, background_image_url: null, background_overlay_enabled: false, background_overlay_opacity: 0,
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
      schema: "elastos.runtime.services/v1", ...none, local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [],
      grant_model: "principal_scoped_provider_grant", carrier_contract: "", capsule_contract: "",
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
    targets: ["chat-room", "people", "library"].map((target) => ({
      target, title: TITLES[target], description: "", role: "app", target_kind: "app", attach_kind: "screen", route: "",
    })),
  };
}

async function handleApi(req, res, url) {
  const path = url.pathname;
  if (req.method === "OPTIONS" && path.startsWith("/api/")) {
    res.writeHead(204, isolationHeaders(req, {
      "access-control-allow-methods": "GET, POST, PUT, DELETE, HEAD",
      "access-control-allow-headers": "content-type,x-elastos-home-token,last-event-id,if-match,if-none-match,range",
    }));
    res.end();
    return true;
  }
  if (path === "/api/auth/sessions/refresh") {
    return json(req, res, 200, { home_token: HOME_TOKEN, principal_id: "did:elastos:fixture-share", session_id: "fixture-session", proof_binding_id: "fixture-binding" });
  }
  if (path === "/api/apps/home/summary") return json(req, res, 200, homeSummary());
  if (path === "/api/apps/home/runtime/ensure") return json(req, res, 200, { ready: true });
  if (path === "/api/apps/home/events") return json(req, res, 200, { events: [], cursor: "" });
  if (path.endsWith("/events/stream")) {
    res.writeHead(200, isolationHeaders(req, { "content-type": "text/event-stream" }));
    res.write(": fixture\n\n");
    return true;
  }
  if (path === "/api/apps/home/state") return json(req, res, 200, { saved: true });
  const share = path.match(/^\/api\/apps\/home\/share-file\/(look|send|stop|list)$/);
  if (share && req.method === "POST") return shareApi(req, res, share[1], await readBody(req));
  if (path === "/api/apps/home/launch" && req.method === "POST") {
    const input = await readBody(req);
    const target = String(input?.target || "");
    if (!TITLES[target]) return json(req, res, 404, { error: "Home target not found" });
    launchSerial += 1;
    state.launches.push({ target, query: input?.query || {} });
    const run = apps.runs[input?.query?.run] ? input.query.run : `run-${launchSerial}`, app_token = `${target}-launch-${launchSerial}`;
    const app = apps.runs[run] ||= createHome();
    if (!app.revision) app.present(plain(TITLES[target]));
    app.tokens.add(app_token);
    if (target === "library") apps.library = app;
    return json(req, res, 200, {
      target, title: TITLES[target], attach_kind: "screen", launch_status: "launched", expires_at: Math.floor(Date.now() / 1000) + 3600,
      route: "", capsule_id: run, app: target, run, window: 0, app_token,
    });
  }
  if (path.startsWith("/api/")) {
    state.unknown.push(`${req.method} ${path}`);
    return json(req, res, 404, { error: "fixture route not found" });
  }
  return false;
}

const server = realDesktop.createServer(async (req, res) => {
  try {
    const url = new URL(req.url || "/", "http://127.0.0.1");
    const answer = (status, body, type = "application/json") => res.writeHead(status, isolationHeaders(req, { "content-type": type }))
      .end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
    if (await answerScreens(apps, { request: req, response: res, url, send: answer }) !== false) return;
    if (await handleApi(req, res, url)) return;
    const path = staticPath(url.pathname);
    if (!path || !existsSync(path)) return void json(req, res, 404, { error: "fixture route not found", path: url.pathname });
    send(req, res, 200, readFileSync(path), {
      "content-type": TYPES[extname(path)] || "application/octet-stream", "cross-origin-resource-policy": "cross-origin",
    });
  } catch (error) {
    state.errors.push(String(error?.stack || error));
    if (!res.headersSent) json(req, res, 500, { error: String(error?.message || error) });
    else res.end();
  }
});

async function waitFor(check, label, timeoutMs = 15_000) {
  const startedAt = Date.now();
  while (Date.now() - startedAt <= timeoutMs) {
    assert(state.errors.length === 0, `fixture failed while waiting for ${label}`, state.errors);
    if (await check()) return;
    await new Promise((again) => setTimeout(again, 40));
  }
  throw new Error(`timed out waiting for ${label}: ${JSON.stringify({ pageErrors, state })}`);
}

await new Promise((listening) => server.listen(0, "127.0.0.1", listening));
const origin = `http://127.0.0.1:${server.address().port}`;
const { chromium } = await importProductSmokePlaywright();
const browser = await chromium.launch({
  ...productSmokeLaunchOptions(),
  ...(process.env.ELASTOS_BROWSER_EXECUTABLE ? { executablePath: process.env.ELASTOS_BROWSER_EXECUTABLE } : {}),
  headless: true,
  args: ["--no-first-run", "--disable-extensions", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"],
});

/// One Home with an open Library, in a window of this size.
async function openHome(viewport, phone = false) {
  const context = await browser.newContext({ viewport, locale: "en-GB", hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1 });
  const page = await context.newPage();
  page.on("pageerror", (error) => pageErrors.push(String(error?.stack || error).slice(0, 600)));
  await page.goto(`${origin}/apps/home/`, { waitUntil: "domcontentloaded" });
  await page.locator('body[data-home-status="ready"] #desktop').waitFor();
  await page.evaluate(() => window.postMessage({ type: "home:open-target", target: "library", query: {} }, location.origin));
  await page.locator('section.window[data-target="library"]').getByRole("heading", { name: "Library" }).waitFor();
  const sheet = page.locator("#home-share");
  return {
    page, sheet, context,
    async share(name) {
      apps.library.notice({ home_opens: { share: `${documentsUri}/${name}` } });
      await sheet.waitFor();
      await waitFor(() => sheet.evaluate((node) => node.getAttribute("aria-busy") === null), "the sheet");
      // Home takes no press that began before the sheet was there.
      await page.waitForFunction(() => {
        const since = window.__shareShown ??= new Map();
        const node = document.querySelector("#home-share").firstElementChild;
        if (!since.has(node)) since.set(node, performance.now());
        return performance.now() - since.get(node) > 520;
      });
    },
    async settled(text) {
      await sheet.getByText(text).first().waitFor();
      await page.waitForFunction(() => {
        const since = window.__shareShown ??= new Map();
        const node = document.querySelector("#home-share").firstElementChild;
        if (!since.has(node)) since.set(node, performance.now());
        return performance.now() - since.get(node) > 520;
      });
    },
    async picture(name) {
      if (!pictures) return;
      const png = await page.screenshot({ type: "png" });
      console.log(`PNG ${name} ${png.toString("base64")}`);
    },
  };
}

const button = (home, name) => home.sheet.getByRole("button", { name, exact: true });
const words = (home) => home.sheet.evaluate((node) => node.innerText.replace(/\s+/g, " "));

async function deskJourney() {
  const home = await openHome({ width: 1440, height: 900 });
  await home.share("Rent contract 2027.pdf");
  assert((await home.sheet.locator("h1").innerText()) === "Share “Rent contract 2027”", "the sheet names the file", await words(home));
  assert((await words(home)).includes("PDF · 482.0 KB"), "the sheet says what kind of file it is", await words(home));
  const names = await home.sheet.getByRole("radio").evaluateAll((nodes) => nodes.map((node) => node.innerText.split("\n").pop()));
  assert(names.join() === "Jonas,Aino,Priya,Mum", "the sheet shows a face for each contact", names);
  assert(await button(home, "Choose a person").isDisabled(), "nothing can be sent before a face is pressed");

  // A press that no person made chooses nobody.
  await home.sheet.getByRole("radio").first().evaluate((node) => node.click());
  assert(await home.sheet.locator('[aria-checked="true"]').count() === 0, "only a person's own press chooses");

  await home.sheet.getByRole("radio", { name: "Jonas" }).click();
  assert(!(await button(home, "Send to Jonas").isDisabled()), "the button says to whom");
  assert((await words(home)).includes("Only Jonas can open it, while your Home is open. You can stop sharing any time. "
    + "A copy that Jonas saved stays with Jonas."), "the sheet says what a copy means", await words(home));
  assert(!state.shares.some((one) => one.what === "send"), "choosing a face sends nothing");
  await home.sheet.getByPlaceholder("Add a message").fill("Please sign on page 3.");
  await home.picture("share-1-choose");

  // The keyboard walks along the faces.
  await home.sheet.getByRole("radio", { name: "Jonas" }).focus();
  await home.page.keyboard.press("ArrowRight");
  await button(home, "Send to Aino").waitFor();
  await home.page.keyboard.press("ArrowLeft");
  await button(home, "Send to Jonas").click();
  await home.settled("Sent to Jonas");
  await home.picture("share-2-sent");
  const sent = state.shares.filter((one) => one.what === "send");
  assert(sent.length === 1 && sent[0].token === HOME_TOKEN, "one message goes out, with Home's own token", sent);
  const { request_id: requestId, ...body } = sent[0].body;
  assert(/^share-[0-9a-f-]{36}$/.test(requestId), "the press has a name of its own", requestId);
  assert(JSON.stringify(body) === JSON.stringify({
    uri: contractUri, revision: "rev:contract", person: people[0].id, note: "Please sign on page 3.",
  }), "Home sends the version that the person saw", body);
  await button(home, "Open chat").click();
  await waitFor(() => state.launches.some((one) => one.target === "chat-room" && one.query.conversation_id === "direct:jonas"), "the chat");

  await home.context.close();
}

async function whoHasIt() {
  const home = await openHome({ width: 1440, height: 900 });
  await home.share("Rent contract 2027.pdf");
  assert((await words(home)).includes("Who can open it"), "the sheet shows who has it", await words(home));
  await home.picture("share-3-who");
  await button(home, "Stop sharing with Jonas").click();
  await home.settled("can't open it any more. A copy that");
  const stopped = state.shares.at(-2);
  assert(stopped.what === "stop" && JSON.stringify(stopped.body) === JSON.stringify({ uri: contractUri, person: people[0].id }),
    "one press takes it back from that person", stopped);
  assert(!(await words(home)).includes("Who can open it"), "nobody has it any more", await words(home));
  await home.picture("share-4-stopped");
  await home.page.keyboard.press("Escape");
  await waitFor(() => home.sheet.evaluate((node) => !node.open && !node.firstChild), "an empty, closed sheet");

  // What all contacts can open is taken back in the same place.
  await home.share("Birthday list.txt");
  assert((await words(home)).includes("All 4 contacts"), "the sheet says that all contacts have it", await words(home));
  await home.page.keyboard.press("Escape");

  // Who had it long ago, and who is no contact any more.
  files.get(contractUri).access = [
    { id: people[1].id, name: "Aino", since: HOUR_AGO, earlier_version: true, contact: true },
    { id: "did:key:z6MkGone", name: "Old friend", since: HOUR_AGO, earlier_version: false, contact: false },
  ];
  await home.share("Birthday list.txt");
  await home.settled("All 4 contacts");
  await button(home, "Stop sharing with all contacts").click();
  await home.settled("Copies that they saved stay with them.");
  assert(JSON.stringify(state.shares.filter((one) => one.what === "stop").at(-1).body) === JSON.stringify({ uri: listUri }),
    "all contacts lose it with one press");
  await home.page.keyboard.press("Escape");
  await home.share("Rent contract 2027.pdf");
  await home.settled("Has an earlier version");
  assert((await words(home)).includes("No contact any more, so it does not open"), "the sheet tells what each has", await words(home));
  await home.context.close();
}

// One file that all contacts have, and single people too.
async function bothWays() {
  Object.assign(files.get(listUri), { access: [], everyone: { contacts: 4 } });
  const home = await openHome({ width: 1100, height: 760 });
  await home.share("Birthday list.txt");
  await home.sheet.getByRole("radio", { name: "Jonas" }).click();
  const both = "Jonas can open it, and so can all your contacts";
  assert((await words(home)).includes(`${both}, while your Home is open.`), "the sheet does not say only Jonas", await words(home));
  await button(home, "Send to Jonas").click();
  await home.settled("Sent to Jonas");
  assert((await words(home)).includes(`${both}, while your Home is open.`), "nor after sending", await words(home));
  await button(home, "Done").click();

  await home.share("Birthday list.txt");
  await button(home, "Stop sharing with Jonas").click();
  await home.settled("You took it back from");
  assert((await words(home)).includes("all your contacts can still open it, and so can Jonas."),
    "after Stop the sheet says that Jonas still has it as a contact", await words(home));
  assert((await words(home)).includes("All 4 contacts"), "all contacts are still in the list", await words(home));

  await home.sheet.getByRole("radio", { name: "Aino" }).click();
  await button(home, "Send to Aino").click();
  await home.settled("Sent to Aino");
  await button(home, "Done").click();
  await home.share("Birthday list.txt");
  await button(home, "Stop sharing with all contacts").click();
  await home.settled("Copies that they saved stay with them.");
  assert((await words(home)).includes("Your other contacts can't open it any more, but Aino still can."),
    "the sheet says who still has it", await words(home));
  await home.context.close();
}

async function refusals() {
  const home = await openHome({ width: 1100, height: 760 });
  // Home's own words, and the person keeps what they wrote.
  await home.share("Rent contract 2027.pdf");
  await home.sheet.getByRole("radio", { name: "Mum" }).click();
  await home.sheet.getByPlaceholder("Add a message").fill("For you");
  state.refuse = { what: "send", status: 409, code: "stale_revision", message: "This file changed a moment ago. Look at it and send it again." };
  await button(home, "Send to Mum").click();
  await home.settled("This file changed a moment ago.");
  assert(await home.sheet.getByPlaceholder("Add a message").inputValue() === "For you", "the message stays");
  await button(home, "Send to Mum").click();
  await home.settled("Sent to Mum");
  const presses = state.shares.filter((one) => one.what === "send").slice(-2).map((one) => one.body.request_id);
  assert(presses[0] !== presses[1], "after a no, a new press is a new message", presses);
  await button(home, "Done").click();

  // A name from outside cannot turn the words around it.
  people[0].name = "Jonas‮";
  await home.share("Cinnamon buns.txt");
  await home.sheet.getByRole("radio").first().click();
  assert((await words(home)).includes("Only Jonas� can open it"), "a direction mark is shown as a sign", await words(home));
  people[0].name = "Jonas";
  await home.page.keyboard.press("Escape");

  // Among many people a field finds one, and two of one name are told apart.
  const few = [...people];
  for (let at = 0; at < 12; at += 1) people.push({ id: `did:key:z6MkMany${at}`, name: `Friend ${at}`, mark: null });
  people.push({ id: "did:key:z6MkZoe1", name: "Zoe", mark: "…kZoe1" }, { id: "did:key:z6MkZoe2", name: "Zoe", mark: "…kZoe2" });
  await home.share("Cinnamon buns.txt");
  await home.sheet.getByRole("radio", { name: "Friend 3" }).click();
  await home.sheet.getByLabel("Find a person").fill("zoe");
  await button(home, "Choose a person").waitFor();
  const found = await home.sheet.getByRole("radio").evaluateAll((nodes) => nodes.map((node) => node.innerText.replace(/\s+/g, " ")));
  assert(found.join() === "Z Zoe …kZoe1,Z Zoe …kZoe2", "the field finds a person, and nobody out of sight stays chosen", found);
  await home.picture("share-6-many");
  people.splice(0, people.length, ...few);
  await button(home, "Close").click();

  // Without a contact there is nobody to choose.
  const known = people.splice(0);
  // Somebody who is no contact any more loses the file here too, and the sheet says so.
  files.get(listUri).access = [{ id: "did:key:z6MkGone", name: "Old friend", since: HOUR_AGO, earlier_version: false, contact: false }];
  await home.share("Birthday list.txt");
  await home.settled("You have no contacts yet.");
  state.refuse = { what: "stop", status: 500, code: "failed", message: "Home could not do this. Try again." };
  await button(home, "Stop sharing with Old friend").click();
  await home.sheet.getByText("Home could not do this. Try again.").waitFor({ timeout: 8_000 });
  await button(home, "Stop sharing with Old friend").click();
  await home.sheet.getByText("can't open it any more. A copy that").waitFor({ timeout: 8_000 });
  assert(!(await words(home)).includes("Who can open it"), "nobody has it any more", await words(home));
  await home.page.keyboard.press("Escape");
  await home.share("Cinnamon buns.txt");
  await home.settled("You have no contacts yet.");
  await button(home, "Add somebody").click();
  await waitFor(() => state.launches.some((one) => one.target === "people"), "People");
  people.push(...known);
  await home.context.close();
}

async function phone() {
  files.get(contractUri).access = [];
  const home = await openHome({ width: 390, height: 844 }, true);
  await home.share("Rent contract 2027.pdf");
  await home.settled("Someone new");
  await home.sheet.getByRole("radio", { name: "Jonas" }).tap();
  await button(home, "Send to Jonas").waitFor();
  const box = await home.sheet.boundingBox();
  assert(Math.abs(box.x) < 1 && Math.abs(box.width - 390) < 1 && Math.abs(box.y + box.height - 844) < 1,
    "on a phone the sheet comes from the lower edge", box);
  const wide = await home.sheet.evaluate((node) => node.scrollWidth - node.clientWidth);
  assert(wide <= 0, "nothing on the sheet is cut at the side", wide);
  for (const node of await home.sheet.locator("button:visible").all()) {
    const size = await node.boundingBox();
    if (await node.getAttribute("aria-label") === "Close") continue;
    assert(size.height >= 44, "a finger finds every button", { text: await node.innerText(), size });
  }
  await home.picture("share-1-choose-phone");
  await button(home, "Send to Jonas").tap();
  await home.settled("Sent to Jonas");
  await home.picture("share-2-sent-phone");
  await button(home, "Done").tap();
  await home.share("Rent contract 2027.pdf");
  await home.settled("Who can open it");
  await home.picture("share-3-who-phone");
  await home.context.close();
}

try {
  await deskJourney();
  await whoHasIt();
  await bothWays();
  await refusals();
  await phone();
  const foreign = state.shares.filter((one) => one.token !== HOME_TOKEN);
  assert(foreign.length === 0, "no request of the sheet carries an app's token", foreign);
  assert(pageErrors.length === 0, "no page reports an error", pageErrors);
  console.log(JSON.stringify({ ok: true, requests: state.shares.length }));
} finally {
  await browser.close();
  server.closeAllConnections();
  await new Promise((closed) => server.close(closed));
}
