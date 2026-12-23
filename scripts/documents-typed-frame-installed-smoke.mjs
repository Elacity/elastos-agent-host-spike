#!/usr/bin/env node
// Candidate source-home installation; real Home, Bus guest, provider and keyboard.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, mkdirSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, data, evidence] = process.argv.slice(2);
assert(base && data && evidence, "usage: documents-typed-frame-installed-smoke.mjs <Home URL> <installed data> <evidence>");
const receipt = JSON.parse(readFileSync(join(data, "receipts/source-home-installation.json"), "utf8"));
const capsule = join(data, "capsules/documents");
const wasm = join(capsule, "documents.component.wasm");
assert(existsSync(wasm), "installed Documents component exists");
assert(!existsSync(join(capsule, "browser")), "installed Documents web tree is removed");
const sha = path => createHash("sha256").update(readFileSync(path)).digest("hex");
assert.equal(sha(wasm), sha(new URL("../capsules/documents/documents.component.wasm", import.meta.url)));
mkdirSync(evidence, { recursive: true });
// This Home's app worker processes. A Mac starts a private checked copy, so it
// is known by its bytes; Linux shows the path it was started from.
const worker = "elastos-component-worker";
const workerDigest = sha(join(data, "bin", worker));
const appWorkers = () => execFileSync("ps", ["-axwwo", "pid=,command="], { encoding: "utf8" }).split("\n")
  .map(line => line.trim().match(/^(\d+) (.*)$/)).filter(row => row?.[2].startsWith(realpathSync(data)))
  .filter(([, , command]) => process.platform === "darwin"
    ? existsSync(command) && sha(command) === workerDigest : command.endsWith(`/bin/${worker}`))
  .map(([, pid]) => Number(pid));
// What Home's child Runtime, which runs the apps, records about Documents: one
// row for each time it was opened, also for those that have ended.
const recorded = async () => {
  const { api_url, attach_secret } = JSON.parse(readFileSync(join(data, "home-runtime-coords.json"), "utf8"));
  const attached = await fetch(new URL("/api/auth/attach", api_url), { method: "POST",
    headers: { "content-type": "application/json" }, body: JSON.stringify({ secret: attach_secret, scope: "shell" }) });
  assert.equal(attached.status, 200);
  const listed = await fetch(new URL("/api/capsules", api_url), {
    headers: { authorization: `Bearer ${(await attached.json()).token}` } });
  assert.equal(listed.status, 200);
  return (await listed.json()).capsules.filter(app => app.name === "documents");
};
// Home also has a worker compile an app ahead of the next press: after a launch,
// and again once it dropped a program whose app was lost. That worker runs no
// app, so Home records none for it. It ends with its answer, within the 30
// seconds Home gives it (EXCHANGE in worker_load_home.rs).
const PREPARE_LIMIT_MS = 30000;
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const running = async () => (await recorded()).filter(app => app.status === "running").map(app => app.id).sort();
// The processes of the running Documents, one for each that Home records. The
// same Documents and the same processes must be there from the first look to the
// last; only a worker beyond them may end meanwhile, and only a preparing one
// does so without a change in Home's record.
const documentsWorkers = async (count, why, named = []) => {
  const first = appWorkers();
  for (const pid of named) assert(first.includes(pid), `${why}: ${pid} is gone`);
  const open = await running();
  assert.equal(open.length, count, `${why}: what Home records`);
  const deadline = Date.now() + PREPARE_LIMIT_MS;
  let now = appWorkers();
  while (now.length > count && Date.now() < deadline) {
    await sleep(50);
    now = appWorkers();
  }
  assert.equal(now.length, count, `${why}: ${now}`);
  for (const pid of now) assert(first.includes(pid), `${why}: ${pid} is new`);
  for (const pid of named) assert(now.includes(pid), `${why}: ${pid} is gone`);
  // Home records a lost process within moments. Half a second later its record
  // shows whether one of these processes stands in for a Documents that was lost.
  await sleep(500);
  assert.deepEqual(await running(), open, `${why}: Home's record changed`);
  const last = appWorkers();
  for (const pid of now) assert(last.includes(pid), `${why}: ${pid} is gone`);
  return now;
};
const { chromium } = requireProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-name").waitFor({ state: "visible", timeout: 60000 });
  await page.locator("#home-unlock-name").fill("Documents installed proof");
  const registered = page.waitForResponse(r => r.url().endsWith("/api/auth/passkey/register/complete"));
  await page.locator("#home-unlock-primary").click();
  assert((await registered).ok());
  await page.waitForFunction(() => document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  const shell = await (await page.locator("#active-shell-frame").elementHandle()).contentFrame();
  await shell.locator("#desktop").waitFor({ state: "visible" });
  if (await shell.locator("#setup-sheet").isVisible()) await shell.locator("#setup-sheet-close").click();
  // The shell clears location.hash before Desktop is shown. The parent frame's
  // data-route still carries the token the host checks on a launch message.
  const shellHomeToken = () => page.locator("#active-shell-frame").evaluate((frame) => {
    const route = frame.dataset.route || frame.getAttribute("src") || "";
    const hash = new URL(route, location.href).hash.replace(/^#/, "");
    return new URLSearchParams(hash).get("home_token") || "";
  });
  const launch = async (target, query = {}) => {
    const homeToken = await shellHomeToken();
    assert.ok(homeToken, "active shell route keeps the Home token");
    const response = page.waitForResponse(r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target);
    await shell.evaluate(({ target, query, homeToken }) => parent.postMessage({
      type: "home:launch-target", requestId: `installed-${target}`, target, query, homeToken,
    }, "*"), { target, query, homeToken });
    const result = await response;
    const reply = await result.json();
    assert.equal(result.status(), 200, `${target} launch: ${reply.code || "unexpected response"}`);
    return reply;
  };
  const library = await launch("library");
  const token = new URLSearchParams(new URL(library.route, base).hash.slice(1)).get("home_token");
  const home = await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return fetchJson("/api/apps/home/summary");
  });
  const uri = `${home.browser_state.localhost_root}/Documents/ap5-installed.md`;
  const write = await context.request.post(`${base}/api/provider/object/write`, { headers: {
    "x-elastos-home-token": token, origin: "null", referer: `${base}/apps/library/`,
  }, data: { uri, data: Buffer.from("# Installed Documents\n\nRetained body.\n\n## Second heading\n").toString("base64") } });
  assert.equal(write.status(), 200);
  assert.equal((await write.json()).status, "ok");
  const documents = await launch("documents", { uri });
  assert.equal(documents.attach_kind, "component");
  assert.equal(documents.capsule_id, "documents");
  assert.equal(documents.route, "");
  const readFrame = () => page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    return fetchJson("/api/apps/home/frame?app=documents");
  });
  try {
    await page.locator('#home-v2-frame[data-app="documents"]').getByRole("button", { name: "Outline", exact: true }).waitFor({ state: "visible", timeout: 60000 });
  } catch (err) {
    const [frame, element] = await Promise.all([
      readFrame().catch(e => ({ error: String(e) })),
      page.evaluate(() => {
        const el = document.querySelector("#home-v2-frame");
        return el && {
          text: el.textContent.slice(0, 2000),
          html: el.outerHTML.slice(0, 2000),
        };
      }).catch(e => ({ error: String(e) })),
    ]);
    console.error("Documents frame response:", JSON.stringify(frame));
    console.error("Documents frame element:", element);
    throw err;
  }
  const before = await readFrame();
  assert.equal(before.revision, 1);
  assert(JSON.stringify(before.nodes).includes("Installed Documents"));
  const outline = page.locator("#home-v2-frame").getByRole("button", { name: "Outline", exact: true });
  // Reach the rendered button through native Tab traversal, then activate Enter.
  for (let index = 0; index < 100 && !await outline.evaluate(el => el === document.activeElement); index++) await page.keyboard.press("Tab");
  assert(await outline.evaluate(el => el === document.activeElement), "Tab reaches Outline");
  const press = page.waitForResponse(r => r.url().endsWith("/api/apps/home/press"));
  await page.keyboard.press("Enter");
  assert.equal((await press).status(), 204);
  await page.locator("#home-v2-frame").getByText("Document outline", { exact: true }).waitFor();
  const after = await readFrame();
  assert.equal(after.revision, 2);
  assert.notDeepEqual(after.nodes, before.nodes);
  await documentsWorkers(1, "Documents answered that press from a worker process of its own");
  assert(!JSON.stringify(after.nodes).includes("Retained body."));
  for (const action of ["view.outline", "unknown"]) {
    const refusal = await page.evaluate(async ({ action }) => {
      const { homeAuthorityToken } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
      const response = await fetch("/api/apps/home/press", { method: "POST", headers: { "content-type": "application/json", "x-elastos-home-token": homeAuthorityToken }, body: JSON.stringify({ app: "documents", revision: action === "unknown" ? 2 : 1, action }) });
      return response.status;
    }, { action });
    assert.equal(refusal, 409);
  }
  const writeDocument = async (name, text) => {
    const target = `${home.browser_state.localhost_root}/Documents/${name}`;
    const written = await context.request.post(`${base}/api/provider/object/write`, { headers: {
      "x-elastos-home-token": token, origin: "null", referer: `${base}/apps/library/`,
    }, data: { uri: target, data: Buffer.from(text).toString("base64") } });
    const payload = await written.json();
    assert.equal(written.status(), 200, JSON.stringify(payload));
    assert.equal(payload.status, "ok");
    return target;
  };
  const secondUri = await writeDocument("ap5-second.md", "# Second document\n\nOther body.\n");
  const second = await launch("documents", { uri: secondUri });
  assert.equal(second.launch_status, "launched");
  await page.locator('#home-v2-frame[data-app="documents"]').getByText("Second document", { exact: true }).waitFor({ timeout: 60000 });
  const secondFrame = await readFrame();
  assert(JSON.stringify(secondFrame.nodes).includes("Second document"));
  assert(!JSON.stringify(secondFrame.nodes).includes("Retained body."));
  const secondPress = page.waitForResponse(r => r.url().endsWith("/api/apps/home/press"));
  await page.locator("#home-v2-frame").getByRole("button", { name: "Outline", exact: true }).click();
  assert.equal((await secondPress).status(), 204);
  await page.locator("#home-v2-frame").getByText("Document outline", { exact: true }).waitFor();
  const marker = "LARGE DOCUMENT MARKER";
  const parts = [];
  let span = 0;
  const target = 16345;
  while (span < target) {
    const take = Math.min(962, target - span);
    parts.push(span === 0 ? marker + "b".repeat(take - marker.length) : "b".repeat(take));
    span += take;
  }
  const boundary = parts.join("\n\n");
  assert(Buffer.byteLength(boundary) <= 16384, `readable document is ${Buffer.byteLength(boundary)} bytes`);
  const boundaryUri = await writeDocument("ap5-boundary.txt", boundary);
  const boundaryLaunch = await launch("documents", { uri: boundaryUri });
  assert.equal(boundaryLaunch.launch_status, "launched");
  await page.locator('#home-v2-frame[data-app="documents"]').getByText(marker).waitFor({ timeout: 60000 });
  const boundaryFrame = await readFrame();
  const boundaryText = JSON.stringify(boundaryFrame.nodes);
  assert(boundaryText.includes(marker));
  assert(boundaryText.includes("more content is not shown"));
  let over = "";
  while (Buffer.byteLength(over) < 20 * 1024) {
    const room = Math.min(900, 20 * 1024 - Buffer.byteLength(over));
    over += "c".repeat(room);
    if (Buffer.byteLength(over) < 20 * 1024) over += "\n\n";
  }
  const overUri = await writeDocument("ap5-large.txt", over);
  const overLaunch = await launch("documents", { uri: overUri });
  assert.equal(overLaunch.launch_status, "launched");
  await page.locator('#home-v2-frame[data-app="documents"]').getByText("over the read cap").waitFor({ timeout: 60000 });
  const overFrame = await readFrame();
  const overText = JSON.stringify(overFrame.nodes);
  assert(overText.includes("over the read cap"));
  assert(!overText.includes(marker));
  const overPress = page.waitForResponse(r => r.url().endsWith("/api/apps/home/press"));
  await page.locator("#home-v2-frame").getByRole("button", { name: "Outline", exact: true }).click();
  assert.equal((await overPress).status(), 204);
  await page.locator("#home-v2-frame").getByText("Document outline", { exact: true }).waitFor({ timeout: 60000 });
  const overOutline = await readFrame();
  assert(overOutline.revision > overFrame.revision, "Outline press paints a later frame");
  assert(JSON.stringify(overOutline.nodes).includes("Document outline"));
  const close = page.locator('#home-v2-frame > [data-frame-part="close"]');
  await close.waitFor({ state: "visible" });
  await close.click();
  await page.locator("#home-v2-frame").waitFor({ state: "hidden" });
  const kept = await readFrame();
  assert.equal(kept.revision, overOutline.revision);
  assert(JSON.stringify(kept.nodes).includes("Document outline"), "Close leaves the Documents resident");
  const again = await launch("documents", { uri: overUri });
  assert.equal(again.launch_status, "launched");
  await page.locator('#home-v2-frame[data-app="documents"]').getByText("over the read cap").waitFor({ timeout: 60000 });
  await shell.locator("#desktop").click();
  await page.keyboard.press("Escape");
  await page.locator("#home-v2-frame").waitFor({ state: "hidden" });
  const keptAfterEscape = await readFrame();
  assert(
    JSON.stringify(keptAfterEscape.nodes).includes("over the read cap"),
    "Escape leaves the Documents resident",
  );
  for (const path of ["/apps/documents/", "/apps/documents/documents.js"]) {
    const response = await context.request.get(base + path);
    assert.equal(response.status(), 404);
    assert.equal(await response.text(), "web_projection_removed: documents");
  }
  const spacedUri = await writeDocument("New File.txt", "# New File\n\nA name with a space.\n");
  assert(spacedUri.endsWith("/New File.txt"));
  const spaced = await launch("documents", { uri: spacedUri });
  assert.equal(spaced.launch_status, "launched");
  await page.locator('#home-v2-frame[data-app="documents"]').getByText("New File", { exact: true }).waitFor({ timeout: 60000 });
  const spacedFrame = await readFrame();
  assert(JSON.stringify(spacedFrame.nodes).includes("A name with a space."));
  await page.screenshot({ path: join(evidence, "documents-desktop.png"), fullPage: true });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({ path: join(evidence, "documents-phone.png"), fullPage: true });
  const system = await launch("system");
  const systemToken = new URLSearchParams(new URL(system.route, base).hash.slice(1)).get("home_token");
  assert.ok(systemToken, "system launch carries a Home token");
  const enabled = await context.request.post(`${base}/api/apps/system/access/guest-registration`, {
    headers: { "x-elastos-home-token": systemToken, origin: "null", "content-type": "application/json" },
    data: { enabled: true },
  });
  assert.equal(enabled.status(), 200, await enabled.text());
  const guestContext = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  let guestRole = "";
  try {
    const guestPage = await guestContext.newPage();
    const guestCdp = await guestContext.newCDPSession(guestPage);
    await guestCdp.send("WebAuthn.enable");
    await guestCdp.send("WebAuthn.addVirtualAuthenticator", { options: {
      protocol: "ctap2", transport: "internal", hasResidentKey: true,
      hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
    } });
    assert((await guestPage.goto(`${base}/home/`)).ok());
    await guestPage.locator("#home-unlock-create").waitFor({ state: "visible", timeout: 60000 });
    await guestPage.locator("#home-unlock-create").click();
    await guestPage.locator("#home-unlock-name").fill("Documents guest");
    const registered = guestPage.waitForResponse(r => r.url().endsWith("/api/auth/passkey/register/complete"));
    await guestPage.locator("#home-unlock-primary").click();
    assert((await registered).ok());
    await guestPage.waitForFunction(() => document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
    const guestShell = await (await guestPage.locator("#active-shell-frame").elementHandle()).contentFrame();
    await guestShell.locator("#desktop").waitFor({ state: "visible" });
    if (await guestShell.locator("#setup-sheet").isVisible()) await guestShell.locator("#setup-sheet-close").click();
    const guestHomeToken = await guestPage.locator("#active-shell-frame").evaluate((frame) => {
      const route = frame.dataset.route || frame.getAttribute("src") || "";
      const hash = new URL(route, location.href).hash.replace(/^#/, "");
      return new URLSearchParams(hash).get("home_token") || "";
    });
    assert.ok(guestHomeToken, "guest shell keeps a Home token");
    const guestLaunch = async (target, query = {}) => {
      const response = guestPage.waitForResponse(r => r.url().endsWith("/api/apps/home/launch") && r.request().postDataJSON().target === target);
      await guestShell.evaluate(({ target, query, homeToken }) => parent.postMessage({
        type: "home:launch-target", requestId: `guest-${target}`, target, query, homeToken,
      }, "*"), { target, query, homeToken: guestHomeToken });
      const result = await response;
      const text = await result.text();
      assert.equal(result.status(), 200, text);
      return JSON.parse(text);
    };
    const guestLibrary = await guestLaunch("library");
    const guestLibraryToken = new URLSearchParams(new URL(guestLibrary.route, base).hash.slice(1)).get("home_token");
    assert.ok(guestLibraryToken, "guest Library launch carries a Home token");
    const guestSystem = await guestLaunch("system");
    const guestSystemToken = new URLSearchParams(new URL(guestSystem.route, base).hash.slice(1)).get("home_token");
    assert.ok(guestSystemToken, "guest System launch carries a Home token");
    const guestSummary = await guestContext.request.get(`${base}/api/apps/system/summary`, {
      headers: { "x-elastos-home-token": guestSystemToken, origin: "null" },
    });
    const guestSummaryText = await guestSummary.text();
    assert.equal(guestSummary.status(), 200, guestSummaryText);
    const guestAccess = JSON.parse(guestSummaryText).access;
    guestRole = guestAccess.role;
    assert.equal(guestRole, "guest");
    assert.notEqual(guestAccess.localhost_root, home.browser_state.localhost_root);
    const guestUri = `${guestAccess.localhost_root}/Documents/Guest Notes.md`;
    const guestWrite = await guestContext.request.post(`${base}/api/provider/object/write`, { headers: {
      "x-elastos-home-token": guestLibraryToken, origin: "null", referer: `${base}/apps/library/`,
    }, data: { uri: guestUri, data: Buffer.from("# Guest Notes\n\nGuest principal file.\n").toString("base64") } });
    assert.equal(guestWrite.status(), 200, await guestWrite.text());
    const ownersWorker = await documentsWorkers(1, "only the owner's Documents runs");
    const guestDocuments = await guestLaunch("documents", { uri: guestUri });
    assert.equal(guestDocuments.attach_kind, "component");
    assert.equal(guestDocuments.launch_status, "launched");
    await guestPage.locator('#home-v2-frame[data-app="documents"]').getByText("Guest Notes", { exact: true }).waitFor({ timeout: 60000 });
    const guestFrame = await guestPage.evaluate(async () => {
      const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
      return fetchJson("/api/apps/home/frame?app=documents");
    });
    const guestText = JSON.stringify(guestFrame.nodes);
    assert(guestText.includes("Guest principal file."));
    assert(!guestText.includes("A name with a space."));
    // Two people, two Documents, two processes. The owner's is lost: the
    // owner's app ends, and the guest's still answers a press.
    const lost = ownersWorker[0];
    const both = await documentsWorkers(2, "each person's Documents has a process", [lost]);
    const open = (await recorded()).filter(app => app.status === "running").map(app => app.id);
    assert.equal(open.length, 2, "two Documents are running");
    const outcomes = async () => (await recorded()).filter(app => open.includes(app.id))
      .map(app => `${app.status}: ${app.cause ?? "-"}`).sort();
    process.kill(lost, "SIGKILL");
    const ended = ["failed: abnormal worker exit", "running: -"];
    for (let tries = 0; tries < 100 && String(await outcomes()) !== String(ended); tries++) await page.waitForTimeout(100);
    assert.deepEqual(await outcomes(), ended, "Home records why the owner's Documents ended");
    assert.deepEqual((await readFrame()).nodes, []);
    const kept = both.filter(pid => pid !== lost);
    // Home records the end after it has waited for the process: no grace here.
    assert(!appWorkers().includes(lost), "the owner's process is gone once Home records its end");
    await documentsWorkers(1, "only the guest's Documents runs", kept);
    const guestPress = guestPage.waitForResponse(r => r.url().endsWith("/api/apps/home/press"));
    await guestPage.locator("#home-v2-frame").getByRole("button", { name: "Outline", exact: true }).click();
    assert.equal((await guestPress).status(), 204);
    await guestPage.locator("#home-v2-frame").getByText("Document outline", { exact: true }).waitFor();
    // The worker is lost, for Home and for the child Runtime that has a copy.
    // An open is refused, and nothing runs the app instead. Put back in Home's
    // folder, as `elastos setup` does, the next open works. The guest's app
    // runs in the same process all along.
    const installed = join(data, "bin", worker);
    const share = process.platform === "darwin" ? "Library/Application Support/elastos" : ".local/share/elastos";
    const childs = join(data, "managed-runtimes/home/home", share, "bin", worker);
    assert(existsSync(childs), "the child Runtime has its own copy");
    renameSync(installed, `${installed}.away`);
    rmSync(childs);
    const refused = await launch("documents", { uri: spacedUri });
    assert.equal(refused.launch_status, "failed");
    assert(JSON.stringify(refused).includes("app_worker_unavailable"), JSON.stringify(refused));
    await documentsWorkers(1, "a refused open runs no app", kept);
    renameSync(`${installed}.away`, installed);
    const repaired = await launch("documents", { uri: spacedUri });
    assert.equal(repaired.launch_status, "launched", JSON.stringify(repaired));
    await page.locator('#home-v2-frame[data-app="documents"]').getByText("New File", { exact: true }).waitFor({ timeout: 60000 });
    await documentsWorkers(2, "the guest's Documents kept its process", kept);
    const stillGuests = guestPage.waitForResponse(r => r.url().endsWith("/api/apps/home/press"));
    await guestPage.locator("#home-v2-frame").getByRole("button", { name: "Document", exact: true }).click();
    assert.equal((await stillGuests).status(), 204, "the guest's Documents still answers");
    await guestPage.locator("#home-v2-frame").getByText("Guest principal file.", { exact: true }).waitFor();
  } finally {
    await guestContext.close();
  }
  writeFileSync(join(evidence, "documents-installed.json"), JSON.stringify({ source: receipt.source, installation_receipt_sha256: sha(join(data, "receipts/source-home-installation.json")), runtime_sha256: sha(join(data, "bin/elastos")), component_sha256: sha(wasm), first_revision: before.revision, pressed_revision: after.revision, keyboard: "Tab/Enter", web_refusal: "web_projection_removed: documents", spaced_name: "New File.txt", guest_role: guestRole }) + "\n");
  console.log("[documents-typed-frame-installed] PASS");
} finally {
  await browser.close();
}
