// Home's desktop with the real pages of Chat, Browser, Wallet and Inbox in it,
// and the screen of People in Home's panel, for questions that stand where they
// belong. The Home page, the desktop and
// every app page are the product's own. What the Runtime would answer is
// invented here, and it holds the rules that matter: only Inbox's launch can
// answer, and Browser's yes needs the passkey.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname } from "node:path";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "../product-smoke-browser.mjs";

const root = new URL("../../capsules/", import.meta.url);
const principal = "did:elastos:fixture-questions";
const homeToken = "fixture-home-token";
export const NAME = "Maya Lindqvist";
const types = { ".css": "text/css", ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript",
  ".json": "application/json", ".png": "image/png", ".svg": "image/svg+xml", ".webp": "image/webp", ".woff2": "font/woff2",
  ".wasm": "application/wasm" };
const APPS = [["chat-room", "Chat"], ["browser", "Browser"], ["system", "System"], ["library", "Library"],
  ["marketplace", "Marketplace"], ["wallet", "Wallet"], ["people", "People"], ["inbox", "Inbox"], ["assistant", "Assistant"]];
const POLICY = { "chat-room": "hybrid", browser: "multi" };
// Apps whose own page is served. The others are a blank page.
const REAL = new Set(["home", "home-gui", "chat-room", "browser", "wallet", "inbox"]);
export const CONSENT = "Browser opens websites from this computer, or through another connection you chose in Browser settings. Websites can see the address they are opened from. You can turn this off at any time here in Inbox.";
export const PRESENCE = "Community members would see your name, your Profile ID, this Home's device address, and that your Home is online.";
const now = () => Math.floor(Date.now() / 1000);
// What People draws for a person without contacts (its own tests keep this file).
const INVITE = JSON.parse(await readFile(new URL("people/tests/screens.json", root), "utf8")).invite
  .map((node) => (node.kind === "code" ? { ...node, text: node.text.replace(/^.+(?= invites you)/, NAME) } : node));

/** A person that Maya knows, with their newest message. */
export function friend(name, text, { at = now(), outgoing = false, unread = false, messages } = {}) {
  const id = `direct:sha256:${name.toLowerCase().replace(/[^a-z]/g, "")}`;
  const last = text ? { text, created_at: at, outgoing } : undefined;
  return { conversation_id: id, display_name: name, removed: false, unread, last,
    messages: messages || (text ? [{ message_id: `${id}:1`, ...(outgoing ? { request_id: `${id}:r1` } : {}), direction: outgoing ? "outgoing" : "incoming",
      text, created_at: at, delivery_state: outgoing ? "receipt_settled" : "received" }] : []) };
}

export async function startHome(t, { friends = [], presence = null, consent = "off", contact = null, people = 0,
  posts = [], entries = [], inbox = true, alone = false } = {}) {
  const home = { errors: [], calls: [], launches: new Map(), stepUps: [], answers: [], presence, asked: 1794312000, consent,
    consentId: "ask-1", contact, friends, posts, opens: [], reads: [], heartbeats: 0, entries, inbox, launchFails: new Set(), summaryFails: 0, refuse: null };
  let serial = 0;
  let version = 0;
  home.changed = () => { version += 1; };
  const contacts = () => home.friends.map((one) => ({ contact_id: `contact:${one.conversation_id.slice(-24)}`, display_name: one.display_name,
    can_message: true, conversation_id: one.conversation_id }));

  function notices() {
    const entry = (more) => ({ severity: "attention", read: false, created_at: home.asked, ...more });
    const list = [...home.entries];
    if (home.presence === "requested") {
      list.push(entry({ id: "community-presence:permission", source_app: "chat-room", kind: "community_presence_request", asked_in: "chat-room",
        title: "Show yourself in Community?", body: PRESENCE, request_binding: { name: NAME },
        action_ref: { app: "inbox", action_id: `community-presence-always:${home.asked}` } }));
    }
    if (home.consent === "requested") {
      list.push(entry({ id: "browser-internet:permission", source_app: "browser", kind: "browser_internet_request", asked_in: "browser",
        title: "Let Browser open websites?", body: CONSENT, action_ref: { app: "inbox", action_id: `browser-internet-allow:${home.consentId}` } }));
    } else if (home.consent !== "off") {
      list.push(entry({ id: "browser-internet:permission", source_app: "browser", kind: "browser_internet_decision", severity: "info", read: true,
        title: "Browser access", body: home.consent === "granted" ? "Browser can open websites. Allowed with your passkey." : "Browser cannot open websites. Not allowed.",
        action_ref: { app: "inbox", action_id: home.consent === "granted" ? "browser-internet-turn-off:grant" : "browser-internet-request" } }));
    }
    if (home.contact) {
      list.push(entry({ id: `contact-request:${home.contact.id}`, source_app: "people", kind: "contact_request", title: `${home.contact.name} wants to add you`,
        body: "Then you can write to each other. They chose this name themselves.",
        action_ref: { app: "inbox", action_id: `contact-accept-request:${home.contact.id}` } }));
    }
    const counted = list.filter((one) => !one.asked_in);
    return { unread_count: counted.filter((one) => !one.read).length,
      attention_count: counted.filter((one) => one.severity === "attention").length, entries: list };
  }

  const summary = () => ({
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: { device_did: null, profile: { display_name: NAME, handle: null },
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" } },
    authority: { signed_in: true, principal_id: principal, session_id: "fixture-session", proof_binding_id: "fixture-binding", wallet_connected: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: principal, localhost_root: "localhost://fixture",
      layout: { taskbar: APPS.slice(0, 7).map(([id]) => id), desktop: {}, desktopLabels: {}, desktopHidden: APPS.map(([id]) => id),
        desktopIconsVisible: true, setupReminderDismissed: false }, recent_targets: [], session: null },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-gui", candidates: [{ name: "home-gui", title: "Desktop",
      description: "", route: "/apps/home-gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: { schema: "elastos.home.appearance/v1", revision: 0, theme: "dark", accent: "blue", accent_custom: "#4f7fff",
      dock_auto_hide: false, sounds: false, focus_mode: false, background_image_url: null, background_overlay_enabled: true,
      background_overlay_opacity: 0.55 },
    runtime: { running: true, kind: "local", version: null, running_capsules: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: contacts().length, contacts: contacts(), service_offer_count: 0, service_offers: [] },
    notifications: notices(),
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: "localhost://fixture/Desktop", objects: [], stale: false },
    targets: APPS.filter(([target]) => home.inbox || target !== "inbox").map(([target, title]) => ({ target, title, description: "",
      route: `/apps/${target}/`, attach_kind: target === "people" ? "component" : "iframe", role: "app", target_kind: "app", window_policy: POLICY[target] || "single",
      icon: [32, 64, 128, 256].map((size) => ({ size, route: `/apps/${target}/icons/icon-${size}.png` })) })),
  });

  const roomPoll = () => ({
    room_slug: "chat-room", display_name: NAME, expires_at: 4_000_000_000, latest_seq: home.posts.length,
    participants: Array.from({ length: people }, (_, n) => ({ display_name: n ? `Person ${n}` : NAME, device_label: "Home", last_seen_at: now(),
      member_did: `did:key:z6fixture${n}`, role: null, local_session_count: n ? 0 : 1, is_current_session: n === 0 })),
    objects: home.posts, community_presence: home.presence,
    transport: alone ? { configured: false, available: false, community_state: "isolated", status: "This Home has no chats with other people." }
      : { configured: true, available: true, community_joined: true, community_state: "live", connected_peer_count: 0, topic: "fixture", status: "" },
  });

  const json = (response, value, status = 200) => response.writeHead(status, { "access-control-allow-origin": "*", "cache-control": "no-store",
    "content-type": "application/json" }).end(JSON.stringify(value));
  const text = (response, value, status) => response.writeHead(status, { "access-control-allow-origin": "*", "content-type": "text/plain" }).end(value);
  const whose = (request) => home.launches.get(request.headers["x-elastos-home-token"]) || "";

  /** Inbox's answers, by the rules of the Runtime. */
  function answer(request, input) {
    home.answers.push({ by: whose(request), ...input });
    if (whose(request) !== "inbox") return [403, "Open Inbox from Home, then try again."];
    const [, action, id] = /^(.*):([^:]*)$/.exec(input.action_id) || [];
    if (home.refuse) return home.refuse;
    if (action?.startsWith("community-presence-")) {
      if (home.presence !== "requested" || id !== String(home.asked)) return [409, "This question is over."];
      home.presence = { always: "always", open: "while_open", later: "deferred", never: "refused" }[action.slice(19)];
    } else if (action === "browser-internet-allow") {
      const proof = home.stepUps.find((one) => one.token === input.step_up_token && !one.used);
      if (home.consent !== "requested" || id !== home.consentId) return [409, "This question is over."];
      if (!proof || proof.by !== "inbox" || proof.operation !== "browser.internet.grant" || proof.request.request_id !== id) return [403, "missing passkey"];
      proof.used = true;
      home.consent = "granted";
    } else if (action === "browser-internet-deny") {
      home.consent = "refused";
    } else if (action === "contact-accept-request" || action === "contact-decline-request") {
      if (home.contact?.id !== id) return [409, "This question is over."];
      if (action === "contact-accept-request") home.friends = [...home.friends, friend(home.contact.name, "")];
      home.contact = null;
    } else if (action !== "notification-read") return [501, `unsupported ${action}`];
    home.changed();
    return null;
  }

  async function api(request, response, url, input) {
    const path = url.pathname;
    const by = whose(request);
    // A test may answer for the Runtime, for example what Wallet reads.
    const own = await home.answer?.(`${request.method} ${path}`, input, by);
    if (own) return json(response, own.body, own.status);
    if (path === "/api/auth/passkeys") return json(response, { passkeys: [] });
    // The Runtime always names the person and the session. Without them each renewal is somebody else's sign-in, and
    // Home refuses what was asked for before it.
    if (path === "/api/auth/sessions/refresh") return json(response, { ...summary().authority, home_token: homeToken });
    if (path === "/api/auth/passkey-step-up/begin") {
      const id = `ceremony-${home.stepUps.length + 1}`;
      home.stepUps.push({ id, token: `proof-${id}`, by: home.launches.get(input.app_token) || "", operation: input.operation, request: input.request });
      return json(response, { schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: id,
        options: { publicKey: { challenge: "YWJj", rpId: "127.0.0.1", allowCredentials: [], userVerification: "required", timeout: 60000 } } });
    }
    if (path === "/api/auth/passkey-step-up/complete") {
      return json(response, { schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: `proof-${input.ceremony_id}` });
    }
    if (path === "/api/auth/passkey-step-up/cancel") return json(response, { status: "cancelled" });
    if (path === "/api/home/publisher-trust/waiting") return json(response, { requests: [], trusted_publishers: [] });
    if (path === "/api/apps/home/runtime/ensure") return json(response, { ready: true, running: true });
    if (path === "/api/apps/home/events") {
      const cursor = String(version);
      const old = url.searchParams.get("cursor") || "";
      const events = old && old !== cursor ? [{ kind: "inbox.changed", scope: "inbox" }] : [];
      return json(response, { schema: "elastos.home.events/v1", events, cursor });
    }
    if (path === "/api/apps/home/summary") return json(response, summary());
    if (path === "/api/apps/home/frame") {
      return json(response, { revision: 1, nodes: url.searchParams.get("app")?.startsWith("opening-") ? INVITE : [] });
    }
    if (path === "/api/apps/home/state") return json(response, { saved: true });
    if (path === "/api/apps/home/launch") {
      const { target, query = {} } = input;
      if (home.launchFails.delete(target)) return text(response, "no", 500);
      const token = `fixture-${target}-${serial += 1}`;
      home.launches.set(token, target);
      if (target === "people") {
        return json(response, { target, attach_kind: "component", title: "People", capsule_id: target, launch_status: "launched", opening: `opening-${serial}` });
      }
      return json(response, { target, attach_kind: "iframe", title: APPS.find(([id]) => id === target)?.[1] || "Desktop", capsule_id: target,
        launch_status: "launched", expires_at: now() + 3600, route: `/apps/${target}/?${new URLSearchParams({ ...query, home_origin: url.origin })}#home_token=${token}` });
    }
    if (path === "/api/apps/inbox/summary" && home.summaryFails) { home.summaryFails -= 1; return text(response, "no", 500); }
    if (path === "/api/apps/inbox/summary") return by === "inbox" ? json(response, { wallet_session: false, notifications: notices() }) : text(response, "no", 403);
    if (path === "/api/apps/inbox/actions") {
      const refused = answer(request, input);
      return refused ? text(response, refused[1], refused[0]) : json(response, { message: "Saved." });
    }
    if (path === "/api/apps/browser/internet") {
      if (input?.action === "request") {
        assert.equal(by === "browser" || by === "inbox", true, "only Browser and Inbox ask");
        if (home.consent !== "granted") { home.consent = "requested"; home.consentId = `ask-${home.opens.length}-${serial += 1}`; home.changed(); }
      }
      return json(response, { status: home.consent, stop_pending: false, request_id: home.consent === "granted" ? home.consentId : undefined,
        request: home.consent === "requested" ? { request_id: home.consentId, resource: "localhost://browser/internet", text: CONSENT, expires_at: now() + 1800 } : null });
    }
    if (path === "/api/apps/browser/summary") return json(response, { principal_id: principal, net: { exit_provider: { remote_carrier_exits: [] } }, engine: { recoverable_page: null } });
    if (path === "/api/apps/browser/open") { home.opens.push(input.url); return json(response, { schema: "elastos.browser.open-accepted/v1", status_url: "/api/apps/browser/open/fixture" }); }
    if (path === "/api/apps/browser/open/fixture") return json(response, { schema: "elastos.browser.open-status/v1", status: "pending" });
    if (path === "/api/apps/chat-room/summary") return json(response, { room_slug: "chat-room", pending_count: 0, active_session_count: 0, browser_access_allowed: alone,
      transport: roomPoll().transport });
    if (path === "/api/apps/chat-room/session/start") {
      if (home.presence === null) { home.presence = "requested"; home.changed(); }
      return json(response, { status: "connected", display_name: NAME, expires_at: 4_000_000_000, poll: roomPoll() });
    }
    if (path === "/api/apps/chat-room/poll") { home.reads.push(["community", input.mark_read === true]); return json(response, roomPoll()); }
    if (path === "/api/apps/chat-room/presence") { home.heartbeats += 1; return json(response, {}); }
    if (path === "/api/apps/chat-room/community-presence/request") {
      assert.equal(by, "chat-room");
      home.presence = "requested"; home.asked += 1; home.changed();
      return json(response, { community_presence: home.presence });
    }
    if (path === "/api/apps/chat-room/direct/conversations") {
      const lines = url.searchParams.get("last_messages") === "true";
      return json(response, { community_unread: false, conversations: home.friends.map(({ messages, last, ...row }) => ({ ...row, ...(lines && last ? { last } : {}) })) });
    }
    const [, id] = /^\/api\/apps\/chat-room\/direct\/conversations\/([^/]+)\/messages$/.exec(path) || [];
    if (id) {
      const one = home.friends.find((row) => row.conversation_id === decodeURIComponent(id));
      home.reads.push([one.display_name, url.searchParams.get("mark_read") === "true"]);
      if (url.searchParams.get("mark_read") === "true") one.unread = false;
      return json(response, { conversation_id: one.conversation_id, messages: one.messages });
    }
    return json(response, { error: "not in this fixture" }, 404);
  }

  const server = createServer(async (request, response) => {
    const url = new URL(request.url, `http://${request.headers.host}`);
    try {
      if (request.method === "OPTIONS") {
        return response.writeHead(204, { "access-control-allow-origin": "*", "access-control-allow-methods": "GET,POST,OPTIONS",
          "access-control-allow-headers": "content-type,x-elastos-home-token,accept" }).end();
      }
      if (url.pathname === "/api/apps/home/events/stream") {
        return response.writeHead(200, { "access-control-allow-origin": "*", "cache-control": "no-store", "content-type": "text/event-stream" }).write(": open\n\n");
      }
      if (url.pathname.startsWith("/api/")) {
        const chunks = [];
        for await (const chunk of request) chunks.push(chunk);
        const body = Buffer.concat(chunks).toString();
        const input = body ? JSON.parse(body) : undefined;
        home.calls.push({ path: url.pathname, by: whose(request), input });
        return await api(request, response, url, input);
      }
      const [, app, file] = /^\/apps\/([a-z-]+)\/(.*)$/.exec(url.pathname) || [];
      let body;
      if (app && (REAL.has(app) || file) && !file?.includes("..")) {
        body = await readFile(new URL(`${app}/browser/${file || "index.html"}`, root))
          .catch(() => readFile(new URL(`${app}/${file}`, root))).catch(() => undefined);
      } else if (APPS.some(([id]) => id === app)) body = `<!doctype html><title>${app}</title><p>${app}</p>`;
      if (body === undefined) return response.writeHead(404, { "access-control-allow-origin": "*" }).end();
      response.writeHead(200, { "access-control-allow-origin": "*", "cache-control": "no-store",
        "content-type": types[file ? extname(file) : ".html"] || "application/octet-stream" }).end(body);
    } catch (error) {
      home.errors.push(String(error?.stack || error));
      if (!response.headersSent) json(response, { error: "fixture failure" }, 500);
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());

  home.visit = async ({ phone = false, viewport = phone ? { width: 390, height: 844 } : { width: 1440, height: 900 }, scale = 1, script } = {}) => {
    const context = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, deviceScaleFactor: scale });
    if (script) await context.addInitScript(script);
    // The device's own passkey sheet. It says yes unless the test says otherwise.
    await context.addInitScript(() => {
      if (window.top !== window) return;
      window.passkey = "yes";
      const bytes = () => new Uint8Array([1, 2, 3]).buffer;
      Object.defineProperty(navigator, "credentials", { value: { get: async () => {
        window.passkeyAsked = (window.passkeyAsked || 0) + 1;
        if (window.passkey !== "yes") throw new DOMException("The operation either timed out or was not allowed.", "NotAllowedError");
        return { id: "fixture", rawId: bytes(), type: "public-key", authenticatorAttachment: "platform", getClientExtensionResults: () => ({}),
          response: { clientDataJSON: bytes(), authenticatorData: bytes(), signature: bytes(), userHandle: null } };
      } } });
    });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    page.on("pageerror", (error) => home.errors.push(String(error?.stack || error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/apps/home/`);
    await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    await page.waitForFunction(() => document.querySelector("#active-shell-frame")?.src.includes("/apps/home-gui/"));
    const desktop = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
    await desktop.waitForFunction(() => document.body?.dataset.homeStatus === "ready");
    const windowOf = (target) => desktop.locator(`.window[data-target="${target}"]`);
    return {
      page, desktop, windowOf, phone,
      /** Presses the app's icon and gives its page. */
      async open(target) {
        const icon = desktop.locator(`#taskbar-targets .taskbar-item[data-target="${target}"]:visible, #phone-home .phone-home-app[data-target="${target}"]:visible`);
        await icon.first().click();
        return (await windowOf(target).locator("iframe.window-frame[src]").elementHandle()).contentFrame();
      },
      question: (target) => desktop.frameLocator(`.window[data-target="${target}"] .window-question.is-shown iframe`),
      notice: () => desktop.frameLocator("#home-notification-toast .window-question.is-shown iframe"),
      /** Something changed on this Home. Its page hears of it as always. */
      async refresh() {
        home.changed();
        await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      },
      badge: () => desktop.locator("#toolbar-inbox-count").textContent(),
      noErrors: () => assert.deepEqual(home.errors, [], "Home ran without script errors"),
    };
  };
  return home;
}
