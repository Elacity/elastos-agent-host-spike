// Every app of Home as a person meets it on a first day: its real page files,
// with something in it to press. What the computer would answer stands here.
import { readFileSync } from "node:fs";
import { json, openLibraryPage } from "./app-page-fixture.mjs";
import { inertSystemApiResponse, makeAppearanceRecord, makeSystemSummary } from "../system-uiux-fixture.mjs";

const HOME = "https://home.example";
const seconds = () => Math.floor(Date.now() / 1000);
const PIXEL = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64");

const system = ({ theme }) => (path) => {
  if (path === "/api/apps/system/summary") return makeSystemSummary(makeAppearanceRecord({ accent: "blue", theme }));
  if (path === "/api/auth/passkeys") {
    return { passkeys: [1, 2].map((number) => ({ proof_binding_id: `proof:${number}`, label: number === 1 ? "Mac" : "Phone",
      created_at: 1_780_000_000 + number, current: number === 1, can_remove: number !== 1 })) };
  }
  return inertSystemApiResponse(path);
};

const account = { account_id: "account-1", chain_namespace: "eip155:8453", address: `0x${"12".repeat(20)}`, proof_type: "managed_evm",
  linked_at: 1_780_000_000, signing_available: true, signing_status: "managed_key_available" };

const wallet = (path) => ({
  "/api/apps/wallet/wallet/summary": { wallet_accounts: { available: true, accounts: [account], default_accounts: [] },
    wallet_approvals: { available: true, pending_count: 0, approval_requests: [] }, approval_methods: { walletconnect: { available: true } } },
  "/api/apps/wallet/wallet/inventory": { schema: "elastos.wallet.inventory/v1", principal_id: "fixture-account", account_name: "Alex",
    entries: [{ inventory_id: `${account.chain_namespace}:${account.address}`, address: account.address, chain_namespace: account.chain_namespace, accounts: [account], sign_in: null }] },
  "/api/apps/wallet/web-access": { needs: [], can_allow: true },
  "/api/wallet/prices": { prices: {}, unavailable: true },
  "/api/provider/chain/balance": { status: "ok", data: { balance_hex: "0xde0b6b3a7640000" } },
})[path];

const inbox = (path) => path === "/api/apps/inbox/summary" && { notifications: { attention_count: 1, unread_count: 2, entries: [
  { id: "contact:1", source_app: "people", kind: "contact_request", title: "Contact request", body: "Nora wants to write to you.", severity: "attention",
    read: false, created_at: seconds() - 60, action_ref: { app: "people", action_id: "contact-accept:1" } },
  { id: "note:1", source_app: "system", kind: "update_ready", title: "Home is up to date", body: "Version 3.1 runs since today.", severity: "info",
    read: false, created_at: seconds() - 3600, action_ref: null },
] } };

const capsule = (name, title, extra = {}) => ({ name, title, author: "Elastos", description: `${title} for your Home.`, category: "apps", role: "app",
  installed: true, launchable: true, launch_target: name, type: "wasm", trust_state: "cid-with-manifest-signature",
  signature_state: "manifest-signature-declared", publisher_did: "did:key:z6MkFixtureReleasePublisher", ...extra });

const marketplace = (path) => ({
  "/api/capsules/catalog": { schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified", policy: { protected_content: false }, capsules: [
    capsule("documents", "Documents"), capsule("people", "People"),
    capsule("custody", "Custody", { installed: false, launchable: true }),
    capsule("fixture-model", "Small model", { role: "content", source: "signed-model-catalog", installed: false, launchable: false,
      cid: `bafybei${"a".repeat(52)}`, content_size_bytes: 1_320_000_000, signature_state: "catalog-signature-verified", model_memory_fit: "fits",
      model_runtime: { admitted: true, dispatch_ready: false } }),
  ] },
  "/api/capsules/interfaces": { interfaces: [] },
  "/api/apps/marketplace/items": { asOf: 1_790_000_000, unavailable: false, needsApproval: false, items: [] },
  "/api/apps/marketplace/channels": { channels: [] },
  "/api/apps/marketplace/pay-tokens": { tokens: [] },
  "/api/apps/marketplace/capsules": { capsules: [] },
  "/api/apps/marketplace/web-access": { needs: [], can_allow: true },
  "/api/apps/services/summary": { remote_offers: [], available_remote_offers: [] },
  "/api/provider/model/offers_list": { status: "ok", data: { remote_services: [], offers: [] } },
  "/api/provider/object/list_runtime_custody": { schema: "elastos.library.runtime-custody-listings/v1", truncated: false, listings: [] },
})[path];

const OFFER = "offer:fixture", MODEL = `bafybei${"a".repeat(52)}`;
const assistant = () => {
  let stored = { schema: "elastos.assistant.workspace/v2", revision: 1, document: {} };
  return (path, body, method) => {
    if (path === "/api/apps/assistant/workspace-v2") {
      if (method === "PUT") stored = { ...stored, revision: stored.revision + 1, document: body.document };
      return stored;
    }
    return {
      "/api/provider/model/offers_list": { offers: [{ id: OFFER, title: "Small model", operation: "text.generate",
        input_modalities: ["text/plain"], output_modalities: ["text/plain"], context_window: 8192, max_output_tokens: 1024 }] },
      "/api/capsules/catalog": { schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified", capsules: [{
        source: "signed-model-catalog", role: "content", title: "Small model", cid: MODEL, installed: true, launchable: false,
        signature_state: "catalog-signature-verified", model_runtime: { admitted: true, dispatch_ready: true, offer_id: OFFER } }] },
    }[path];
  };
};

const chat = () => {
  const transport = { configured: true, available: true, community_joined: true, connected_peer_count: 1, topic: "t", status: "" };
  const objects = [["Anna", "Good morning"], ["Ben", "A link: https://example.com/page"]].map(([sender, body], index) => ({
    seq: index + 1, conversation_id: "community", message_id: `sha256:message-${index}`, sender, sender_ref: `ref-${index}`, sender_profile_verified: true,
    from_current_session: false, kind: "text", body, created_at: 1_780_000_000 + index }));
  const card = (index) => ({ participant_ref: `ref-${index}`, relationship: "none" });
  const poll = { room_slug: "chat-room", display_name: "Me", expires_at: 4_000_000_000, latest_seq: 2, transport,
    participants: [
      { display_name: "Me", device_label: "", last_seen_at: 1, member_did: "did:key:z6me", role: null, local_session_count: 1, is_current_session: true },
      ...["Anna", "Ben"].map((display_name, index) => ({ display_name, device_label: "", last_seen_at: 1, member_did: `did:key:z6${index}`, role: null,
        local_session_count: 0, is_current_session: false, card: card(index) })),
    ], objects };
  return (path, body) => {
    const name = decodeURIComponent(path).slice("/api/apps/chat-room/".length);
    if (name === "poll") return { ...poll, objects: objects.filter(({ seq }) => seq > (body.since || 0)) };
    if (name.endsWith("/messages")) return { conversation_id: "direct:ben", messages: [{ message_id: "message:1", direction: "incoming", text: "Hello", created_at: 1_780_000_000, delivery_state: "received" }] };
    return {
      summary: { room_slug: "chat-room", pending_count: 0, active_session_count: 0, browser_access_allowed: false, browser_access_block_reason: "", transport },
      "session/start": { status: "connected", display_name: "Me", expires_at: 4_000_000_000, poll },
      "direct/conversations": { conversations: [{ conversation_id: "direct:ben", display_name: "Ben", removed: false, unread: true }] },
    }[name];
  };
};

const creator = (path) => ({
  "/api/creator/channels": { channels: [] },
  "/api/apps/creator/public-ipfs": { status: "granted" },
})[path];

/** The answers of each app, and what stands on its page once it is ready. */
const APPS = {
  system: { answer: system, ready: ".account-remove-action" },
  wallet: { answer: () => wallet, ready: ".wallet-shell" },
  inbox: { answer: () => inbox, ready: "#refresh:enabled" },
  marketplace: { answer: () => marketplace, ready: ".store-nav-item.selected" },
  // Home opens the Assistant in a frame of its own page and tells it when to show.
  assistant: { answer: assistant, ready: "textarea:visible", framed: `<iframe id="app" title="Assistant" style="position:fixed;inset:0;width:100%;height:100%;border:0"></iframe>
    <script>const frame = document.querySelector("#app");
      addEventListener("message", (event) => { if (event.data?.type !== "home-agent:ready" && event.data?.type !== "home-agent:hello") return;
        event.source.postMessage({ type: "home-agent:open", query: {} }, "*"); event.source.postMessage({ type: "home-agent:shelf-handover", on: true }, "*"); });
      frame.src = "/apps/assistant/" + location.search + "#home_token=fixture";</script>` },
  "chat-room": { answer: chat, ready: ".conversation-choice.unread", // Ben, who comes with the last answer
    begin: { press: '[data-conversation-choice="shared"]', there: "#message-input:enabled" } },
  creator: { answer: () => creator, ready: "button:visible" },
  "gba-emulator": { answer: () => () => undefined, ready: "#btn-start" },
};
export const APP_NAMES = [...Object.keys(APPS), "library"];

/**
 * Opens one app on a page of its own. `calls` lists what it asked, `app` is the
 * page of the app itself. `theme` is the look, `factor` what Home tells an app
 * about the size of the screen.
 */
export async function openApp(pages, name, { theme = "dark", factor, ...options } = {}) {
  const opened = name === "library" ? { ...await openLibraryPage(pages, options) } : await openWith(pages, name, theme, options);
  opened.app ??= opened.page;
  await opened.app.evaluate(({ look, size }) => {
    const root = document.documentElement;
    if (look === "light") root.setAttribute("data-el-theme", "light");
    if (size) {
      root.setAttribute("data-el-form-factor", size);
      root.setAttribute("data-el-pointer", matchMedia("(pointer: coarse)").matches ? "coarse" : "fine");
    }
  }, { look: theme, size: factor });
  return opened;
}

async function openWith(pages, name, theme, options) {
  const { answer, ready, framed, begin } = APPS[name];
  const context = await pages.browser.newContext({ viewport: { width: 1000, height: 700 }, ...options });
  const page = await context.newPage();
  const calls = [], answers = answer({ theme });
  await page.route("**/api/**", (route) => {
    const request = route.request(), path = new URL(request.url()).pathname;
    calls.push(`${request.method()} ${path}`);
    if (path.endsWith("/stream")) return route.fulfill({ status: 200, contentType: "text/event-stream", body: "" });
    let body = {};
    try { body = request.postDataJSON() || {}; } catch { /* bytes of a file */ }
    const known = answers(path, body, request.method());
    return known ? json(route, known) : json(route, { error: "not in this fixture" }, 404);
  });
  await page.route("**/content/**", (route) => route.fulfill({ contentType: "image/png", body: PIXEL }));
  if (framed) pages.standIns.set("/apps/home/framed.html", `<!doctype html><html lang="en"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Home</title><body><main>${framed}</main></body></html>`);
  await page.goto(`${pages.origin}/apps/${framed ? "home/framed.html" : `${name}/`}?home_origin=${encodeURIComponent(HOME)}#home_token=fixture`);
  const app = framed ? await (await page.locator("#app").elementHandle()).contentFrame() : page;
  await app.locator(ready).first().waitFor();
  if (begin) {
    // As with a mouse, but the keyboard still starts at the top of the page. The
    // page draws its list anew when an answer comes, so a press can meet a row that is gone.
    await app.waitForFunction(({ press, there }) => {
      if (document.querySelector(there)?.checkVisibility()) return true;
      document.querySelector(press)?.click();
      return false;
    }, begin);
    await app.evaluate(() => document.activeElement?.blur());
  }
  return { context, page, app, calls };
}

const read = (name) => readFileSync(new URL(`../../capsules/home/browser/${name}`, import.meta.url), "utf8");
const words = (text) => [{ style: "plain", text }];

/** Every kind of part that a sealed app can put on its page. */
export const SEALED_PARTS = [
  { kind: "heading", level: 1, spans: words("A sealed app") },
  { kind: "paragraph", spans: words("Home draws this page for the app.") },
  { kind: "button", action: "press", spans: words("Press"), disabled: false },
  { kind: "toggle", action: "alerts", spans: words("Alerts"), checked: false, disabled: false },
  { kind: "select", action: "mode", spans: words("Mode"), options: ["quiet", "loud"], selected: "quiet", disabled: false },
  { kind: "tabs", tabs: [
    { spans: words("First"), content: words("One"), action: "first", disabled: false },
    { spans: words("Second"), content: words("Two"), action: "second", disabled: false },
  ] },
  { kind: "table", headers: ["Name", "Size"], rows: [["A", "1"]] },
  { kind: "modal-confirm", action: "remove", spans: words("Remove"), prompt: words("Remove this note?"), disabled: false },
  { kind: "composer", action: "note", spans: words("Write a note"), disabled: false },
];

/** The pages of a sealed app, drawn by Home as in a real one. `nodes` is what the app sent. */
export async function openSealedApp(pages, nodes = SEALED_PARTS, options = {}) {
  const context = await pages.browser.newContext({ viewport: { width: 1000, height: 700 }, ...options });
  const page = await context.newPage();
  await page.route("**/sealed-app", (route) => route.fulfill({ contentType: "text/html", body: `<!doctype html><html lang="en"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Home</title>
    <link rel="stylesheet" href="/apps/home/elastos-ui.css"><link rel="stylesheet" href="/apps/home/style.css"><script defer src="/apps/home/elastos-keyboard.js"></script><body><div class="home-host-shell" role="main">
    <section id="home-v2-frame" role="region" data-app="app"><button type="button" data-frame-part="close">Close</button></section></div></body>` }));
  await page.goto(`${pages.origin}/sealed-app`);
  await page.addScriptTag({ type: "module", content: `${read("home-frame.js").replace('"./words.js"', '"/apps/home/words.js"')}
    window.pressed = [];
    paintFrame(document.querySelector("#home-v2-frame"), { revision: 1, nodes: ${JSON.stringify(nodes)} }, () => "",
      async (...said) => { window.pressed.push(said[0]); return { handled: true }; }, () => true, async (...said) => { window.pressed.push(said[0]); },
      async (...said) => { window.pressed.push(said[0]); });
    window.ready = true;` });
  await page.waitForFunction(() => window.ready);
  return { context, page };
}
