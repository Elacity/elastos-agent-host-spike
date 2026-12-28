import test from "node:test";
import assert from "node:assert/strict";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// What a switch or a word in System says is what Home has.
const PERSON = "person:local:one";

async function openSystem(t, { settings, answer }) {
  const server = await startSystemFixtureServer({ title: "System", hostScript: "", onApiRequest: answer });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage(), errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto(`${server.baseUrl}/fixture?settings=${settings}`);
  return { page, system: page.frameLocator("#system-frame"), errors, failures: server.requestFailures };
}

/** An answer that waits until `open()`; `asked` ends when the page has asked. */
function gate() {
  const asked = Promise.withResolvers(), opened = Promise.withResolvers();
  return { asked: asked.promise, open: opened.resolve, async pass() { asked.resolve(); await opened.promise; } };
}

test("a switch of Appearance waits until System knows how it stands", { timeout: 60_000 }, async (t) => {
  const first = gate(), saved = [];
  let record = makeAppearanceRecord({ dock_auto_hide: false, sounds: false });
  const { page, system, errors, failures } = await openSystem(t, { settings: "personalization", async answer({ request, response, url }) {
    if (url.pathname === "/api/apps/system/summary") {
      await first.pass();
      jsonResponse(response, makeSystemSummary(record));
      return true;
    }
    if (url.pathname === "/api/apps/system/appearance/preferences") {
      let body = "";
      for await (const part of request) body += part;
      saved.push(JSON.parse(body));
      record = { ...record, ...JSON.parse(body), revision: record.revision + 1 };
      jsonResponse(response, record);
      return true;
    }
    return false;
  } });
  await first.asked;
  const dock = system.locator("#dock-autohide");
  await dock.waitFor();
  // A press before Home has answered, as a person does on a slow computer.
  await dock.evaluate((node) => { node.focus(); node.click(); });
  first.open();
  await system.getByRole("radio", { name: "Dark" }).and(system.locator("[aria-checked='true']")).waitFor();
  assert.equal(await dock.isChecked(), false, "the switch says what Home has");
  assert.deepEqual(saved, []);
  await assert.doesNotReject(Promise.all([
    page.waitForResponse((answer) => answer.url().endsWith("/api/apps/system/appearance/preferences")),
    dock.evaluate((node) => node.click()),
  ]));
  assert.deepEqual(saved, [{ dock_auto_hide: true }]);
  await system.locator("#dock-autohide:enabled").waitFor({ state: "attached" });
  assert.equal(await dock.isChecked(), true);
  assert.deepEqual([errors, failures], [[], []]);
});

test("an older look at Home does not undo a contrast that was just saved", { timeout: 60_000 }, async (t) => {
  const look = gate();
  let record = makeAppearanceRecord({ background_overlay_enabled: true }), looks = 0;
  const { page, system, errors, failures } = await openSystem(t, { settings: "personalization", async answer({ request, response, url }) {
    if (url.pathname === "/api/apps/system/summary") {
      // What this look says is from before the save, and it comes after it.
      const before = { ...makeSystemSummary(record), runtime_update: { configured: true } };
      if (looks += 1, looks === 2) await look.pass();
      jsonResponse(response, before);
      return true;
    }
    if (url.pathname === "/api/apps/system/appearance/background-overlay") {
      let body = "";
      for await (const part of request) body += part;
      const { enabled, opacity } = JSON.parse(body);
      // Home gives these saves no number of their own.
      record = { ...record, background_overlay_enabled: enabled, background_overlay_opacity: opacity };
      jsonResponse(response, record);
      return true;
    }
    return false;
  } });
  const overlay = system.locator("#background-overlay");
  await system.locator("#background-overlay:enabled").waitFor({ state: "attached" });
  // Where updates are set up, System looks at Home again and again.
  await look.asked;
  await overlay.evaluate((node) => node.click());
  await system.getByText("Saved.", { exact: true }).waitFor();
  await overlay.evaluate((node) => node.blur());
  const settled = page.waitForResponse((answer) => answer.url().endsWith("/api/apps/system/summary"));
  look.open();
  await settled;
  await page.waitForTimeout(300);
  assert.equal(await overlay.isChecked(), false, "it stays as it was saved");
  assert.equal(await system.locator("#runtime-update-status").textContent(), "Update checks are unavailable on this Home.", "and the rest of the look is shown");
  assert.deepEqual([errors, failures], [[], []]);
});

test("who signed in with a wallet is still called You when the wallets cannot be read", { timeout: 60_000 }, async (t) => {
  const passkeys = [
    { proof_binding_id: "proof:passkey:one", principal_id: PERSON, role: "admin", current: false, display_name: "Mine" },
    { proof_binding_id: "proof:passkey:two", principal_id: "person:local:two", role: "admin", current: false, display_name: "Theirs" },
  ].map((passkey) => ({ ...passkey, created_at: 1_760_000_000, last_used_at: 1_760_000_000, revoked_at: null }));
  const { system, errors, failures } = await openSystem(t, { settings: "account", async answer({ response, url }) {
    if (url.pathname === "/api/apps/system/summary") {
      const summary = makeSystemSummary(makeAppearanceRecord(), { proofBindingId: "proof:signin-wallet:one" });
      summary.authority.principal_id = PERSON;
      jsonResponse(response, summary);
      return true;
    }
    if (url.pathname === "/api/auth/passkeys") { jsonResponse(response, { passkeys }); return true; }
    if (url.pathname === "/api/apps/wallet/wallet/inventory") { jsonResponse(response, {}, 503); return true; }
    return false;
  } });
  const accounts = system.locator("#account-list");
  await system.getByText("Home could not load your wallets.").waitFor();
  assert.equal(await accounts.getByText(/ · You$/).count(), 1, "one of the two accounts is this person's");
  assert.equal(await accounts.locator("[data-passkey-demote='proof:passkey:one']").count(), 0, "nobody is offered to demote themselves");
  assert.equal(await accounts.locator("[data-passkey-demote='proof:passkey:two']").count(), 1);
  assert.equal(await accounts.locator("[data-passkey-revoke='proof:passkey:one']").first().getAttribute("data-own-account"), "true");
  assert.deepEqual([errors, failures], [[], []]);
});
