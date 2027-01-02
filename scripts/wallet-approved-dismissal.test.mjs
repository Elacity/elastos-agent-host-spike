import test from "node:test";
import assert from "node:assert/strict";
import { createWalletRequests } from "../capsules/wallet/browser/wallet-requests.js";
import { activityTitle, activitySubtitle, activityIcon, pendingRequests } from "../capsules/wallet/browser/wallet-activity.js";

class Element {
  children = []; dataset = {}; hidden = false; textContent = "";
  classList = { toggle() {} };
  constructor(tagName) { this.tagName = tagName; }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  closest(selector) {
    return selector === "[data-wallet-request-reject]" && this.dataset.walletRequestReject ? this : null;
  }
}
const descendants = node => [node, ...node.children.flatMap(descendants)];

test("Wallet dismisses earlier-session connector sends without another approval", async t => {
  const previous = globalThis.document;
  globalThis.document = { createElement: tag => new Element(tag) };
  t.after(() => { globalThis.document = previous; });
  for (const connector of ["wallet-walletconnect"]) {
    const now = Math.floor(Date.now() / 1000);
    const expires = now - 13 * 3600;
    let request = { request_id: "approval:abandoned", status: "approved", intent: "transaction_intent",
      connector_id: connector, capsule_id: "browser", address: `0x${"12".repeat(20)}`,
      approved_at: expires - 290, created_at: expires - 300, expires_at: expires, reason: "Send transaction" };
    const root = new Element("section"), panel = new Element("section"), calls = [], messages = [];
    let refuse = true;
    const requests = createWalletRequests({ requestsNode: root, requestsPanelNode: panel,
      shellHeaders: headers => ({ ...headers, "x-elastos-home-token": "fixture-current-session-wallet-token" }),
      fetchJson: async (path, input) => {
        calls.push({ path, input });
        if (refuse) throw new Error("Runtime refused dismissal");
        request = { ...request, status: "rejected" };
        return { receipt_status: "dismissed" };
      },
      notifyHomeSummaryChanged() {},
      openApprovalMethod() { assert.fail("dismissal opens no signer"); },
      requestPasskeyStepUp() { assert.fail("dismissal grants no new approval"); },
      showStatus: message => messages.push(message),
      refreshWalletState: async () => requests.renderRequests(requests.pendingWalletRequests([request])),
    });
    assert.deepEqual(requests.pendingWalletRequests([request]), [request], "an approved send remains actionable after its TTL");
    for (const other of [
      { ...request, status: "completed" }, { ...request, status: "rejected" },
      { ...request, intent: "browser_personal_sign" }, { ...request, connector_id: null },
    ]) assert.deepEqual(requests.pendingWalletRequests([other]), []);
    requests.renderRequests(requests.pendingWalletRequests([request]));
    const buttons = descendants(root).filter(node => node.tagName === "button");
    assert.deepEqual(buttons.map(button => button.textContent), ["Dismiss"], "approved sends offer dismissal without another send");
    assert(descendants(root).some(node => node.textContent.includes("does not cancel")));
    await requests.onRequestClick({ target: buttons[0] });
    assert.equal(root.children.length, 1, "a refused dismissal keeps its recovery card");
    assert.equal(buttons[0].disabled, false);
    refuse = false;
    await requests.onRequestClick({ target: buttons[0] });
    assert.equal(calls.length, 2);
    assert.equal(calls[1].path, "/api/apps/wallet/wallet/approvals/approval%3Aabandoned/reject");
    assert.equal(calls[1].input.method, "POST");
    assert.equal(calls[1].input.headers["x-elastos-home-token"], "fixture-current-session-wallet-token",
      "dismissal uses the current Wallet launch, including for an earlier-session send");
    assert.equal(root.children.length, 1, "the acknowledgement keeps the request identity after refresh");
    assert.equal(panel.hidden, false);
    assert.equal(requests.pendingWalletRequests([request]).length, 0, "the acknowledgement is outside the waiting count");
    assert.equal(descendants(root).filter(node => node.tagName === "button").length, 0);
    assert(!descendants(root).some(node => node.className === "wallet-request-time"));
    assert(descendants(root).some(node => node.textContent.startsWith("Request dismissed.")));
    assert.match(activityTitle(request), /Dismissed transaction request/);
    assert.equal(requests.requestsWithDecisions([])[0].status, "rejected");
    assert.equal(requests.requestsWithDecisions([{ ...request, status:"approved" }])[0].status, "rejected", "an old read cannot reopen the known decision");
    const positive = { ...request, status:"completed", transaction_hash:`0x${"a".repeat(64)}` };
    assert.deepEqual(requests.requestsWithDecisions([positive]), [positive], "a later recorded result keeps its canonical facts");
  }
});

test("only WalletConnect unfinished approved sends enter the request list and badge", () => {
  const approved = { status: "approved", intent: "transaction_intent", approved_at: 10 };
  for (const connector_id of ["wallet-metamask", "wallet-unisat", "wallet-walletconnect"]) {
    const request = { ...approved, connector_id };
    assert.equal(pendingRequests([request]).length, connector_id === "wallet-walletconnect" ? 1 : 0);
    assert.equal(pendingRequests([{ ...request, status: "pending" }]).length, 1);
  }
});

test("Activity distinguishes pending rejection, approved dismissal and a late wallet send", () => {
  const request = { status: "rejected", intent: "transaction_intent", connector_id: "wallet-walletconnect", capsule_id: "browser" };
  assert.match(activityTitle(request), /Rejected/);
  assert.match(activityTitle({ ...request, approved_at: 10 }), /Dismissed transaction request/);
  const late = { ...request, approved_at: 10, transaction_hash: `0x${"a".repeat(64)}` };
  assert.match(activityTitle(late), /Dismissed, but your wallet reported it as sent/);
  assert.equal(activityIcon(late), "✓");
  assert.equal(activityIcon({ ...request, approved_at: 10 }), "!", "the wallet had it, so nobody knows how it ended");
  assert.equal(activityIcon({ ...request, intent: "browser_personal_sign", approved_at: 10 }), "·");
  assert(activitySubtitle(late).includes(late.transaction_hash));
});

// The server may approve a pending card before its Reject click arrives.
for (const dismissed of [false, true]) test(`Wallet uses the current rejection result (dismissed=${dismissed})`, async () => {
  const messages = [];
  const requests = createWalletRequests({
    fetchJson: async () => ({ receipt_status: dismissed ? "dismissed" : null,
      note: "Fixture provider summary unavailable" }),
    shellHeaders: headers => headers,
    showStatus: message => messages.push(message),
    notifyHomeSummaryChanged() {}, refreshWalletState: async () => {},
  });
  const button = new Element("button");
  button.dataset.walletRequestReject = "approval:stale";
  await requests.onRequestClick({ target: button });
  assert.equal(messages.at(-1), dismissed
    ? "Request dismissed. This does not cancel the transaction in your wallet. Check your wallet before making a new request."
    : "Request rejected.");
});

test("n3_reject_dismiss_acknowledgement: successful decision survives a failed refresh", async t => {
  const previous = globalThis.document;
  globalThis.document = { createElement: tag => new Element(tag) };
  t.after(() => { globalThis.document = previous; });
  const root = new Element("section");
  const request = { request_id:"request:refresh-failed", status:"pending", intent:"browser_personal_sign", capsule_id:"notes",
    reason:"Sign into Notes", address:"0xabc", expires_at:Math.floor(Date.now()/1000)+600 };
  const view = createWalletRequests({ requestsNode:root, fetchJson:async () => ({}), shellHeaders:headers => headers,
    notifyHomeSummaryChanged() {}, showStatus() {}, refreshWalletState:async () => { throw new Error("refresh unavailable"); } });
  view.renderRequests([request]);
  await view.onRequestClick({ target:descendants(root).find(node => node.dataset.walletRequestReject) });
  assert(descendants(root).some(node => node.textContent === "Request rejected."));
  assert(descendants(root).some(node => node.textContent === "Sign into Notes"));
  assert.equal(descendants(root).filter(node => node.tagName === "button").length, 0);
  assert(!descendants(root).some(node => node.className === "wallet-request-time"));
  assert.equal(view.pendingWalletRequests([request]).length, 0, "an older in-flight summary cannot count the acknowledged ID again");
});

test("n3_reject_dismiss_acknowledgement: consecutive decisions survive a stale read", async t => {
  const previous = globalThis.document;
  globalThis.document = { createElement: tag => new Element(tag) };
  t.after(() => { globalThis.document = previous; });
  const stale = ["first", "second"].map(request_id => ({ request_id, status:"pending", intent:"browser_personal_sign", connector_id:"wallet-metamask", reason:"Sign a message" }));
  const root = new Element("section");
  const requests = createWalletRequests({ requestsNode:root, shellHeaders:headers => headers,
    fetchJson:async () => ({}), notifyHomeSummaryChanged() {}, showStatus() {},
    refreshWalletState:async () => { throw new Error("read failed"); } });
  requests.renderRequests(stale);
  for (const id of ["first", "second"]) {
    const button = descendants(root).find(node => node.dataset.walletRequestReject === id);
    assert(button, `request ${id} can be rejected`);
    await requests.onRequestClick({ target:button });
  }
  assert.deepEqual(requests.requestsWithDecisions(stale).map(r => r.status), ["rejected", "rejected"]);
  assert(requests.requestsWithDecisions(stale).every(r => Date.now() / 1000 - r.rejected_at < 60), "Activity knows when it was answered before the next read");
  assert.equal(requests.pendingWalletRequests(stale).length, 0, "neither known decision reopens in the count");
});

// Home's clock was put back, or two answers fell in one second. The refresh fails, so only this page knows the last answer.
for (const [answer, attribute, field] of [["no", "walletRequestReject", "rejected_at"], ["yes", "walletRequestManagedApprove", "completed_at"]]) {
  for (const ahead of [0, 20]) test(`the last answer stands first before the next read (${answer}, ${ahead} s ahead)`, async t => {
    const { recentFirst } = await import("../capsules/wallet/browser/wallet-activity.js");
    const previous = globalThis.document, clock = Date.now;
    globalThis.document = { createElement: tag => new Element(tag) };
    t.after(() => { globalThis.document = previous; Date.now = clock; });
    const now = Math.floor(clock() / 1000);
    Date.now = () => now * 1000;
    const waits = id => ({ request_id: id, status: "pending", intent: "browser_personal_sign", created_at: now - 60, expires_at: now + 600 });
    const list = [waits("one"), waits("two"), { ...waits("before"), status: "completed", completed_at: now + ahead }];
    const requests = createWalletRequests({ requestsNode: new Element("section"), shellHeaders: headers => headers, fetchJson: async () => ({}),
      requestPasskeyStepUp: async () => "token", notifyHomeSummaryChanged() {}, showStatus() {},
      refreshWalletState: async () => { throw new Error("read failed"); } });
    requests.renderRequests(requests.pendingWalletRequests(list));
    for (const id of ["two", "one"]) {
      const button = { dataset: { [attribute]: id } };
      button.closest = selector => selector === `[data-${attribute.replace(/[A-Z]/g, letter => `-${letter.toLowerCase()}`)}]` ? button : null;
      await requests.onRequestClick({ target: button });
    }
    const shown = recentFirst(requests.requestsWithDecisions(list));
    assert.deepEqual(shown.map(request => request.request_id), ["one", "two", "before"]);
    assert.deepEqual(shown.map(request => request[field] || request.completed_at), [now + ahead + 2, now + ahead + 1, now + ahead]);
  });
}

test("Wallet activity keeps the wallet refusal separate from prior owner approval",()=>{
 for(const intent of ["browser_personal_sign","transaction_intent"]){
  const request={capsule_id:"browser",status:"rejected",approved_at:1800000000,wallet_outcome:"declined",intent,connector_id:"wallet-walletconnect"};
  assert.match(activityTitle(request),/Wallet declined/);assert.doesNotMatch(activityTitle(request),/Dismissed/);assert.equal(activityIcon(request),"×");assert.equal(pendingRequests([request]).length,0);
 }
});

test("of two requests in one second Activity shows the later one first", async () => {
  const { recentFirst } = await import("../capsules/wallet/browser/wallet-activity.js");
  const request = (request_id, completed_at) => ({ request_id, status: "completed", intent: "sign_message", completed_at });
  const came = [request("a", 10), request("z", 20), request("b", 20)];
  assert.deepEqual(recentFirst(came).map((one) => one.request_id), ["b", "z", "a"]);
});

test("of two requests that waited together the one answered last stands first, after a yes and after a no", async () => {
  const { recentFirst, activitySubtitle } = await import("../capsules/wallet/browser/wallet-activity.js");
  const yes = (at) => ({ request_id: "yes", status: "completed", intent: "sign_message", created_at: 10, completed_at: at });
  const no = (at) => ({ request_id: "no", status: "rejected", intent: "sign_message", created_at: 11, rejected_at: at });
  assert.deepEqual(recentFirst([yes(20), no(30)]).map((one) => one.request_id), ["no", "yes"]);
  assert.deepEqual(recentFirst([yes(30), no(20)]).map((one) => one.request_id), ["yes", "no"]);
  // Another Home version wrote the answer down by a clock that was put back.
  assert.deepEqual(recentFirst([yes(10), { ...no(8) }]).map((one) => one.request_id), ["no", "yes"]);
  // Its second can be a little ahead of a clock that was put back.
  const ahead = Math.floor(Date.now() / 1000) + 20;
  assert.match(activitySubtitle({ ...no(ahead), address: "" }), /just now/);
  const { requestTiming } = await import("../capsules/wallet/browser/wallet-format.js");
  assert.match(requestTiming({ status: "rejected", created_at: ahead }), /just now/);
});
