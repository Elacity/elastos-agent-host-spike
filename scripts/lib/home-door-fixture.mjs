// The real Home page and the real Desktop in a browser, from the first page to
// the open desktop. Only the Runtime's answers and the device's own passkey
// window are invented. They keep the state a Runtime keeps: who has a passkey,
// who is signed in, whether Home has a passphrase and is locked, and whether a
// Recovery Kit was made. `asked` lists every change that the page asked for.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { VIEW, realDesktop as http } from "./home-desk-server.mjs";
import { extname } from "node:path";
import { inertSystemApiResponse, makeAppearanceRecord, makeSystemSummary } from "../system-uiux-fixture.mjs";
import { answerScreens, createHome, plain } from "./app-screen-fixture.mjs";
import { contentOf, openTarget, welcomeAway } from "./home-place.mjs";

const capsules = new URL("../../capsules/", import.meta.url);
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".svg": "image/svg+xml", ".webp": "image/webp", ".png": "image/png", ".woff2": "font/woff2", ".webmanifest": "application/json" };
const open = { "access-control-allow-origin": "*", "access-control-allow-headers": "*", "cache-control": "no-store" };
const PERSON = "person:local:one", ROOT = "localhost://Users/one/";
export const DESK = { viewport: { width: 1440, height: 900 } };
export const PHONE = { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 };
export const PHRASE = "seven maple lanterns";
// What Home answers to a passphrase that does not open it.
export const REFUSED = "Home unlock failed. If the passphrase is lost, Home cannot reset it.";
const app = (target, title) => ({ target, title, description: title, role: "app", target_kind: "app", attach_kind: "screen", route: "",
  icon: [64, 128, 256].map((size) => ({ size, route: `/apps/${target}/icons/icon-${size}.png` })) });
const TARGETS = [app("assistant", "Assistant"), app("chat-room", "Chat"), app("people", "People"), app("browser", "Browser"),
  app("library", "Library"), app("wallet", "Wallet"), app("marketplace", "Marketplace"), app("system", "System")];
const fresh = () => ({ name: "", registered: false, session: "", signIns: 0, kek: "none", locked: false, phrase: "",
  kit: false, kitPassword: null, layout: null, windows: { browser_context_id: "", root_shell: "home-gui", windows: [] },
  targets: TARGETS, asked: [], launched: [], refuse: {}, hold: {}, guests: false,
  // Who signs in next, and whether another owner is signed in elsewhere, so that a sign-out here does not lock Home.
  person: PERSON, role: "admin", ownerElsewhere: false,
  // What each app shows (app-screen-fixture.mjs), if its name is not enough, and its runs.
  screens: {}, runs: {},
  // What else the Runtime answers.
  answers: {} });
// A Home that somebody set up: signed out, with a passphrase, and locked after its computer started again.
export const RESTARTED = { name: "Maya", registered: true, kek: "passphrase-argon2id", locked: true, phrase: PHRASE, kit: true };

function summary(home) {
  const readable = home.kek !== "none" && !home.locked;
  return {
    home: { route: "/apps/home/", attach_kind: "iframe" }, app: { id: "home", route: "/apps/home/" },
    identity: { profile: readable ? { display_name: home.name } : null,
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: readable ? "ready" : "unavailable" },
      recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: home.kit ? "ready" : "setup_required",
        ...(home.kit ? {} : { reason: "recovery_kit_missing" }) } },
    authority: home.session
      ? { signed_in: true, principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one" } : { signed_in: false },
    browser_state: { schema: "elastos.home.browser-state/v1", principal_id: home.person, localhost_root: ROOT,
      layout: home.layout, recent_targets: [], session: home.windows },
    active_shell: { schema: "elastos.home.active-shell/v1", active: "home-desk", candidates: [{ name: "home-desk", title: "Desktop",
      description: "Desktop", route: "/apps/home/gui/", role: "shell", trust_state: "trusted", launchable: true }] },
    appearance: makeAppearanceRecord({ revision: 0, accent: "blue", dock_auto_hide: false, background_overlay_enabled: false }),
    runtime: { running: true, kind: "local", version: "3.0.0", running_capsules: [] },
    site: { staged: false }, room: { pending_requests: [], active_sessions: [] },
    people: { schema: "elastos.people.contacts/v1", contact_count: 0, contacts: [], service_offer_count: 0, service_offers: [] },
    services: { schema: "elastos.runtime.services/v1", local_offers: [], remote_offers: [], available_local_offers: [], available_remote_offers: [] },
    notifications: { unread_count: 0, attention_count: 0, entries: [] },
    desktop_objects: { schema: "elastos.home.desktop-objects/v1", uri: `${ROOT}Desktop`, objects: [], stale: false },
    capsule_catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], counts: {}, policy: {} },
    capsule_interfaces: { schema: "elastos.capsules.interfaces/v1", interfaces: [], counts: {}, policy: {} },
    targets: home.targets,
    ...home.summary,
  };
}

function answersOf(home) {
  const status = () => ({ locked: home.locked, kek_backend: home.kek, legacy_plaintext_keys_present: home.kek === "legacy-plaintext", later: false,
    opens_by_itself: home.itself === true,
    ...(home.locked && home.stayedLocked ? { stayed_locked: home.stayedLocked } : {}),
    ...(!home.locked && home.notCovered ? { not_covered: home.notCovered } : {}),
    ...(!home.locked && home.walletClosed ? { wallet_closed: home.walletClosed } : {}) });
  const signedIn = (schema) => {
    home.session = `auth:${home.signIns += 1}`;
    return { schema, principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one", home_token: `home-${home.signIns}`, role: home.role,
      profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" } };
  };
  const keys = (action, body) => {
    home.asked.push([action, body.passphrase]);
    if (home.guest) return [403, "A signed-in Home owner is required"];
    if (action === "wrap-keys") Object.assign(home, { kek: "passphrase-argon2id", locked: true, phrase: body.passphrase });
    else if (body.passphrase !== home.phrase) return [401, REFUSED];
    else home.locked = false;
    return status();
  };
  return {
    "GET /api/auth/passkey/status": () => ({ registered: home.registered, setup_completed: home.registered,
      guest_registration_enabled: home.guests, ...home.status }),
    "POST /api/auth/passkey/register/begin": (body) => {
      home.asked.push(["register", body.intent]);
      home.name = body.intent.public_name || home.name;
      return { schema: "elastos.auth.passkey.register.begin/v1", ceremony_id: "first",
        options: { publicKey: { challenge: "AAAA", user: { id: "AAAA", name: home.name, displayName: home.name }, excludeCredentials: [] } } };
    },
    "POST /api/auth/passkey/register/complete": () => { home.registered = true; return signedIn("elastos.auth.passkey.verify/v2"); },
    "POST /api/auth/owner-recovery/begin": () => answersOf(home)["POST /api/auth/passkey/register/begin"]({ intent: { purpose: "owner-recovery" } }),
    "POST /api/auth/owner-recovery/complete": () => signedIn("elastos.auth.passkey.verify/v2"),
    "POST /api/auth/passkey/authenticate/begin": () => ({ ceremony_id: "sign-in", options: { publicKey: { challenge: "AAAA" } } }),
    "POST /api/auth/passkey/authenticate/complete": () => { home.asked.push(["sign-in"]); return signedIn("elastos.auth.passkey.verify/v2"); },
    "POST /api/auth/sessions/refresh": () => home.session
      ? { principal_id: home.person, session_id: home.session, proof_binding_id: "proof:one", home_token: `home-${home.signIns}`, role: home.role,
          expires_at: Math.floor(Date.now() / 1000) + 12 * 3600 } : [401, ""],
    "POST /api/auth/sessions/sign-out": () => { home.session = ""; home.locked = home.kek === "passphrase-argon2id" && !home.ownerElsewhere; return { status: "signed_out" }; },
    "GET /api/auth/passkeys": () => home.session ? { passkeys: [{ current: true, role: home.role }] } : [401, ""],
    "GET /api/auth/home/lock-status": status,
    "POST /api/auth/home/wrap-keys": (body) => keys("wrap-keys", body),
    "POST /api/auth/home/unlock": (body) => keys("unlock", body),
    // Home looks at the confirmation first, and uses it up only with a change.
    "POST /api/auth/home/change-passphrase": (body) => {
      home.asked.push(["change", body]);
      if (home.guest) return [403, ""];
      if (body.step_up_token !== "one-time") return [428, "Home needs your fingerprint, face or PIN again. Press the button once more."];
      if (body.passphrase !== home.phrase) return [401, "That is not the passphrase you have now. Nothing was changed."];
      home.phrase = body.new_passphrase;
      return { ...status(), note: home.note || null };
    },
    "POST /api/auth/home/open-by-itself": (body) => {
      home.asked.push(["itself", body]);
      if (home.guest) return [403, ""];
      if (body.step_up_token !== "one-time") return [428, "Home needs your fingerprint, face or PIN again. Press the button once more."];
      if (body.passphrase !== home.phrase) return [401, "That is not the passphrase you have now. Nothing was changed."];
      if (home.noPlace) return [503, "Home cannot write beside its data folder, so it cannot open by itself."];
      home.itself = true;
      return status();
    },
    "POST /api/auth/home/stay-locked": (body) => { home.asked.push(["stay-locked", body]); home.itself = false; return status(); },
    "GET /api/auth/recovery/status": () => ({ principal_id: PERSON, localhost_root: ROOT }),
    "POST /api/auth/passkey-step-up/begin": (body) => {
      home.asked.push(["finger", body.operation, body.request]);
      return { schema: "elastos.auth.passkey-step-up.begin.result/v1", ceremony_id: "again", options: { publicKey: { challenge: "AAAA" } } };
    },
    "POST /api/auth/passkey-step-up/complete": () => ({ schema: "elastos.auth.passkey-step-up.complete.result/v1", step_up_token: "one-time" }),
    "POST /api/auth/passkey-step-up/cancel": () => ({}),
    "POST /api/auth/recovery/full-export": (body) => {
      home.asked.push(["kit", body]);
      home.kitPassword = body.download_password || null;
      return { schema: "elastos.full-recovery-bundle/v1", bundle_id: "kit-one", principal_id: PERSON, localhost_root: ROOT };
    },
    "POST /api/auth/recovery/full-import": (body) => {
      home.asked.push(["import", body.bundle]);
      home.name = "Maya";
      return { schema: "elastos.full-recovery-bundle.import.response/v2", people_identity_restore: { status: "restored", profile_did: "one" },
        wallet_restore: { status: "complete" }, runtime_audit: { status: "complete" } };
    },
    // A kit counts when the owner says that they have its file.
    "POST /api/auth/recovery/kit-saved": (body) => {
      home.asked.push(["have", body]);
      home.kit = true;
      home.afterKit?.();
      return { saved: true };
    },
    // Home has no summary for a browser that nobody is signed in to.
    "GET /api/apps/home/summary": () => home.session ? summary(home) : [403, ""],
    "POST /api/apps/home/runtime/ensure": () => ({ running: true }),
    "POST /api/apps/home/state": (body) => {
      if (!home.session) return [401, ""];
      if (body.session) home.windows = body.session;
      if (body.layout) home.layout = body.layout;
      return { saved: true };
    },
    "POST /api/apps/home/launch": ({ target, query }) => {
      if (!home.session) return [401, ""];
      home.launched.push([target, query || {}]);
      const answer = { target, title: home.targets.find((one) => one.target === target)?.title || target, launch_status: "launched",
        expires_at: Math.floor(Date.now() / 1000) + 3600 };
      const token = `${target}-${home.launches = (home.launches || 0) + 1}`;
      // Home's own page for System is the real one, drawn by Home.
      if (target === "system") {
        return { ...answer, attach_kind: "settings", route: "", app: target, window: 0, app_token: token, query: query || {} };
      }
      const run = home.runs[query?.run] ? query.run : `run-${home.launches}`;
      const shown = home.runs[run] ||= createHome();
      if (!shown.revision) shown.present(home.screens[target] || plain(answer.title));
      shown.tokens.add(token);
      return { ...answer, attach_kind: "screen", route: "", capsule_id: run, app: target, run, window: 0, app_token: token };
    },
    "GET /api/apps/system/summary": () => {
      const said = makeSystemSummary(makeAppearanceRecord({}));
      said.access.role = home.role;
      return said;
    },
    "POST /api/home/cli-mint/waiting": () => ({ schema: "elastos.home.cli-mint.waiting.result/v1", requests: home.terminals || [] }),
    "POST /api/home/publisher-trust/waiting": () => ({ requests: [], trusted_publishers: [] }),
    "GET /api/apps/home/events": () => ({ schema: "elastos.home.events/v1", cursor: "one", events: [], retry_after_ms: 60_000 }),
  };
}

// `state` is what is different from a new Home. A route in `refuse` answers
// once with that [status, words]; a route in `hold` waits for that promise.
export async function serveHome(t, state = {}) {
  const home = { ...fresh(), ...state }, answers = { ...answersOf(home), ...home.answers };
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost"), { pathname } = url;
    if (request.method === "OPTIONS") return response.writeHead(204, open).end();
    if (pathname.startsWith("/api/")) {
      const send = (status, body, type = "application/json") => response.writeHead(status, { ...open, "content-type": type })
        .end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
      if (await answerScreens(home, { request, response, url, send }) !== false) return undefined;
      const route = `${request.method} ${pathname}`, chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      if (pathname.endsWith("/events/stream")) return response.writeHead(404, open).end();
      await home.hold[route];
      const refused = home.refuse[route];
      delete home.refuse[route];
      const locked = home.session && home.locked && pathname.startsWith("/api/apps/") && [423, JSON.stringify({ code: "home_locked" })];
      const answer = refused || locked || (answers[route]?.(JSON.parse(Buffer.concat(chunks).toString() || "{}"), home) ?? inertSystemApiResponse(pathname) ?? {});
      return Array.isArray(answer)
        ? response.writeHead(answer[0], { ...open, "content-type": "text/plain" }).end(answer[1])
        : response.writeHead(200, { ...open, "content-type": "application/json" }).end(JSON.stringify(answer));
    }
    await home.hold[`GET ${pathname}`];
    try {
      const [, name, path] = pathname.match(/^\/apps\/([a-z-]+)\/([\w./-]*)$/);
      const icon = /^icons\/icon-\d+\.png$/.test(path);
      assert((icon || name === "home") && !path.includes(".."));
      const file = path || "index.html", at = (folder) => readFile(new URL(`${name}/${folder}${file}`, capsules));
      const body = await at("browser/").catch((error) => { if (!icon) throw error; return at(""); });
      response.writeHead(200, { ...open, "content-type": types[extname(file)] || "application/octet-stream" }).end(body);
    } catch {
      response.writeHead(404, open).end();
    }
  }, { view: async () => {
    // The start of the desktop, held and refused as any other answer.
    const route = "POST /api/apps/home/launch";
    await home.hold[route];
    const refused = home.refuse[route];
    delete home.refuse[route];
    return refused || (home.session ? [200, VIEW] : [401, ""]);
  } });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); return new Promise((done) => server.close(done)); });
  return { home, address: `http://localhost:${server.address().port}/apps/home/` };
}

// Holds a route until `open()`. `reached` ends when the page has asked for it.
export function gate(home, route) {
  let open, arrived;
  const opened = new Promise((done) => { open = done; }), reached = new Promise((done) => { arrived = done; });
  // The server awaits this once somebody asks.
  home.hold[route] = { then: (...next) => { arrived(); return opened.then(...next); } };
  return { reached, open: () => { delete home.hold[route]; open(); } };
}

// The device's own window: it says yes at once, or does what `window.device`
// was told: "closed" is a person who closes it.
function device() {
  const bytes = new Uint8Array(8).buffer;
  const answer = (response) => {
    window.deviceAsked = (window.deviceAsked || 0) + 1;
    if (window.device === "closed") throw new DOMException("closed", "NotAllowedError");
    return { id: "one", rawId: bytes, type: "public-key", authenticatorAttachment: "platform", response };
  };
  navigator.credentials.create = async () => answer({ clientDataJSON: bytes, attestationObject: bytes, getTransports: () => ["internal"] });
  navigator.credentials.get = async () => answer({ clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null });
}

export async function openDoor(t, browser, state = {}, options = DESK) {
  const { home, address } = await serveHome(t, state);
  const context = await browser.newContext({ reducedMotion: "reduce", acceptDownloads: true, ...options });
  t.after(() => context.close());
  await context.addInitScript(device);
  const page = await context.newPage(), errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(10_000);
  await page.goto(address);
  return { home, page, context, address, errors, desktop: page };
}

/** Opens an app, or a part of Home's own page for System, in a window of the desktop, and gives what stands in it. */
export async function openApp({ page, desktop }, target, query = {}) {
  await desktop.locator('body[data-home-status="ready"] #desktop').waitFor();
  await welcomeAway(desktop);
  await openTarget(page, target, query);
  const holder = desktop.locator(`section.window[data-target="${target}"] .window-frame`).last();
  await holder.waitFor();
  return target === "system" ? holder : contentOf(holder);
}
export const openSystem = (view, settings = "security") => openApp(view, "system", { settings, view: "page" });

// Every word a person sees or hears on the page, without what is hidden.
export const words = (page) => page.evaluate(() => {
  const said = [document.body.innerText];
  for (const node of document.querySelectorAll("[aria-label], [placeholder], [title]")) {
    if (node.checkVisibility()) said.push(node.getAttribute("aria-label"), node.getAttribute("placeholder"), node.getAttribute("title"));
  }
  return said.filter(Boolean).join("\n");
});
export const NEVER = /\b(internet|network|carrier|DIDs?|admin|identity|passkey)\b/i;

// Whether all of `locator` is on the screen.
export async function fits(page, locator) {
  const box = await locator.boundingBox(), { width, height } = page.viewportSize();
  assert(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= width + 0.5 && box.y + box.height <= height + 0.5,
    `${locator} lies at ${JSON.stringify(box)} on ${width}x${height}`);
  return box;
}

// The mean brightness (0 to 255) of the picture on the screen: its middle and eight spots at its rim,
// where no sheet lies, however large its letters are on this computer.
export async function brightness(page, rows = [0.01, 0.5, 0.99]) {
  // What is there now. page.screenshot() waits until the page has all its pictures.
  const look = await page.context().newCDPSession(page);
  const { data: shot } = await look.send("Page.captureScreenshot", { format: "png" });
  await look.detach();
  // In a window of its own: on a Mac a tab that comes back to the front has another size.
  const eye = await page.context().browser().newPage();
  try {
    return await eye.evaluate(async ([data, heights]) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const canvas = new OffscreenCanvas(image.width, image.height), at = canvas.getContext("2d");
      at.drawImage(image, 0, 0);
      let sum = 0;
      for (const x of [0.01, 0.5, 0.99]) for (const y of heights) {
        const [r, g, b] = at.getImageData(Math.floor(image.width * x), Math.floor(image.height * y), 1, 1).data;
        sum += (r + g + b) / 3;
      }
      return sum / 9;
    }, [shot, rows]);
  } finally {
    await eye.close();
  }
}

/** The owner looks for the file that the browser saved, and says that it is there. */
export async function hasTheFile(page) {
  await page.getByRole("status").getByText(/^Home asked your browser to save Home Recovery Kit .+\. Do you have the file\?$/).waitFor();
  await page.getByRole("button", { name: "I have the file", exact: true }).click();
}
