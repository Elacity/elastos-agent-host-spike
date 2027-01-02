#!/usr/bin/env node
import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { appendFileSync, existsSync, readdirSync, readFileSync, statfsSync, writeFileSync, renameSync } from "node:fs";
import { basename, join } from "node:path";
import { answerGrows, answerText, ask, chooseModel, lastAnswer, longestAnswer, modelRun, modelStatus, modelVerb, newChat, pressForModel, roomIsFree, runStatus as statusOfRun, showModelSheet, waitForNote } from "./ci-installed-home-apps.mjs";
import { assertJourneyEqual, engineControlFailureLine, journeyFailurePlace, publicJourneyFailure, recordJourneyFailure, timedPhases } from "./ci-installed-home-failure.mjs";
import { systemPage } from "./lib/journey.mjs";
import { crashInstalledModelRun, promptUntilBoxObserved, waitBehindModelRun, stopInstalledModelRun, stopRunningModelTurn } from "./ci-installed-home-model-stop.mjs";
import { HOME_MENU, HOME_SETTINGS, ICONS_SWITCH, STATUS_MENU, inScreen, installedHomePassphrase, openAssistantFromMarketplace, openInstalledApp, openInstalledAssistant, openInstalledHomeKeys, readyInstalledDesktop, reopenInstalledAssistant, resizeInstalledHome, returnInstalledHome } from "./ci-installed-home-navigation.mjs";
import { systemInFront } from "./lib/home-place.mjs";
const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(require("playwright"));
const [base, evidence, data, mode, resourceControl] = process.argv.slice(2);
assert(!mode || ["--home-only", "--memory-refusal", "--resource-lifecycle", "--model-repair"].includes(mode), "supported installed journey mode required");
assert(Boolean(resourceControl) === ["--memory-refusal", "--resource-lifecycle", "--model-repair"].includes(mode));
const fixture = JSON.parse(readFileSync(join(evidence, "package.json")));
const cid = fixture.cid;
// A holder Get reads the package over Carrier in 64 KiB bounded reads; a same-Home Get is local.
const readyMs = fixture.carrier_holder === true ? 15 * 60 * 1000 : 180000;
let browser, browserOpening, browserClosing, page;
let journeyFailed = false;
let ownerToken;
const refused = [];
const phases = timedPhases();
const runStatus = statusOfRun(data);
function closeBrowser() {
  browserClosing ??= (async () => {
    const owned = browser ?? await browserOpening;
    await owned?.close();
    if (resourceControl) writeFileSync(join(resourceControl, "browser-stopped.json"), JSON.stringify({ closed: true }), { flag: "wx", mode: 0o600 });
  })();
  return browserClosing;
}
if (resourceControl) {
  for (const [name, code] of [["SIGTERM", 143], ["SIGINT", 130]]) {
    process.once(name, () => { closeBrowser().then(() => process.exit(code), () => process.exit(1)); });
  }
}
let stage = "journey";
let subcheck = null;
const results = {};
const disk = {};
let resourceSequence = 0;
const resourceTurns = [];
const modelRepair = {};
async function resourceAction(action) {
  const id = ++resourceSequence;
  const path = join(resourceControl, "request.json");
  writeFileSync(path + ".next", JSON.stringify({ id, action }), { flag: "wx", mode: 0o600 });
  renameSync(path + ".next", path);
  // Repair engine_running waits 20 s; this reader waits 25 s, so the inner deadline stays shorter.
  const deadline = Date.now() + (action === "restart_get" ? 150000 : action === "idle_stopped" ? 100000 : 25000);
  while (Date.now() < deadline) {
    let response;
    try { response = JSON.parse(readFileSync(join(resourceControl, "response.json"), "utf8")); }
    catch (error) { if (error.code !== "ENOENT") throw error; }
    if (response?.id === id) {
      if (["engine_running", "engine_stopped"].includes(action)) {
        if (response.status !== "passed" && Object.hasOwn(response, "reason")) {
          console.error(engineControlFailureLine(action, response.reason));
        }
        try { assertJourneyEqual(`${action}_status`, response.status, "passed"); }
        catch (error) {
          if (Object.hasOwn(response, "reason")) error.engineControlReason = response.reason;
          throw error;
        }
      } else assert.equal(response.status, "passed", "owned finite-resource stage passes");
      return response;
    }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.fail("owned finite-resource stage deadline");
}
// This only has to keep a small model writing. Asked for a list from 1 to 1000,
// SmolLM2 had ended its answer before the page showed a word in 14 of 25 tries;
// asked for this in 2 of 55.
const longPrompt = "Write a very long and detailed novel about a lighthouse keeper. Begin with chapter one and keep writing.";
const startResourceTurn = (assistant, offer, prompt) => ask(assistant, data, offer, prompt);
// A check that needs a running turn begins a new one when the model ended its
// answer first. An empty chat keeps earlier answers out of the model's context,
// and text on the page is then this turn's own.
async function nextLongTurn(assistant, offer) {
  await newChat(assistant);
  await longestAnswer(assistant, 1024);
  return startResourceTurn(assistant, offer, longPrompt);
}
/** The last answer of the room. Home has the whole one a moment before the screen does, so this waits for that moment. */
async function wholeAnswer(assistant, words) {
  await assistant.locator('button[title="Answer again"]').last().waitFor({ state: "visible", timeout: 10000 });
  for (const deadline = Date.now() + 10000; ; await new Promise(resolve => setTimeout(resolve, 100))) {
    const text = shown(await answerText(assistant));
    if (text === shown(words) || Date.now() > deadline) return text;
  }
}
async function resourceReply(assistant, offer, label) {
  await roomIsFree(assistant);
  await longestAnswer(assistant, 16);
  const turn = await startResourceTurn(assistant, offer, "Say hello in one sentence.");
  const final = await turn.terminal;
  assert.equal(final.status, "completed");
  assert(final.output.text.trim());
  await roomIsFree(assistant);
  assert.equal(await wholeAnswer(assistant, final.output.text), shown(final.output.text), "the room shows the whole answer");
  resourceTurns.push({ stage: label, run_id: turn.run.run_id, status: final.status });
  await page.screenshot({ path: join(evidence, `${mode === "--model-repair" ? "repair" : "finite"}-${label}.png`), fullPage: true });
  return turn;
}
// The room draws the marks of an answer and folds its white space.
const shown = text => text.replace(/\s+/g, " ").trim();
async function resourceLifecycle(assistant, offer, context) {
  stage = "finite_resource_lifecycle";
  subcheck = "contender_launch";
  await resizeInstalledHome(page, { width: 1440, height: 900 });
  await reopenInstalledAssistant(page);
  const secondPage = await context.newPage();
  try {
    // Each Home launches its own Assistant and completes the Shell's room handoff.
    subcheck = "open_assistant";
    const second = await openInstalledAssistant(secondPage, `${base}/home/`);
    subcheck = "contender_configure";
    await newChat(second);
    await chooseModel(second, await modelTitle(cid));
    // Two empty chats are one and the same. With a question in it, this page stands in a conversation of its own. This
    // stage is about two conversations that want one model. One conversation open twice is another matter: there Home
    // 3.0 says wrongly, until the answer is written, that it does not know how it ended (known limits, docs/RELEASE_3.0.md).
    assert.equal((await (await startResourceTurn(second, offer, "Say hello.")).terminal).status, "completed");
    await roomIsFree(second);
    subcheck = "owner_configure";
    await newChat(assistant);
    await longestAnswer(assistant, 1024);
    subcheck = "owner_start";
    const first = await startResourceTurn(assistant, offer, longPrompt);
    await resourceAction("engine_running");
    subcheck = "busy";
    const { owner, contender, final: waited, rounds: busyRounds } = await waitBehindModelRun({ runStatus,
      startOwner: round => round === 1 ? first : nextLongTurn(assistant, offer),
      startContender: () => startResourceTurn(second, offer, "Say hello."),
      contenderAssistant: second });
    assert(owner.run.terminal_at_ms == null && ["prepared", "running"].includes(owner.run.status));
    await secondPage.screenshot({ path: join(evidence, "finite-model-busy.png"), fullPage: true });
    resourceTurns.push({ stage: "busy", run_id: contender.run.run_id, status: waited.status, code: waited.error.code, rounds: busyRounds });
    results.model_busy = "passed";
    subcheck = "stop";
    const { turn: stopping, final: stopped, rounds: stopRounds } = await stopRunningModelTurn({ assistant, runStatus,
      startTurn: round => round === 1 ? owner : nextLongTurn(assistant, offer) });
    await resourceAction("engine_stopped");
    resourceTurns.push({ stage: "stop", run_id: stopping.run.run_id, status: stopped.status, rounds: stopRounds });
    results.model_stop = "passed";
  } finally { await secondPage.close(); }
  subcheck = "stop_recovery";
  await resourceReply(assistant, offer, "stop_recovery");
  results.model_stop_recovery = "passed";
  subcheck = "idle";
  const warm = await resourceAction("engine_running");
  // A visible answer can keep its model ready. Check idle release after leaving the room.
  await returnInstalledHome(page, evidence);
  await resourceAction("idle_stopped");
  results.model_idle_release = "passed";
  subcheck = "idle_recovery";
  await reopenInstalledAssistant(page);
  await resourceReply(assistant, offer, "idle_recovery");
  const restarted = await resourceAction("engine_running");
  assert(warm.engine_pid !== restarted.engine_pid || warm.engine_start_ticks !== restarted.engine_start_ticks);
  results.model_idle_recovery = "passed";
  subcheck = "crash";
  const { turn: crashing, engine: doomed, final: failed, rounds } = await crashInstalledModelRun({ runStatus, resourceAction,
    startTurn: async () => {
      const turn = await nextLongTurn(assistant, offer);
      await answerGrows(assistant, data, turn);
      return turn;
    },
    visibleFailure: message => waitForNote(assistant, message) });
  resourceTurns.push({ stage: "engine_crash", run_id: crashing.run.run_id, status: failed.status, code: failed.error?.code, rounds });
  results.model_engine_crash = "passed";
  subcheck = "crash_recovery";
  await resourceReply(assistant, offer, "crash_recovery");
  const recovered = await resourceAction("engine_running");
  assert(doomed.engine_pid !== recovered.engine_pid || doomed.engine_start_ticks !== recovered.engine_start_ticks);
  results.model_crash_recovery = "passed";
  stage = "finite_home_recovery";
  subcheck = null;
  await returnInstalledHome(page, evidence);
  results.finite_home_recovery = "passed";
}

async function repairJourney(assistant, offer) {
  assert(fixture.model_repair && fixture.carrier_holder && fixture.models.length === 2);
  const other = fixture.models[1];
  assert.notEqual(other.cid, cid);
  assert.notEqual(other.model_sha256, fixture.model_sha256);
  await resizeInstalledHome(page, { width: 1440, height: 900 });
  await reopenInstalledAssistant(page);
  stage = "model_stop_get_different";
  subcheck = "stop_real_stream";
  const owner = await stopInstalledModelRun({ assistant, resourceAction, runStatus,
    startTurn: () => nextLongTurn(assistant, offer) });
  modelRepair.stop = { run_id: owner.run.run_id, status: "cancelled", runtime_owned_engine: true, whole_engine_exit: true };
  await page.screenshot({ path: join(evidence, "repair-stop.png"), fullPage: true });
  subcheck = "get_other_model";
  await returnInstalledHome(page, evidence);
  let marketplace = await app("marketplace");
  await showModelSheet(marketplace, other.cid);
  await pressForModel(marketplace, data, other.cid, "Get");
  const second = await readyModel(marketplace, other.cid);
  assert.notEqual(second.model_runtime.offer_id, offer);
  await page.screenshot({ path: join(evidence, "repair-qwen-ready.png"), fullPage: true });
  subcheck = "open_assistant";
  const nextAssistant = await openInstalledAssistant(page, `${base}/home/`);
  await newChat(nextAssistant);
  await chooseModel(nextAssistant, await modelTitle(other.cid));
  subcheck = "other_model_reply";
  const replied = await resourceReply(nextAssistant, second.model_runtime.offer_id, "qwen-reply");
  const previous = modelRun(data, owner.run.run_id);
  assert.equal(previous?.offer.id, offer);
  assert.equal(previous.status, "cancelled");
  assert(previous.output == null);
  modelRepair.stop.journal_after_different_reply = "cancelled";
  modelRepair.different_model = { cid: other.cid, model_sha256: other.model_sha256, offer_id: second.model_runtime.offer_id,
    run_id: replied.run.run_id, status: "completed", runtime_restart_before_get: false };
  results.model_stop_get_different = "passed";
  await resizeInstalledHome(page, { width: 390, height: 844 });
  await reopenInstalledAssistant(page);
  await page.screenshot({ path: join(evidence, "repair-qwen-reply-phone.png"), fullPage: true });
  await resizeInstalledHome(page, { width: 1440, height: 900 });
  await reopenInstalledAssistant(page);
  await returnInstalledHome(page, evidence);
  marketplace = await app("marketplace");
  stage = "model_interrupted_get_retry";
  subcheck = "fresh_get_precondition";
  // The owner removes this one model from the device: System > Models. Get and Try again below are pressed in Marketplace.
  await removeModel(other.cid);
  marketplace = await app("marketplace");
  await showModelSheet(marketplace, other.cid);
  subcheck = "partial_get";
  await pressForModel(marketplace, data, other.cid, "Get");
  await downloadAt(marketplace, (done, whole) => done > 0 && done < whole);
  await page.screenshot({ path: join(evidence, "repair-partial-get.png"), fullPage: true });
  const restarted = await resourceAction("restart_get");
  assert(restarted.home_restarted && restarted.weights_bytes > 0);
  modelRepair.interrupted_get = { kept_weights_bytes: restarted.weights_bytes, kept_weights_prefix_sha256: restarted.weights_prefix_sha256 };
  // Each wait after the restart has its own fixed label, so a failure names it.
  // The open page hears that Home is locked again and loads itself with the passphrase question. A load from here would
  // run into that one, and "Sign in" is no longer there to be pressed: the question stands in its place.
  subcheck = "restarted_page_load";
  await page.locator("#home-keys").waitFor({ state: "visible", timeout: 60000 });
  subcheck = "restarted_signed_in";
  await openInstalledHomeKeys(page, "Unlock Home");
  subcheck = "restarted_desktop";
  await readyInstalledDesktop(page);
  subcheck = "restarted_marketplace";
  marketplace = await app("marketplace");
  subcheck = "restarted_model_detail";
  await showModelSheet(marketplace, other.cid);
  subcheck = "restarted_retry_text";
  await modelStatus(marketplace).getByText("The download stopped before it finished. Try again.", { exact: true })
    .waitFor({ state: "visible", timeout: 60000 });
  await page.screenshot({ path: join(evidence, "repair-restart-retry.png"), fullPage: true });
  subcheck = "retry_retained_get";
  const retry = await pressForModel(marketplace, data, other.cid, "Try again");
  modelRepair.retry_operation_id = retry.operation_id;
  await downloadAt(marketplace, done => done >= restarted.weights_bytes, true);
  await page.screenshot({ path: join(evidence, "repair-resumed-get.png"), fullPage: true });
  const final = await readyModel(marketplace, other.cid);
  assert(final.model_runtime.dispatch_ready);
  await page.screenshot({ path: join(evidence, "repair-retry-ready.png"), fullPage: true });
  results.model_interrupted_get_retry = "passed";
}

// The bar of a download and how far it is. A small rest can be there before anybody looks, then the model is ready.
async function downloadAt(marketplace, enough, orReady = false) {
  const bar = inScreen(marketplace, "getting").locator("progress");
  for (const deadline = Date.now() + 60000; ; ) {
    if (orReady && await modelVerb(marketplace, "Open in Assistant").isVisible()) return;
    const now = await bar.evaluateAll(all => all.map(one => [one.value, one.max])).catch(() => []);
    if (now.length && enough(...now[0])) return;
    if (Date.now() > deadline) throw Object.assign(new Error("the download never came so far"), { name: "TimeoutError" });
    await new Promise(resolve => setTimeout(resolve, 100));
  }
}

/** System > Models > Manage models: the owner removes one model from this device. */
async function removeModel(modelCid) {
  const wait = { timeout: 60000 };
  const shell = await readyInstalledDesktop(page);
  await shell.locator(HOME_MENU).click(wait);
  await shell.locator(HOME_SETTINGS).click(wait);
  const models = (await systemPage(shell, await systemInFront(shell, wait), "models", wait))
    .locator("[data-model-management]").first();
  const remove = models.locator('[data-model-control="reclaim"]');
  const row = models.locator(`[data-model-control="select-${modelCid}"]`);
  await remove.or(row).first().waitFor({ state: "visible", ...wait });
  if (!await remove.isVisible()) await row.click(wait);
  await models.getByText(modelCid).waitFor({ state: "attached", ...wait });
  await remove.click(wait);
  await models.locator('[data-model-control="reclaim-confirm"]').click(wait);
  await models.locator('[data-model-control="use"]').waitFor({ state: "visible", ...wait });
  assert.equal((await catalogModel(modelCid)).model_runtime?.admitted, false, "the model is gone from this device");
  await shell.locator('section.window.window-active[data-target="system"] [data-action="close"]').first().click(wait);
}

async function readyModel(marketplace, modelCid) {
  await modelVerb(marketplace, "Open in Assistant").waitFor({ state: "visible", timeout: readyMs });
  const model = await catalogModel(modelCid);
  assert.equal(model?.model_runtime?.dispatch_ready, true);
  return model;
}
/** The name of a model, as Marketplace and Assistant show it. */
const modelTitle = async modelCid => (await catalogModel(modelCid)).title;
function observeDisk() {
  const usage = statfsSync(data);
  return { capacity_bytes: usage.blocks * usage.bsize, available_bytes: usage.bavail * usage.bsize };
}
async function app(target) {
  return openInstalledApp(page, target);
}
async function checkHomeLock(owner, desktop) {
  const read = path => JSON.parse(readFileSync(join(data, path)));
  assert(owner);
  const call = async (path, body, token = owner, expected = 200) => {
    const response = await page.request.fetch(base + "/api/" + path, {
      method: body ? "POST" : "GET", data: body, maxRedirects: 0, timeout: 60000,
      headers: { ...(token === owner ? { origin: base, referer: base + "/home/", "sec-fetch-site": "same-origin" } : { origin: "null" }), "x-elastos-home-token": token },
    });
    assert.equal(response.status(), expected, path);
    return expected === 200 ? response.json() : response.text();
  };
  const key = { passphrase: installedHomePassphrase };
  const launch = (target, query = {}) => call("apps/home/launch", { target, query });
  const appToken = async target => {
    // Home draws these apps itself, so their right has no address around it.
    const token = (await launch(target)).app_token;
    assert(token, `${target} gets its right from Home`);
    return token;
  };
  const token = await appToken("wallet");
  const managed = status => call("apps/wallet/wallet/managed", { chain_namespace: "eip155:1" }, token, status);
  const account = (await managed(200)).accounts[0].address;
  assert(account);
  // The owner's own switch: the page keeps saving its layout, so a layout
  // written behind it would lose the dock and could be saved over.
  const layout = async () => (await call("apps/home/summary")).browser_state.layout;
  await desktop.locator(STATUS_MENU).click({ timeout: 30000 });
  await desktop.locator(ICONS_SWITCH).click({ timeout: 30000 });
  for (const until = Date.now() + 30000; (await layout())?.desktopIconsVisible !== false;) {
    assert(Date.now() < until, "Home saves the hidden desktop icons");
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  await desktop.locator(STATUS_MENU).click({ timeout: 30000 });
  // Documents opens a file, so this Home gets one in its Library first.
  const { localhost_root } = (await call("apps/home/summary")).browser_state;
  const uri = `${localhost_root}/Documents/home-lock.md`;
  const written = await call("provider/object/write", { uri, data: Buffer.from("# Home lock\n").toString("base64") }, await appToken("library"));
  assert.equal(written.status, "ok");
  assert((await launch("documents", { uri })).capsule_id, "Documents launch accepted");
  const { api_url, attach_secret } = read("home-runtime-coords.json");
  const runtime = new URL(api_url);
  assert(runtime.protocol === "http:" && ["127.0.0.1", "[::1]", "localhost"].includes(runtime.hostname));
  const api = runtime.origin;
  const shell = await page.request.post(api + "/api/auth/attach", {
    data: { secret: attach_secret, scope: "shell" }, maxRedirects: 0,
  });
  const headers = { authorization: "Bearer " + (await shell.json()).token };
  const rows = async () => (await (await page.request.get(api + "/api/capsules", { headers, maxRedirects: 0 })).json()).capsules;
  const resident = (await rows()).find(r => r.name === "documents" && ["running", "starting"].includes(r.status));
  assert(resident, "Documents has a live activation");
  assert.equal((await call("auth/home/lock", {})).locked, true);
  const status = await call("auth/home/lock-status");
  assert.equal(status.locked, true);
  assert.equal(status.legacy_plaintext_keys_present, false);
  const stopped = (await rows()).find(r => r.id === resident.id);
  assert.deepEqual([stopped?.status, stopped?.cause], ["stopped", "stopped: Home locked"]);
  assert.equal(JSON.parse(await managed(423)).code, "home_locked");
  for (const path of ["apps/home/summary", "apps/home/state", "apps/home/active-shell", "apps/home/events"]) {
    await call(path, undefined, owner, 423);
  }
  await call("apps/home/state", { layout: { desktopIconsVisible: true } }, owner, 423);
  assert.equal(read("ElastOS/SystemServices/Wallet/wallet-key.enc").key_purpose, "wallet-storage");
  assert(!readdirSync(data, { recursive: true }).some(p => ["wallet-key.hex", "recovery-archive.key"].includes(basename(p))));
  assert(read("ElastOS/System/Auth/auth-state.json").audit.some(e => e.event_type === "auth.setup_key.destroyed" && e.signature));
  // The open page hears of the lock and loads itself again with the question. A reload from here would run into that load.
  await openInstalledHomeKeys(page, "Unlock Home");
  assert.equal((await managed(200)).accounts[0].address, account);
  assert.equal((await layout()).desktopIconsVisible, false);
  assert((await launch("documents", { uri })).capsule_id, "Documents launch accepted");
  assert((await rows()).some(r => r.name === "documents" && r.id !== resident.id && ["running", "starting"].includes(r.status)));
  console.log("Home lock stopped Documents and withheld Wallet and layout. Unlock restored access.");
}
/** What Home's own list says, asked with the sign-in of the owner. */
async function capsuleCatalog() {
  const response = await page.request.get(`${base}/api/capsules/catalog`, { maxRedirects: 0, timeout: 35000,
    headers: { origin: base, referer: `${base}/home/`, "sec-fetch-site": "same-origin", "x-elastos-home-token": ownerToken } });
  assert.equal(response.status(), 200, "Home answers its list");
  return response.json();
}
const catalogModel = async modelCid => (await capsuleCatalog()).capsules.find(row => row.cid === modelCid);
try {
  browserOpening = chromium.launch({ headless: true, handleSIGTERM: !resourceControl, handleSIGINT: !resourceControl });
  browser = await browserOpening;
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  page = await context.newPage();
  page.on("response", response => {
    const path = new URL(response.url()).pathname, answered = response.status() < 400;
    if (answered && path !== "/api/apps/home/launch") return;
    response.text().then(why => {
      // Home also answers 200 and says there that the app did not start. The sign-in of an app never goes into the log.
      const said = answered ? JSON.parse(why) : null;
      if (answered && ["launched", undefined].includes(said.launch_status)) return;
      refused.push(`${response.status()} ${path} ${answered ? `${said.target}: ${said.launch_detail}` : why.slice(0, 300)}`);
    }, () => {});
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  stage = "sign_in";
  assert((await page.goto(`${base}/home/`, { waitUntil: "domcontentloaded" })).ok(), "installed Home frontdoor responds successfully");
  await page.locator("#home-unlock-name").waitFor({ state: "visible", timeout: 60000 });
  await page.locator("#home-unlock-name").fill("CI journey");
  const completed = page.waitForResponse(response => response.url().endsWith("/api/auth/passkey/register/complete"));
  await page.locator("#home-unlock-primary").click();
  const registration = await completed;
  assert(registration.ok(), "new isolated Home passkey registration");
  // The page reloads below and the browser then drops this reply.
  const owner = (await registration.json()).home_token;
  await openInstalledHomeKeys(page);
  const shell = await readyInstalledDesktop(page, undefined, { isNew: true });
  await page.screenshot({ path: join(evidence, "home-desktop.png"), fullPage: true });
  await resizeInstalledHome(page, { width: 390, height: 844 });
  await shell.locator("#desktop").waitFor({ state: "visible" });
  await page.screenshot({ path: join(evidence, "home-phone.png"), fullPage: true });
  results.home_screenshots = "passed";
  await resizeInstalledHome(page, { width: 1440, height: 900 });
  stage = "home_lock";
  await checkHomeLock(owner, shell);
  results.home_lock = "passed";
  ownerToken = owner;
  stage = "model_package_admission";
  subcheck = "open_marketplace";
  const marketplace = await phases("open", () => app("marketplace"));
  subcheck = "catalog";
  const initialCatalog = await capsuleCatalog();
  assert.equal(initialCatalog.model_catalog_state, "verified");
  const initialModel = initialCatalog.capsules.find(row => row.cid === cid);
  assert.equal(initialModel?.signature_state, "catalog-signature-verified");
  if (resourceControl) {
    assert.equal(initialModel?.model_content?.minimum_memory_mb, 512);
    assert.equal(initialModel?.model_memory_fit, "fits", "signed minimum fits; dynamic run admission remains separate");
  }
  assert.equal(initialModel?.model_runtime?.dispatch_ready, false, "fresh Home starts before model admission");
  await phases("detail", () => showModelSheet(marketplace, cid, name => { subcheck = name; }));
  subcheck = "get_visible";
  await modelVerb(marketplace, "Get").waitFor({ state: "visible", timeout: 30000 });
  assert.equal((await modelStatus(marketplace).innerText()).trim(), "Not on this Home yet");
  subcheck = "get";
  disk.before_content_use = observeDisk();
  const got = await phases("get", () => pressForModel(marketplace, data, cid, "Get"));
  assert.equal(got.request_binding.capsule, "marketplace");
  assert.equal(got.request_binding.method, "content.use");
  if (mode === "--home-only") {
    stage = "engine_absent_refusal";
    subcheck = "first_refusal";
    const recovery = "This Home needs its local model engine. Install the engine through its setup, then try again.";
    // Get returns before model preparation finishes. The first refusal uses
    // the same bounded preparation window as the model-ready journey.
    const refusal = modelStatus(marketplace).getByText(recovery, { exact: true });
    await refusal.waitFor({ state: "visible", timeout: readyMs });
    const unavailable = (await catalogModel(cid))?.model_runtime;
    assert.equal(unavailable?.admitted, true, "engine refusal preserves admitted content");
    assert.equal(unavailable?.dispatch_ready, false);
    assert.equal(unavailable?.dispatch_unavailable_reason, "source_engine_required");
    assert.equal(unavailable?.offer_id, null);
    assert.equal(await modelVerb(marketplace, "Open in Assistant").count(), 0);
    await modelVerb(marketplace, "Try again").waitFor({ state: "visible", timeout: 10000 });
    await page.screenshot({ path: join(evidence, "engine-absent-refusal.png"), fullPage: true });
    subcheck = "retry";
    // The same words come back, so Home's own record says that it tried again.
    await pressForModel(marketplace, data, cid, "Try again");
    subcheck = "retry_refusal";
    await refusal.waitFor({ state: "visible", timeout: 90000 });
    await modelVerb(marketplace, "Try again").waitFor({ state: "visible", timeout: 10000 });
    const retained = (await catalogModel(cid))?.model_runtime;
    assert.equal(retained?.admitted, true);
    assert.equal(retained?.dispatch_ready, false);
    assert.equal(retained?.dispatch_unavailable_reason, "source_engine_required");
    subcheck = "open_assistant";
    const assistant = await app("assistant");
    subcheck = "composer";
    await inScreen(assistant, "question").first().waitFor({ state: "visible", timeout: 30000 });
    assert.equal(await page.getAttribute("body", "data-home-status"), "ready");
    results.engine_absent_refusal = "passed";
    results.engine_absent_home = "passed";
    writeFileSync(join(evidence, "home-journey.json"), JSON.stringify({
      results, disk, model_cid: cid, dispatch_unavailable_reason: retained.dispatch_unavailable_reason,
      journey: "signed Get with optional engine absent, clear Use refusal, Retry and usable Home",
    }, null, 2));
  } else {
    subcheck = "model_ready";
    const openAssistant = modelVerb(marketplace, "Open in Assistant");
    const ready = await readyModel(marketplace, cid);
    const offer = ready.model_runtime.offer_id;
    assert(/^model:[0-9a-f]{64}$/.test(offer));
    results.model_package_admission = "passed";
    await page.screenshot({ path: join(evidence, "model-ready.png"), fullPage: true });
    stage = "installed_runtime_reply";
    const assistant = await openAssistantFromMarketplace(page, openAssistant, name => { subcheck = name; });
    await chooseModel(assistant, await modelTitle(cid));
    await longestAnswer(assistant, 16);
    if (mode === "--memory-refusal") {
      stage = "memory_refusal";
      const refused = await startResourceTurn(assistant, offer, "Say hello in one sentence.");
      const terminal = await refused.terminal;
      assert.equal(terminal.status, "failed");
      assert.equal(terminal.error?.code, "model_memory_unavailable");
      assert.equal(terminal.error?.class, "context_rejected");
      // The refusal names the room it saw and the model's need (#98).
      const message = terminal.error?.message ?? "";
      assert.match(message, /^Not enough memory for this model: it needs \d+(?:\.\d)? GB and \d+(?:\.\d)? GB is available\. Close other apps, then try again\.$/);
      await waitForNote(assistant, message);
      await page.screenshot({ path: join(evidence, "finite-memory-refusal.png"), fullPage: true });
      resourceTurns.push({ stage: "memory_refusal", run_id: refused.run.run_id, status: terminal.status, code: terminal.error.code });
      results.memory_refusal = "passed";
      stage = "finite_home_recovery";
      await returnInstalledHome(page, evidence);
      results.finite_home_recovery = "passed";
      writeFileSync(join(evidence, "home-journey.json"), JSON.stringify({
        results, disk, model_cid: cid, offer_id: offer, max_output_tokens: 16, resource_turns: resourceTurns,
        journey: "signed Get succeeds; dynamic memory admission refuses Assistant Send; Home stays usable",
      }, null, 2));
    } else {
    const turn = await ask(assistant, data, offer, "Say hello in one sentence.");
    subcheck = "terminal_status";
    const terminal = await turn.terminal;
    assert.equal(terminal.status, "completed", "installed Runtime completes the visible Assistant turn");
    subcheck = "terminal_output";
    assert(terminal.output.text.trim().length > 0, "Runtime retains the real local reply");
    subcheck = "request_cap";
    // One token is about four letters. Without the limit this model writes on for hundreds.
    assert(terminal.output.text.length <= 16 * 12, "normal Assistant controls bound the greeting");
    subcheck = "reply_display";
    await roomIsFree(assistant, 10000);
    const text = await wholeAnswer(assistant, terminal.output.text);
    assert.equal(text, shown(terminal.output.text), "Assistant displays the real local reply");
    results.installed_runtime_reply = "passed";
    await page.screenshot({ path: join(evidence, "assistant-reply-desktop.png"), fullPage: true });
    subcheck = "reply_bounds";
    await resizeInstalledHome(page, { width: 390, height: 844 });
    await reopenInstalledAssistant(page);
    const phoneReply = lastAnswer(assistant);
    // The window takes the shape of the phone in a few pictures. Until then the reply lies where it was on the desk.
    let bounds;
    const lies = () => bounds && bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 390 && bounds.y + bounds.height <= 844;
    for (const deadline = Date.now() + 10000; !lies() && Date.now() < deadline; await new Promise(resolve => setTimeout(resolve, 100))) {
      await phoneReply.scrollIntoViewIfNeeded();
      bounds = await phoneReply.boundingBox();
    }
    assert(lies(), "phone viewport displays the local reply");
    assert.equal(shown(await answerText(assistant)), text);
    await page.screenshot({ path: join(evidence, "assistant-reply-phone.png"), fullPage: true });
    subcheck = null;
    // The other journeys send long prompts of their own, but they stop or crash
    // those, so an answer the box can be read in is made here for them too.
    const boxDone = process.env.CI_ENGINE_BOX_DONE ?? "";
    let observationTurns = 0;
    if (boxDone) {
      stage = "engine_box_observation";
      let desktop = false;
      observationTurns = await promptUntilBoxObserved({
        done: () => existsSync(boxDone),
        wait: ms => new Promise(resolve => setTimeout(resolve, ms)),
        sendLongPrompt: async () => {
          if (!desktop) {
            await resizeInstalledHome(page, { width: 1440, height: 900 });
            await reopenInstalledAssistant(page);
            await newChat(assistant);
            await longestAnswer(assistant, 1024);
            desktop = true;
          }
          await roomIsFree(assistant, 10000);
          return await (await startResourceTurn(assistant, offer, longPrompt)).terminal;
        },
      });
    }
    if (mode === "--resource-lifecycle") await resourceLifecycle(assistant, offer, context);
    if (mode === "--model-repair") await repairJourney(assistant, offer);
    writeFileSync(join(evidence, "home-journey.json"), JSON.stringify({
      results, disk, reply_characters: text.length, model_cid: cid, offer_id: offer, observation_turns: observationTurns,
      max_output_tokens: 16, resource_turns: resourceTurns, ...(mode === "--resource-lifecycle" ? { crash_rounds: resourceTurns.find(turn => turn.stage === "engine_crash").rounds } : {}), ...(mode === "--model-repair" ? { model_repair: modelRepair } : {}),
      journey: mode === "--model-repair" ? "Real reply, Stop, Get a different pinned model and reply; interrupted Get, Home restart and retained-prefix Retry"
        : mode === "--resource-lifecycle" ? "Marketplace Get, reply, Busy, Stop, idle closure and crash recovery" : "Marketplace Get to visible Assistant reply",
    }, null, 2));
    }
  }
} catch (error) {
  journeyFailed = true;
  results[stage] = "failed";
  disk.at_failure = observeDisk();
  const failure = { ...publicJourneyFailure(error, stage, subcheck), ...journeyFailurePlace(error) };
  // Why Home refused something stands in the private log only.
  recordJourneyFailure(process.env.HOME, join(data, "journey-browser.private.log"),
    { stack: [error?.stack ?? error, "Refused:", ...refused.slice(-12)].join("\n") });
  writeFileSync(join(evidence, "home-journey.json"), JSON.stringify({ results, disk, resource_turns: resourceTurns, ...(mode === "--model-repair" ? { model_repair: modelRepair } : {}), ...failure }, null, 2));
  await page?.screenshot({ path: join(evidence, "home-failure.png"), fullPage: true }).catch(() => {});
  throw new Error(`Installed Home journey failed: stage=${failure.failure_stage} code=${failure.failure}${failure.failure_check ? ` check=${failure.failure_check}` : ""}${failure.failure_assertion ? ` assert=${failure.failure_assertion} observed=${JSON.stringify(failure.observed)} expected=${JSON.stringify(failure.expected)}` : ""}${failure.engine_control_reason ? ` reason=${failure.engine_control_reason}` : ""}${failure.failure_at ? ` at=${failure.failure_at.join("<")}` : ""}`);
} finally {
  try { await closeBrowser(); }
  catch (error) {
    const log = join(data, "journey-browser.private.log");
    if (journeyFailed) {
      try { appendFileSync(log, `\nBrowser cleanup failed:\n${String(error?.stack ?? error)}`, { mode: 0o600 }); }
      catch { /* The fixed public failure still applies if private logging fails. */ }
    } else {
      recordJourneyFailure(process.env.HOME, log, error);
    }
    try {
      const path = join(evidence, "home-journey.json");
      const receipt = JSON.parse(readFileSync(path, "utf8"));
      receipt.results.process_cleanup = "failed";
      if (!journeyFailed) Object.assign(receipt, publicJourneyFailure(error, stage, subcheck), journeyFailurePlace(error));
      writeFileSync(path, JSON.stringify(receipt, null, 2));
    } catch { /* A missing receipt cannot satisfy the installed proof. */ }
    if (!journeyFailed) throw new Error("Installed Home journey failed: stage=journey code=journey_failed");
  }
}
