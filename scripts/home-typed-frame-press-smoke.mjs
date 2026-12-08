#!/usr/bin/env node
// Home typed-frame attach and keyboard-only press smoke.
// Runs the real Home page and Desktop shell against a fixture gateway:
// launching a typed-frame target opens #home-v2-frame with data-app and no
// iframe window, Tab + Enter/Space send presses with the live revision, and
// 409 stale-revision / already-pressed refusals surface in #home-v2-frame-status
// without dropping focus.
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import {
  productSmokeLaunchOptions,
  requireProductSmokePlaywright,
} from "./product-smoke-browser.mjs";

const { chromium } = requireProductSmokePlaywright();
const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
const principal = "did:elastos:fixture-typed-frame";
const HOME_TOKEN = "fixture-home-token";
const DOCS_APP_ID = "docs-v2-fixture";

const errors = [];
const streams = new Set();
const pressRequests = [];
const enterRequests = [];
let frameReads = 0;
let documentsLaunches = 0;

function makeFrameNodes(note) {
  return [
    { kind: "entry", action: "edit", label: "Document text", value: "Original text" },
    {
      kind: "heading",
      level: 1,
      spans: [{ style: "plain", text: "Notes" }],
    },
    {
      kind: "button",
      action: "save",
      spans: [{ style: "plain", text: "Save" }],
      disabled: false,
    },
    {
      kind: "button",
      action: "locked",
      spans: [{ style: "plain", text: "Locked" }],
      disabled: true,
    },
    {
      kind: "paragraph",
      spans: [{ style: "plain", text: note }],
    },
  ];
}

const frameState = {
  revision: 7,
  nodes: makeFrameNodes("Revision 7"),
};

const summary = () => ({
  home: { route: "/apps/home/", attach_kind: "iframe" },
  app: { id: "home", route: "/apps/home/" },
  identity: {
    device_did: null,
    profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "ready" },
  },
  authority: {
    signed_in: true,
    principal_id: principal,
    session_id: "fixture-session",
    proof_binding_id: "fixture-proof",
    wallet_connected: false,
  },
  browser_state: {
    schema: "elastos.home.browser-state/v1",
    principal_id: principal,
    localhost_root: "localhost://fixture",
    layout: null,
    recent_targets: [],
    session: { browser_context_id: "", root_shell: "home-gui", windows: [] },
  },
  active_shell: {
    schema: "elastos.home.active-shell/v1",
    active: "home-gui",
    candidates: [
      {
        name: "home-gui",
        title: "Desktop",
        description: "Fixture Desktop",
        route: "/apps/home-gui/",
        role: "shell",
        trust_state: "trusted",
        launchable: true,
      },
    ],
  },
  appearance: {
    schema: "elastos.home.appearance/v1",
    revision: 0,
    theme: "dark",
    accent: "blue",
    accent_custom: "#4f7fff",
    dock_auto_hide: false,
    sounds: false,
    focus_mode: false,
  },
  runtime: {
    running: true,
    kind: "local",
    version: "2.0.0-fixture",
    api_url: null,
    pid: null,
    running_capsules: [],
    note: null,
  },
  site: {
    staged: false,
    root_uri: "",
    path: "",
    active_release: null,
    active_channel: null,
    active_bundle_cid: null,
    release_count: 0,
  },
  room: {
    room_slug: "fixture",
    title: "",
    member_count: 0,
    active_member_count: 0,
    pending_count: 0,
    active_session_count: 0,
    latest_request_name: null,
    latest_request_device: null,
    local_runtime_did: null,
    local_runtime_role: null,
    canonical_hosted_guest_url: null,
    ephemeral_hosted_guest_url: null,
    browser_access_allowed: true,
    browser_access_block_reason: null,
    pending_requests: [],
    active_sessions: [],
  },
  people: {
    schema: "elastos.people.contacts/v1",
    contact_count: 0,
    contacts: [],
    service_offer_count: 0,
    service_offers: [],
  },
  services: {
    schema: "elastos.runtime.services/v1",
    local_offer_count: 0,
    remote_offer_count: 0,
    available_local_offer_count: 0,
    available_remote_offer_count: 0,
    local_offers: [],
    remote_offers: [],
    available_local_offers: [],
    available_remote_offers: [],
    grant_model: "principal_scoped_provider_grant",
    carrier_contract: "",
    capsule_contract: "",
  },
  notifications: { unread_count: 0, attention_count: 0, entries: [] },
  desktop_objects: {
    schema: "elastos.home.desktop-objects/v1",
    uri: "localhost://fixture/Desktop",
    objects: [],
    stale: false,
  },
  capsule_catalog: {
    schema: "elastos.capsules.catalog/v1",
    capsules: [],
    counts: {
      total: 0,
      installed: 0,
      launchable: 0,
      interfaces: 0,
      methods: 0,
      apps: 0,
      viewers: 0,
      providers: 0,
      content: 0,
      shell: 0,
    },
    policy: {
      install_state: "",
      install_note: "",
      payment_state: "",
      payment_note: "",
      drm_state: "",
      drm_note: "",
    },
  },
  capsule_interfaces: {
    schema: "elastos.capsules.interfaces/v1",
    interfaces: [],
    counts: { capsules: 0, interfaces: 0, methods: 0, executable_methods: 0 },
    policy: {
      descriptor_state: "",
      descriptor_note: "",
      invocation_state: "",
      invocation_note: "",
    },
  },
  targets: [
    {
      target: "documents",
      title: "Documents",
      description: "Documents",
      role: "app",
      target_kind: "app",
      attach_kind: "component",
    },
    {
      target: "chat-room",
      title: "Chat",
      description: "Chat",
      role: "app",
      target_kind: "app",
      attach_kind: "iframe",
    },
    {
      target: "library",
      title: "Library",
      description: "Library",
      role: "app",
      target_kind: "app",
      attach_kind: "iframe",
    },
    {
      target: "system",
      title: "System",
      description: "System",
      role: "app",
      target_kind: "app",
      attach_kind: "iframe",
    },
  ],
});

const HEADERS = { "access-control-allow-origin": "*", "cache-control": "no-store" };

const json = (res, value, status = 200) => {
  res.writeHead(status, { ...HEADERS, "content-type": "application/json" });
  res.end(JSON.stringify(value));
};

const textResponse = (res, value, status) => {
  res.writeHead(status, { ...HEADERS, "content-type": "text/plain; charset=utf-8" });
  res.end(value);
};

async function body(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks).toString("utf8");
}

async function api(req, res, url) {
  const route = `${req.method} ${url.pathname}`;
  if (req.method === "OPTIONS") {
    res.writeHead(204, {
      ...HEADERS,
      "access-control-allow-headers": "content-type,x-elastos-home-token",
      "access-control-allow-methods": "GET,POST,OPTIONS",
    });
    res.end();
    return;
  }
  if (route === "POST /api/auth/sessions/refresh") return json(res, { home_token: HOME_TOKEN });
  if (route === "GET /api/apps/home/summary") return json(res, summary());
  if (route === "POST /api/apps/home/runtime/ensure") return json(res, { running: true });
  if (route === "GET /api/apps/home/events") {
    return json(res, {
      schema: "elastos.home.events/v1",
      cursor: "fixture-cursor",
      events: [],
      retry_after_ms: 60_000,
    });
  }
  if (route === "GET /api/apps/home/events/stream") {
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
    res.write(": open\n\n");
    streams.add(res);
    res.on("close", () => streams.delete(res));
    return;
  }
  if (route === "POST /api/apps/home/state") {
    await body(req);
    return json(res, { saved: true });
  }
  if (route === "POST /api/home/cli-mint/waiting") {
    await body(req);
    return json(res, { schema: "elastos.home.cli-mint.waiting.result/v1", requests: [] });
  }
  if (route === "POST /api/home/publisher-trust/waiting") {
    await body(req);
    return json(res, { requests: [], trusted_publishers: [] });
  }
  if (route === "POST /api/apps/home/launch") {
    assert.equal(req.headers["x-elastos-home-token"], HOME_TOKEN, "launch carries home token");
    const input = JSON.parse((await body(req)) || "{}");
    if (input.target === "home-gui") {
      const query = new URLSearchParams({
        ...input.query,
        home_origin: String(input.query?.home_origin || ""),
      });
      return json(res, {
        target: "home-gui",
        title: "Desktop",
        attach_kind: "iframe",
        launch_status: "launched",
        route: `/apps/home-gui/?${query}#home_token=fixture-shell-token`,
      });
    }
    if (input.target === "documents") {
      documentsLaunches += 1;
      return json(res, {
        target: "documents",
        title: "Documents",
        attach_kind: "component",
        capsule_id: DOCS_APP_ID,
        launch_status: "launched",
        route: "",
      });
    }
    throw new Error(`Unexpected launch target: ${input.target}`);
  }
  if (route === "GET /api/apps/home/frame") {
    assert.equal(req.headers["x-elastos-home-token"], HOME_TOKEN, "frame carries home token");
    const app = url.searchParams.get("app") || "";
    if (app === DOCS_APP_ID) {
      frameReads += 1;
      return json(res, { revision: frameState.revision, nodes: frameState.nodes, saves_to: "notes.md" });
    }
    return json(res, { revision: 0, nodes: [] });
  }
  if (route === "POST /api/apps/home/enter") {
    assert.equal(req.headers["x-elastos-home-token"], HOME_TOKEN, "enter carries home token");
    enterRequests.push(JSON.parse((await body(req)) || "{}"));
    if (enterRequests.length > 1) return textResponse(res, "the entry was already entered", 409);
    res.writeHead(204, HEADERS);
    res.end();
    return;
  }
  if (route === "POST /api/apps/home/press") {
    assert.equal(req.headers["x-elastos-home-token"], HOME_TOKEN, "press carries home token");
    const payload = JSON.parse((await body(req)) || "{}");
    pressRequests.push(payload);
    if (pressRequests.length === 1) {
      res.writeHead(204, HEADERS);
      res.end();
      return;
    }
    if (pressRequests.length === 2) {
      frameState.revision = 8;
      frameState.nodes = makeFrameNodes("Revision 8");
      return textResponse(res, "the frame revision is stale", 409);
    }
    return textResponse(res, "the button was already pressed", 409);
  }
  throw new Error(`Unexpected API request: ${route}`);
}

const TYPES = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".webp": "image/webp",
  ".woff2": "font/woff2",
  ".json": "application/json",
  ".webmanifest": "application/manifest+json",
};

const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://fixture");
  try {
    if (url.pathname.startsWith("/api/")) {
      await api(req, res, url);
      return;
    }
    if (url.pathname === "/favicon.ico") {
      res.writeHead(204);
      res.end();
      return;
    }
    const match = url.pathname.match(/^\/apps\/(home|home-gui)\/(.*)$/);
    assert.ok(match, `Unexpected asset: ${url.pathname}`);
    const base = join(root, "capsules", match[1], "browser");
    const path = resolve(base, decodeURIComponent(match[2]) || "index.html");
    assert.ok(path.startsWith(`${base}${sep}`), `Asset outside its capsule: ${url.pathname}`);
    res.writeHead(200, {
      ...HEADERS,
      "content-type": TYPES[extname(path)] || "application/octet-stream",
    });
    res.end(await readFile(path));
  } catch (error) {
    errors.push(String(error?.message || error));
    if (!res.headersSent) json(res, { error: "fixture failure" }, 500);
    else res.end();
  }
});

async function waitUntil(check, label, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  while (!(await check())) {
    assert.deepEqual(errors, [], label);
    if (Date.now() > deadline) throw new Error(`Timed out: ${label}`);
    await new Promise((done) => setTimeout(done, 50));
  }
}

let browser;
try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const origin = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(`page: ${error}`));

  await page.goto(`${origin}/apps/home/`);
  await page.waitForFunction(
    () =>
      document.body?.dataset.homeStatus === "ready" &&
      document.querySelector("#active-shell-frame")?.hidden === false,
    null,
    { timeout: 15_000 },
  );
  const shell = () => page.frames().find((frame) => frame.url().includes("/apps/home-gui/"));
  await waitUntil(() => shell(), "Home mounted the Desktop shell");
  await shell().waitForFunction(() => document.body?.dataset.homeStatus === "ready", null, {
    timeout: 15_000,
  });

  const frame = page.locator("#home-v2-frame");
  const status = page.locator("#home-v2-frame-status");
  assert.equal(await frame.isVisible(), false, "frame stays hidden before attach");

  // Launch Documents from the Desktop dock as a typed-frame target.
  await page
    .frameLocator("#active-shell-frame")
    .locator('#taskbar-targets .taskbar-item[data-target="documents"]')
    .click();

  await waitUntil(() => documentsLaunches === 1, "Documents launch was sent");
  await frame.waitFor({ state: "visible", timeout: 15_000 });
  assert.equal(await frame.getAttribute("data-app"), DOCS_APP_ID);

  const saveButton = frame.locator('button[data-action="save"]');
  const lockedButton = frame.locator('button[data-action="locked"]');
  await saveButton.waitFor({ state: "visible", timeout: 15_000 });
  assert.equal(await saveButton.getAttribute("type"), "button");
  assert.equal(await saveButton.getAttribute("aria-label"), null);
  assert.equal(await lockedButton.isDisabled(), true);
  assert.equal(
    await shell().locator('.window[data-target="documents"]').count(),
    0,
    "typed-frame target opens no iframe window",
  );
  assert.equal(
    await saveButton.evaluate((node) => {
      const rect = node.getBoundingClientRect();
      return (
        rect.width > 0 &&
        rect.height > 0 &&
        node.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2))
      );
    }),
    true,
    "typed-frame button sits visibly above the Desktop shell",
  );

  // Reach the Save button purely by keyboard Tab.
  const isSaveFocused = () =>
    page.evaluate(
      () => document.activeElement?.matches?.('#home-v2-frame button[data-action="save"]') === true,
    );
  for (let step = 0; step < 40 && !(await isSaveFocused()); step += 1) {
    await page.keyboard.press("Tab");
  }
  assert.equal(await isSaveFocused(), true, "Tab reached the typed-frame Save button");

  // Press Enter -> 204 success, exact payload with revision 7, immediate repoll, focus stays.
  const readsBeforeFirstPress = frameReads;
  await page.keyboard.press("Enter");
  await waitUntil(
    () => pressRequests.length === 1 && frameReads > readsBeforeFirstPress,
    "first Enter posted press and repolled",
  );
  assert.deepEqual(pressRequests[0], { app: DOCS_APP_ID, revision: 7, action: "save" });
  assert.equal((await status.textContent()).trim(), "");
  assert.equal(await isSaveFocused(), true, "focus stayed on Save after 204 repoll");

  // Press Enter again -> 409 stale revision -> status shown, immediate repoll to revision 8, focus stays.
  const readsBeforeStalePress = frameReads;
  await page.keyboard.press("Enter");
  await waitUntil(
    () => pressRequests.length === 2 && frameReads > readsBeforeStalePress,
    "stale press triggered immediate repoll",
  );
  assert.deepEqual(pressRequests[1], { app: DOCS_APP_ID, revision: 7, action: "save" });
  await status.waitFor({ state: "visible", timeout: 5_000 });
  assert.equal((await status.textContent()).trim(), "This document changed; it will refresh.");
  await frame.locator("p", { hasText: "Revision 8" }).waitFor({ state: "visible", timeout: 5_000 });
  assert.equal(await isSaveFocused(), true, "focus stayed on Save after stale-revision repaint");

  // Press Space -> uses refreshed revision 8 -> 409 already pressed -> status updated, focus stays.
  await page.keyboard.press("Space");
  await waitUntil(() => pressRequests.length === 3, "Space posted press with refreshed revision");
  assert.deepEqual(pressRequests[2], { app: DOCS_APP_ID, revision: 8, action: "save" });
  await waitUntil(
    async () => (await status.textContent()).trim() === "That button was already pressed.",
    "already-pressed status shown",
  );
  assert.equal(await isSaveFocused(), true, "focus stayed on Save after already-pressed refusal");

  const textarea = frame.getByLabel("Document text");
  await textarea.fill("Typed draft\nSecond line");
  // A changed block on the same revision preserves the textarea and its draft.
  frameState.nodes = makeFrameNodes("Same revision repaint");
  await frame.getByText("Same revision repaint", { exact: true }).waitFor();
  assert.equal(await textarea.inputValue(), "Typed draft\nSecond line");
  const submit = frame.getByRole("button", { name: "Save to notes.md", exact: true });
  await submit.click();
  await waitUntil(() => enterRequests.length === 1, "typed entry posted");
  assert.deepEqual(enterRequests[0], { app: DOCS_APP_ID, revision: 8, action: "edit", text: "Typed draft\nSecond line" });
  await submit.click();
  await waitUntil(async () => (await status.textContent()).trim() === "That text was already submitted.", "already-entered status shown");
  assert.deepEqual(errors, [], "no page or fixture errors");
  console.log("PASS home-typed-frame-press-smoke");
} finally {
  for (const stream of streams) stream.destroy();
  if (browser) await browser.close();
  server.close();
}
