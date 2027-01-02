import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { spoken } from "./words.mjs";

const source = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
function functions(first, next) {
  const start = source.indexOf(first);
  const end = source.indexOf(next, start + first.length);
  assert.ok(start >= 0 && end > start);
  return source.slice(start, end);
}

test("a superseded wallet change cannot settle a newer account refresh", async () => {
  const reads = [], requests = [];
  const ceremony = Promise.withResolvers();
  const { promise: firstRead, resolve: readStarted } = Promise.withResolvers();
  const events = [];
  const button = {
    busy: false,
    disabled: false,
    setAttribute() { this.busy = true; },
    removeAttribute() { this.busy = false; },
  };
  const system = runInNewContext(
    functions("async function changeWalletSignin(", "function walletSigninNoticeNode(") +
    functions("function refreshAccountList(", "function renderAccounts(") +
    "\n({ changeWalletSignin, refreshAccountList })",
    {
      walletSigninListVersion: 0,
      requestedAccountRefresh: Promise.resolve(),
      walletAddButton: button,
      walletAddPhase: null,
      walletSigninEntries: () => [],
      setWalletSigninNotice() {},
      apiHomeToken: "", homeParentOrigin: "", window: {},
      requestWalletSigninChange: request => { requests.push(request.action); return ceremony.promise; },
      accountListNode: {},
      hasShellAccess: () => true,
      shellHeaders: () => ({}),
      fetchJson: () => new Promise(resolve => { reads.push(resolve); readStarted(); }),
      fetch: () => assert.fail("the stand-in reads the wallets itself"),
      readText: () => "",
      readWalletInventory: async () => ({ principal_id: "" }),
      walletSigninMethods: { principal_id: "" },
      signedInAccountId: "",
      waitForAccountListRelease: async () => {},
      renderAccounts: () => events.push("render"),
      document: { querySelector: () => button, dispatchEvent: event => events.push([event.type, event.detail.requestId, event.detail.generation]) },
      CustomEvent: class { constructor(type, { detail }) { this.type = type; this.detail = detail; } },
    },
  );
  const change = system.changeWalletSignin("add");
  assert.equal(button.disabled, false, "Add stays enabled so Home can refocus the ceremony");
  assert.equal(button.busy, true);
  const refocus = system.changeWalletSignin("add");
  assert.deepEqual(requests, ["add", "add"], "the second Add reaches Home");
  ceremony.resolve({ status: "cancelled" });
  await refocus;
  await firstRead;
  assert.equal(reads.length, 1);
  assert.equal(button.busy, true);
  await system.changeWalletSignin("add");
  assert.equal(reads.length, 1, "only the original Add refreshes the list");
  assert.deepEqual(requests, ["add", "add"], "no new ceremony starts during the final refresh");
  const latest = system.refreshAccountList("new-refresh");
  await Promise.resolve();
  assert.equal(reads.length, 2);
  reads[0]({ passkeys: [] });
  await change;
  assert.equal(button.busy, false);
  assert.deepEqual(events, [], "the newer refresh is still waiting for its data");
  reads[1]({ passkeys: [] });
  await latest;
  assert.deepEqual(events, ["render", ["elastos-system-accounts-settled", "new-refresh", 2]]);
});

for (const scenario of ["retry", "retry limit", "shell access lost"]) {
  test(`a background refresh overtakes a named System refresh: ${scenario}`, async () => {
    const reads = [], events = [];
    let access = true;
    const refresh = runInNewContext(
      functions("function refreshAccountList(", "async function loadAccountList(") + "\nrefreshAccountList",
      {
        accountListNode: {},
        hasShellAccess: () => access,
        requestedAccountRefresh: Promise.resolve(),
        walletSigninListVersion: 0,
        loadAccountList: generation => new Promise(resolve => reads.push({ generation, resolve })),
        document: { dispatchEvent: event => events.push(event.detail) },
        CustomEvent,
      },
    );
    const named = refresh("named");
    await new Promise(resolve => setImmediate(resolve));
    async function overtake(index) {
      const background = refresh();
      reads[index + 1].resolve();
      await background;
      reads[index].resolve();
      await new Promise(resolve => setImmediate(resolve));
    }
    // Start the background refresh while access is still valid, then revoke it
    // before the superseded named read completes.
    const background = refresh();
    reads[1].resolve();
    await background;
    if (scenario === "shell access lost") access = false;
    reads[0].resolve();
    await new Promise(resolve => setImmediate(resolve));

    assert.equal(reads.length, scenario === "shell access lost" ? 2 : 3);
    if (scenario === "retry") reads[2].resolve();
    if (scenario === "retry limit") {
      await overtake(2);
      assert.equal(reads.length, 4, "a second overtake must not start another retry");
    }
    await named;
    assert.deepEqual(events.filter(event => event.requestId === "named").map(event => event.generation),
      scenario === "retry" ? [3] : []);
  });
}

for (const recovery of ["capture loss", "silent capture loss", "detachment after capture failure", "release after capture failure"]) {
  test(`the account list resumes after ${recovery}`, async () => {
    const accountControls = new EventTarget();
    const document = new EventTarget();
    const window = new EventTarget();
    const control = new EventTarget();
    const tasks = [];
    const observers = new Set();
    const root = {};
    Object.assign(control, {
      isConnected: true,
      closest: selector => selector === "#account-list" ? root : control,
      setPointerCapture() {
        if (!recovery.endsWith("capture loss")) throw new Error("Pointer is no longer active");
      },
    });
    const press = new Event("pointerdown");
    Object.defineProperties(press, { target: { value: control }, pointerId: { value: 7 } });
    let captured = true;
    control.hasPointerCapture = () => captured;
    const wait = runInNewContext(
      functions("function configureAccountListPresses(", "function configureRecoveryAccess(") +
      "\nconfigureAccountListPresses(); waitForAccountListRelease",
      {
        accountListNode: { parentElement: accountControls },
        waitForAccountListRelease: null,
        document, window,
        setTimeout: fn => tasks.push(fn),
        MutationObserver: class {
          constructor(callback) { this.callback = callback; }
          observe() { observers.add(this.callback); }
          disconnect() { observers.delete(this.callback); }
        },
      },
    );
    accountControls.dispatchEvent(press);
    let released = false;
    wait().then(() => { released = true; });
    await Promise.resolve();
    assert.equal(released, false, "the active press holds the redraw");

    if (recovery === "detachment after capture failure") {
      control.isConnected = false;
      for (const callback of observers) callback();
    } else if (recovery === "silent capture loss") {
      captured = false;
      wait(); // No observer callback or release event wakes the pending redraw.
    } else {
      captured = false;
      const event = new Event(recovery === "capture loss" ? "lostpointercapture" : "pointercancel");
      Object.defineProperty(event, "pointerId", { value: 7 });
      // A release delivered to the control need not reach document listeners.
      control.dispatchEvent(event);
    }
    while (tasks.length) tasks.shift()();
    await Promise.resolve();
    assert.equal(released, true, "the pending redraw resumes");
    assert.equal(observers.size, 0);
  });
}
