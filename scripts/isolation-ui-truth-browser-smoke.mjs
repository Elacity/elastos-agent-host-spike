#!/usr/bin/env node
// Source UI fixtures for #170. Installed journeys require the candidate receipt.
import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { createServer } from "./lib/home-desk-server.mjs";
import { readFile } from "node:fs/promises";
import { extname, resolve, relative, isAbsolute, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { browserWaitTimeoutMs } from "./lib/browser-wait-timeout.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
// A DOM wait fails on a wrong page, not on a slow runner: same predicate, more time.
const BROWSER_WAIT_TIMEOUT_MS = browserWaitTimeoutMs();
const { chromium } = await importProductSmokePlaywright();
const cid = `bafybei${"a".repeat(52)}`;
const requests = [];
const misses = [];
const errors = [];
let modelSignature = "catalog-signature-verified";
let catalogState = "verified";
const cases = [
  { name: "blank", author: "" },
  { name: "unknown", author: "Unknown publisher" },
  { name: "forged", author: "ElastOS" },
  { name: "invalid", author: "Untrusted publisher", signature: "invalid" },
  { name: "malformed", author: "Untrusted publisher", signature: { broken: true } },
  { name: "spoofed-state", author: "ElastOS", signature_state: "catalog-signature-verified" },
  { name: "spoofed-did", author: "ElastOS", publisher_did: "ElastOS" },
];
// Marketplace lists only what Home can open or get: no services, Home views or helpers.
const hidden = [
  { name: "object-provider", role: "provider", launchable: false },
  { name: "home-desk", role: "shell", launchable: true, launch_target: "home-gui" },
  { name: "archive-manager", role: "viewer", launchable: false },
  { name: "kubo", role: "content", launchable: false },
];
function catalog() {
  return { model_catalog_state: catalogState, capsules: [
    ...cases.map(item => ({ ...item, title: `Fixture ${item.name}`, role: "app", type: "web-projection", cid,
      source: "local", installed: false, launchable: true, launch_target: item.name, trust_state: "cid-with-manifest-signature",
      signature_state: item.signature_state || "manifest-signature-declared", payment_state: "not-declared", drm_state: "unknown" })),
    ...hidden.map(item => ({ ...item, title: `Fixture ${item.name}`, author: "elastos", installed: true })),
    { name: "signed", title: "Fixture signed", author: "elastos", role: "app", installed: true, launchable: true,
      launch_target: "signed", publisher_did: "did:key:zReleasePublisher", trust_state: "cid-without-manifest-signature",
      signature_state: "no-manifest-signature", payment_state: "not-declared", drm_state: "unknown" },
    { name: "launchable", title: "Fixture launchable", author: "Publisher", role: "app", installed: true,
      launchable: true, launch_target: "launchable", trust_state: "local-dev", signature_state: "no-manifest-signature",
      payment_state: "provider", drm_state: "provider" },
    { name: "model", title: "Fixture model", role: "content", source: "signed-model-catalog", installed: false,
      launchable: false, signature_state: modelSignature, trust_state: "publisher-verified-admission-pending",
      cid, publisher_did: "did:key:zFixturePublisher", content_size_bytes: 1024, model_content: { format: "gguf" } },
  ] };
}
const targets = ["system", "marketplace", "library", "people", "inbox", "wallet"]
  .map(target => ({ target, title: target[0].toUpperCase() + target.slice(1), role: "app", attach_kind: "iframe", launchable: true }));
const homeSummary = {
  authority: { signed_in: true, principal_id: "did:key:fixture", proof_binding_id: "fixture", session_id: "fixture" },
  identity: { display_name: "Fixture Home", recovery_readiness: { status: "ready" }, profile_readiness: { status: "ready" } },
  targets, active_shell: { active: "home-desk", candidates: [{ name: "home-desk", title: "Desktop", launchable: true }] },
  appearance: { schema: "elastos.home.appearance/v1", revision: 0, theme: "light", accent: "blue", accent_custom: "#4f7fff",
    dock_auto_hide: false, sounds: false, focus_mode: false, background_image_url: null,
    background_overlay_enabled: true, background_overlay_opacity: 0.55 },
  browser_state: { principal_id: "did:key:fixture", recent_targets: [], session: null,
    layout: { taskbar: ["system", "marketplace"], desktop: { system: { x: 20, y: 20 } }, desktopHidden: targets.filter(t => t.target !== "system").map(t => t.target),
      desktopLabels: {}, desktopIconsVisible: true } },
  desktop_objects: { objects: [{ uri: "localhost://fixture/Desktop/file.txt", name: "file.txt", kind: "file", mime: "text/plain",
    capabilities: ["open", "download", "properties", "rename", "trash"], viewers: [{ id: "library", default: true }] }] },
  people: { contacts: [], discovery: { enabled: true, status: "visible", expires_at: 9999999999 } },
  notifications: { unread_count: 0, attention_count: 0, entries: [] }, room: {}, runtime: {}, services: {},
};
const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://fixture");
  const cors = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token", "access-control-allow-methods": "GET,POST,OPTIONS" };
  const json = (value, status = 200) => { res.writeHead(status, { ...cors, "content-type": "application/json" }); res.end(JSON.stringify(value)); };
  try {
    if (req.method === "OPTIONS") { res.writeHead(204, cors); res.end(); return; }
    if (url.pathname === "/") {
      const app = url.searchParams.get("app") || "marketplace";
      const origin = `http://127.0.0.1:${server.address().port}`;
      res.writeHead(200, { "content-type": "text/html" });
      res.end(`<style>body{margin:0}iframe{border:0;width:100%;height:100vh}</style>
        <iframe sandbox="allow-scripts allow-forms" src="/apps/${app}/?home_origin=${encodeURIComponent(origin)}#home_token=fixture-token"></iframe>
        <script>window.calls=[];window.addEventListener('message',event=>{
          const m=event.data;window.calls.push(m);
          const frame=document.querySelector('iframe');
          if(m.type==='home:shell-ready')frame.contentWindow.postMessage({type:'home:shell-summary',summary:${JSON.stringify(homeSummary)}},'*');
          if(m.type==='home:launch-target')frame.contentWindow.postMessage({type:'home:shell-response',requestId:m.requestId,result:{
            target:m.target,title:m.target,attach_kind:'iframe',route:'/fixture-app?target='+m.target+'#home_token=fixture-app'}},'*');
          if(m.type==='home:ui-preference'){
            const summary=${JSON.stringify(homeSummary)};const fields={theme:'theme',accent:'accent',focusMode:'focus_mode',sounds:'sounds',dockAutoHide:'dock_auto_hide'};
            if(fields[m.key])summary.appearance[fields[m.key]]=['focusMode','sounds','dockAutoHide'].includes(m.key)?m.value==='on':m.value;
            frame.contentWindow.postMessage({type:'home:shell-response',requestId:m.requestId,result:{}},'*');
            frame.contentWindow.postMessage({type:'home:shell-summary',summary},'*');
          }
        });</script>`); return;
    }
    if (url.pathname === "/fixture-app" || url.pathname === "/apps/wallet-walletconnect/") { res.writeHead(200, { ...cors, "content-type": "text/html" }); res.end(`<p>Fixture launched</p><script>window.uiPreferences=[];window.addEventListener('message',e=>{
        const m=e.data;
        if(m.type==='elastos:ui-preference')window.uiPreferences.push(m.preferences);
        if(m.type==='elastos.system.window-ready.request/v1')parent.postMessage({type:'elastos.system.window-ready.result/v1',requestId:m.requestId,homeToken:m.homeToken,documentNonce:'fixture-app'},'*');
        if(m.type==='elastos.system.window.request/v1')parent.postMessage({type:'elastos.system.window.result/v1',requestId:m.requestId,homeToken:m.homeToken,documentNonce:m.documentNonce,ok:true},'*');
      });</script>`); return; }
    if (url.pathname.startsWith("/api/")) {
      requests.push({ path: url.pathname, method: req.method });
      if (url.pathname === "/api/capsules/catalog") { json(catalog()); return; }
      if (url.pathname === "/api/capsules/interfaces") { json({ interfaces: [] }); return; }
      if (url.pathname === "/api/apps/home/state") { json({}); return; }
      // The Marketplace reads its price tokens on load; this is the route's own
      // answer when no table is configured.
      // The owner allowed every address, so Marketplace has nothing to ask for.
      if (req.method === "GET" && url.pathname === "/api/apps/marketplace/web-access") { json({ needs: [], can_allow: true }); return; }
      if (url.pathname === "/api/apps/marketplace/pay-tokens") { json({ payTokens: [] }); return; }
      // Marketplace also asks for the apps that other people published.
      if (url.pathname === "/api/apps/marketplace/capsules") { json({ capsules: [] }); return; }
      if (url.pathname === "/api/provider/model/offers_list") { json({ offers: [], remote_services: [] }); return; }
      if (url.pathname === "/api/provider/object/list_runtime_custody") {
        json({ schema: "elastos.library.runtime-custody-listings/v1", listings: [], truncated: false }); return;
      }
      misses.push(url.pathname); json({ error: "Fixture route unavailable" }, 404); return;
    }
    const match = /^\/apps\/(home-gui|home|marketplace)\/(.*)$/.exec(url.pathname);
    if (!match) { if (url.pathname === "/favicon.ico") { res.writeHead(204); res.end(); return; } throw new Error("Unknown fixture asset"); }
    const dir = resolve(root, pageFolder(match[1]));
    const path = resolve(dir, decodeURIComponent(match[2]) || "index.html");
    const rel = relative(dir, path);
    assert.ok(rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel));
    const body = await readFile(path);
    res.writeHead(200, { ...cors, "content-type": ({ ".js": "text/javascript", ".html": "text/html", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" })[extname(path)] || "application/octet-stream" });
    res.end(body);
  } catch (error) { errors.push(error.message); res.writeHead(500); res.end("Fixture failed"); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const origin = `http://127.0.0.1:${server.address().port}`;
let browser;
try {
  browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: "reduce" });
  const pageErrors = []; page.on("pageerror", error => pageErrors.push(error.message));
  // The page's one app iframe. Name it when it is missing, rather than
  // failing later on an undefined frame.
  const frame = () => {
    const child = page.frames().find(f => f !== page.mainFrame());
    assert.ok(child, "the fixture page's app frame is attached");
    return child;
  };
  // An earlier Home ignored a close click on a new window until the time in
  // data-close-guard-until had passed, by the page's clock. Wait for that time
  // where a window has one. A window without it, or with something that is not a
  // number, has no guard.
  const waitForCloseGuardExpired = async (windowSelector) => {
    await frame().locator(windowSelector).waitFor();
    await frame().waitForFunction((selector) => {
      const node = document.querySelector(selector);
      if (!node) return false;
      const until = Number.parseFloat(node.dataset.closeGuardUntil || "0");
      return !Number.isFinite(until) || until <= performance.now();
    }, windowSelector, { timeout: BROWSER_WAIT_TIMEOUT_MS });
  };
  await page.goto(origin);
  await frame().locator('.store-row[data-app="blank"]').waitFor();
  for (const item of cases) {
    const row = frame().locator(`.store-row[data-app="${item.name}"]`).first();
    assert.equal(await row.locator(".store-row-sub").count(), 0, `${item.name} has no publisher line`);
    await row.focus(); await row.press("Enter");
    assert.equal(await frame().locator(".modal-developer").count(), 0, `${item.name} detail has no publisher line`);
    const text = await frame().locator("#detail-content").textContent();
    assert.doesNotMatch(text, /Runtime-verified|Verified|Signed local|Supports payments|Uses protected content|Declared author|Publisher unknown|Upstream/);
    assert.match(text, /Publisher verification unavailable/);
    assert.equal(await frame().locator('#detail-content [data-action="install"]').count(), 0);
    await frame().locator("#detail-content").press("Escape");
    assert.equal(await row.evaluate(el => document.activeElement === el), true);
  }
  for (const item of hidden) assert.equal(await frame().locator(`.store-row[data-app="${item.name}"]`).count(), 0, `${item.name} is not listed`);
  const signed = frame().locator('.store-row[data-app="signed"]').first();
  assert.equal(await signed.locator(".store-row-sub").textContent(), "Verified publisher");
  await signed.click();
  assert.equal(await frame().locator(".modal-developer").textContent(), "Verified publisher");
  assert.equal(await frame().locator(".modal-developer").getAttribute("title"), "did:key:zReleasePublisher");
  assert.match(await frame().locator("#detail-content").textContent(), /Release signature verified/);
  await frame().locator("#detail-content").press("Escape");
  const launch = frame().locator('.store-row[data-app="launchable"]').first();
  await launch.click();
  assert.match(await frame().locator("#detail-content").textContent(), /Supports payments/);
  assert.match(await frame().locator("#detail-content").textContent(), /Uses protected content/);
  await frame().locator("#detail-content").press("Escape");
  await launch.locator('[data-action="open"]').press("Enter");
  await page.waitForFunction(() => window.calls.some(m => m.type === "home:open-target" && m.target === "launchable"));
  assert.equal(await frame().locator("#detail-modal.active").count(), 0);
  await frame().locator('[data-destination="models"]').first().click();
  await frame().locator('[data-action="model-detail"]').first().click();
  assert.equal((await frame().locator(".modal-developer").textContent()).trim(), "Verified publisher");
  assert.match(await frame().locator("#detail-content").textContent(), /Catalog signature verified/);
  for (const [signature, state] of [["invalid", "verified"], [{ malformed: true }, "verified"], ["catalog-signature-verified", "unavailable"]]) {
    modelSignature = signature; catalogState = state; await page.reload();
    await frame().locator("#load-error:not(.hidden)").waitFor();
    assert.equal(await frame().locator(".store-row").count(), 0);
    assert.doesNotMatch(await frame().locator("body").textContent(), /Runtime-verified publisher|Verified publisher/);
  }
  modelSignature = "catalog-signature-verified"; catalogState = "verified";
  assert.deepEqual(misses, [], "Visible UI stays on supported routes");
  assert.deepEqual(errors, [], "Fixture assets load");
  assert.deepEqual(pageErrors, [], "Source UI runs without script errors");
  assert.ok(requests.every(r => !["/api/apps/home/discovery", "/api/apps/home/desktop/objects"].includes(r.path)));
  console.log("isolation-ui-truth-browser-smoke: PASS (rendered refused publisher cases, signed models, keyboard Open)");
} finally {
  try {
    await browser?.close();
  } finally {
    await new Promise(done => server.close(done));
  }
}
