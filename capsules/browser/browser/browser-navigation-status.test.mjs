import assert from "node:assert/strict";
import { navigateBrowserAddress } from "./browser-address-navigation.js";
import { friendlyOpenError } from "./browser-status.js";
import test from "node:test";
import { createBrowserLocationController } from "./browser-location.js";
import { normalizeUrl } from "./browser-runtime-api.js";

function harness() {
  const pending = [], statusNode = { dataset: {}, firstChild: null };
  const addressInput = { value: "https://example.test/", blur() {} };
  const location = createBrowserLocationController({ addressInput, updateNavState() {} });
  const context = {
    browserInternetAllowed: true, browserInternetInterrupted: false,
    normalizeUrl: value => value, currentBrowserUrl: () => "https://example.test/",
    sameBrowserStreamTarget: () => true, ...location,
    currentPage: { page_id: "page:one" }, selectedBrowserEngineId: "engine:one",
    currentBrowserEngineId: "engine:one", selectedRemoteExitId: "exit:one", currentRemoteExitId: "exit:one",
    isBrowserErrorUrl: () => false, addressInput, setLoading() {},
    visibleAddressForUrl: value => value, statusNode, statusTimer: 0, window: { clearTimeout() {} },
    showStatus(message) { statusNode.firstChild = { textContent: message }; statusNode.dataset.visible = "true"; },
    sendBrowserInput: () => new Promise((resolve, reject) => pending.push({ resolve, reject })),
    startPageStatusPolling() {}, friendlyOpenError: error => error.message,
    requestRuntimeOpen: () => { throw new Error("Existing page must be retained"); },
  };
  return { pending, statusNode, state: context, navigate: url => navigateBrowserAddress(context, url),
    message: text => context.showStatus(text) };
}

test("accepted navigation clears its progress while retaining the same page", async () => {
  const h = harness(), action = h.navigate("https://example.test/next");
  assert.equal(h.statusNode.dataset.visible, "true");
  h.pending[0].resolve({ accepted: true }); await action;
  assert.equal(h.statusNode.dataset.visible, "false");
});
test("an earlier navigation cannot clear a later navigation or failure message", async () => {
  const h = harness(), first = h.navigate("https://example.test/one"), second = h.navigate("https://example.test/two");
  const later = h.statusNode.firstChild;
  h.pending[0].resolve({ accepted: true }); await first;
  assert.equal(h.statusNode.firstChild, later); assert.equal(h.statusNode.dataset.visible, "true");
  h.message("Connection interrupted"); h.pending[1].resolve({ accepted: true }); await second;
  assert.equal(h.statusNode.firstChild.textContent, "Connection interrupted");
  assert.equal(h.statusNode.dataset.visible, "true");
});
test("a refused address survives status for the old page until navigation changes it", async t => {
  const previous = globalThis.document;
  globalThis.document = { activeElement: null };
  t.after(() => {
    if (previous === undefined) delete globalThis.document;
    else globalThis.document = previous;
  });
  const h = harness();
  const poll = () => h.state.syncBrowserLocation("https://example.test/", "Original", "replace");
  Object.assign(h.state, { normalizeUrl, startPageStatusPolling: poll });
  const submitted = "  EXAMPLE.test/A  ";
  const action = h.navigate(submitted);
  h.pending[0].reject(new Error("timed out waiting for browser CDP response Page.navigate"));
  await assert.rejects(action, /timed out/);
  poll();
  assert.equal(h.state.addressInput.value, submitted);
  assert.equal(h.state.getCurrentUrl(), "https://example.test/");
  assert.equal(h.state.isAddressEditing(), false, "status updates can continue");
  h.state.syncBrowserLocation("https://example.test/next", "Next", "push");
  assert.equal(h.state.addressInput.value, "https://example.test/next");
});

test("page status keeps an unsent correction until Escape or a different page", async t => {
  const previous = globalThis.document;
  globalThis.document = { activeElement: null };
  t.after(() => {
    if (previous === undefined) delete globalThis.document;
    else globalThis.document = previous;
  });
  const { state, navigate, pending } = harness();
  const action = navigate("https://example.test/wrong");
  pending[0].reject(new Error("refused"));
  await assert.rejects(action, /refused/);
  const edit = () => {
    state.addressInput.value = "example.test/correction";
    state.markAddressDraftEdited();
  };
  const refresh = url => state.syncBrowserLocation(url, "Updated", "replace", { forceAddress: true });
  edit();
  refresh("https://example.test/");
  assert.equal(document.title, "Updated - ElastOS Browser");
  assert.equal(state.addressInput.value, "example.test/correction");
  state.resetAddressToCurrent();
  assert.equal(state.addressInput.value, "https://example.test/");
  edit();
  refresh("https://example.test/other");
  assert.equal(state.addressInput.value, "https://example.test/other");
});

test("failed navigation retains its actionable error", async () => {
  const h = harness(), action = h.navigate("https://example.test/next");
  h.pending[0].reject(new Error("Exit permission expired"));
  await assert.rejects(action, /Exit permission expired/);
  assert.equal(h.statusNode.firstChild.textContent, "Exit permission expired");
  assert.equal(h.statusNode.dataset.visible, "true");
});

test("a stopped connection opens the next address through Runtime once", async () => {
  const h = harness(), opens = [];
  h.state.browserInternetInterrupted = true;
  h.state.requestRuntimeOpen = async url => opens.push(url);
  await h.navigate("https://example.test/allowed-again");
  assert.deepEqual(opens, ["https://example.test/allowed-again"]);
  assert.equal(h.pending.length, 0);
});

test("an address that does not open leaves the window and its page as they are", async () => {
  // What Browser's machine answered for a name that does not exist, first without and then with https.
  for (const [asked, why] of [
    ["http://nothing-here.example/", "engine_process_unavailable: browser CDP navigation failed: net::ERR_EMPTY_RESPONSE"],
    ["https://nothing-here.example/", "engine_process_unavailable: browser initial navigation still reported net::ERR_CONNECTION_CLOSED after Runtime route repair"],
    // And for a website that never answers.
    ["http://no-answer.example/", "engine_process_unavailable: browser command navigation still reported timed out waiting for browser CDP response Page.navigate after Runtime route repair"],
  ]) {
    const h = harness();
    Object.assign(h.state, { friendlyOpenError, sameBrowserStreamTarget: () => false });
    const first = h.navigate(asked);
    h.pending[0].reject(new Error(why));
    await assert.rejects(first, { message: why });
    assert.equal(h.statusNode.firstChild.textContent, "This website did not open. Check the address, or try again.");
    assert.equal(h.state.addressInput.value, asked, "what was typed can be corrected");
    // A late answer says nothing about the address that was asked for after it.
    const slow = h.navigate(asked), next = h.navigate("https://example.test/next");
    h.pending[1].reject(new Error(why));
    await assert.rejects(slow, { message: why });
    assert.equal(h.statusNode.firstChild.textContent, "Opening https://example.test/next...");
    h.pending[2].resolve({ accepted: true });
    await next;
  }
});

test("a machine without its connection still starts anew for another website", async () => {
  const h = harness(), opens = [];
  Object.assign(h.state, { sameBrowserStreamTarget: () => false, requestRuntimeOpen: async (url) => opens.push(url) });
  for (const why of ["net::ERR_PROXY_CONNECTION_FAILED", "net::ERR_INTERNET_DISCONNECTED", "net::ERR_NETWORK_CHANGED", "timed out", "timed out waiting for browser CDP response Runtime.evaluate"]) {
    const asked = h.navigate("https://other.test/");
    h.pending.pop().reject(new Error(why));
    await asked;
  }
  assert.equal(opens.length, 5);
});
