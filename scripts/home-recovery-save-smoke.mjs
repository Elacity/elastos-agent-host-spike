import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import nodeTest from "node:test";
import { spoken } from "./words.mjs";

const test = (name, run) => nodeTest(name, { timeout: 2000 }, run);

const read = (file) => spoken(readFileSync(new URL(`../${file}`, import.meta.url), "utf8"));
const system = read("capsules/home/browser/settings/system.js");
function fn(source, name) {
  const start = source.search(new RegExp(`(?:async )?function ${name}\\(`));
  assert(start >= 0, name);
  return source.slice(start, source.indexOf("\n}", start) + 2);
}
const tick = () => new Promise(setImmediate);

function systemFixture(nonce = "document-one", download = async () => true) {
  const listeners = new Map();
  const messages = [];
  // What the page forgets when it goes away: the passphrase in a field, the kit and the key.
  const field = { value: "typed" };
  const kept = new Set(["kit", "key"]);
  let initialized;
  let exports = 0;
  let focused = 0;
  let activeTab = "account";
  let importFocused = 0;
  const parent = { postMessage: (data, origin) => messages.push({ data, origin }) };
  const context = vm.createContext({
    frameHomeToken: "fixture", apiHomeToken: "fixture",
    recoveryDocumentNonce: nonce,
    initialRecoveryState: new Promise((resolve) => { initialized = resolve; }),
    window: { parent, top: {}, addEventListener: (name, callback) => listeners.set(name, callback) },
    activateSettingsTab: (tab) => { activeTab = tab; },
    recoveryDownloadButton: { focus: () => { focused += 1; } },
    recoveryImportInput: { focus: () => { importFocused += 1; } },
    onRecoveryDownload: async () => { exports += 1; return download(); },
    showRecoveryNote() {},
    clearRecoveryPending: () => kept.delete("kit"),
    loadIdentityKey: { forget: () => kept.delete("key") },
    document: { querySelectorAll: (all) => all === "input[type=password], input[type=file]" ? [field] : [] },
  });
  vm.runInContext(system.slice(system.indexOf('const SETTINGS_SEARCH_KEYWORDS'), system.indexOf('const requestedSettingsTab'))
    + ["readText", "normalizedRequestedSettingsTab", "hasExactKeys", "configureHomeRecoverySave"].map(name => fn(system, name)).join('\n'), context);
  context.configureHomeRecoverySave();
  return { context, initialized, messages, left: () => [field.value, ...kept], exports: () => exports, focused: () => focused,
    activeTab: () => activeTab, importFocused: () => importFocused,
    hide: () => listeners.get("pagehide")(),
    send: (data, overrides = {}) => listeners.get("message")({ source: parent, origin: "null", data, ...overrides }),
  };
}
const request = { type: "elastos.system.window.request/v1", homeToken: "fixture", requestId: "fresh-request", documentNonce: "document-one", sequence: 1, action: "save", query: {} };
for (const cancelled of [false, true]) {
  test(`System accepts explicit sequential Save requests; unloaded=${cancelled}`, async () => {
    const f = systemFixture();
    await f.send(request, { source: {} });
    await f.send(request, { origin: "https://wrong.example" });
    await f.send({ ...request, homeToken: "wrong" });
    await f.send({ ...request, documentNonce: "stale-document" });
    await f.send({ ...request, requestId: "" });
    await f.send({ ...request, extra: true });
    assert.equal(f.exports(), 0);
    const pending = f.send(request);
    await f.send(request);
    assert.equal(f.exports(), 0, "ready handlers still await verified initial state");
    if (cancelled) f.hide();
    assert.deepEqual(f.left(), cancelled ? [""] : ["typed", "kit", "key"], "whoever opens the computer later finds nothing of it");
    f.initialized();
    await pending;
    assert.equal(f.exports(), cancelled ? 0 : 1);
    assert.equal(f.focused(), cancelled ? 0 : 1);
    assert.equal(f.context.settingsTypedLast, cancelled ? undefined : false, "a waiting search does not take the person away from it");
    await f.send({ ...request, requestId: "second-request", sequence: 2 });
    assert.equal(f.exports(), cancelled ? 0 : 2, "each explicit request may save in the current document");
    await f.send(request);
    await f.send({ ...request, requestId: "second-request", sequence: 2 });
    assert.equal(f.exports(), cancelled ? 0 : 2, "completed request replay never repeats an export");
  });
}
test("System rejects a concurrent Save and permits a later explicit request after cancellation", async () => {
  let complete;
  const f = systemFixture("document-one", () => new Promise((resolve) => { complete = resolve; }));
  f.initialized();
  const first = f.send(request);
  await tick();
  await f.send(request);
  await f.send({ ...request, requestId: "overlapping-request", sequence: 2 });
  assert.equal(f.exports(), 1, "one passkey decision at a time");
  assert.equal(f.messages.at(-1).data.requestId, 'overlapping-request');
  assert.equal(f.messages.at(-1).data.ok, false, 'busy rejection settles the exact fresh caller');
  complete(false);
  await first;
  assert.equal(f.messages.at(-1).data.ok, false);
  const second = f.send({ ...request, requestId: "later-request", sequence: 3 });
  await tick();
  assert.equal(f.exports(), 2, "cancellation does not consume this document permanently");
  complete(true);
  await second;
  assert.equal(f.messages.at(-1).data.requestId, "later-request");
});
test("restored System rejects an old-document Save", async () => {
  const restored = systemFixture("document-two");
  restored.initialized();
  await restored.send(request);
  await tick();
  assert.equal(restored.exports(), 0, "reload rejects queued old-document Save; URL and restore alone never export");
});

for (const [query, valid] of [
  [{ settings: 'about' }, true],
  [{ settings: 'security', recovery: 'import' }, true],
  [{ settings: 'unknown' }, false],
  [{ settings: ' security ' }, false],
  [{ settings: 'about', recovery: 'import' }, false],
  [{ settings: 'security', recovery: 'export' }, false],
  [{ settings: 'security', extra: 'value' }, false],
  [{ settings: 'security', home_token: 'replacement' }, false],
]) {
  test(`System validates explicit navigation ${JSON.stringify(query)}`, async () => {
    const f = systemFixture();
    f.initialized();
    await f.send({ ...request, action: 'navigate', query });
    assert.equal(f.messages.at(-1).data.ok, valid);
    assert.equal(f.activeTab(), valid ? query.settings : 'account');
    assert.equal(f.importFocused(), valid && query.recovery === 'import' ? 1 : 0);
    assert.equal(f.exports(), 0, 'navigation never exports a kit');
  });
}

test("System readiness answers a fresh challenge only after initial verified state", async () => {
  const f = systemFixture();
  const probe = { type: 'elastos.system.window-ready.request/v1', homeToken: 'fixture', requestId: 'challenge' };
  await f.send(probe, { source: {} });
  await f.send(probe, { origin: 'https://wrong.example' });
  const pending = f.send(probe);
  await tick();
  assert.equal(f.messages.length, 0);
  f.initialized();
  await pending;
  assert.equal(f.messages[0].data.requestId, 'challenge');
  assert.equal(f.messages[0].data.documentNonce, 'document-one');
  assert.equal(f.exports(), 0);
});

for (const query of [[], null, '', 1]) {
  test(`System rejects malformed Save query ${JSON.stringify(query)}`, async () => {
    const f = systemFixture();
    f.initialized();
    await f.send({ ...request, query });
    assert.equal(f.exports(), 0);
    assert.equal(f.messages.at(-1).data.ok, false);
  });
}
const boot = fn(system, "boot");
assert(boot.indexOf("configureHomeRecoverySave()") < boot.indexOf("homeClipboard.start()"));
assert.equal((system.match(/type: "home:app-ready"/g) || []).length, 1, "parent readiness uses the existing Clipboard contract once");
