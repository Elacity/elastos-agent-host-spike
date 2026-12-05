// Shipped Inbox UI behavior for provider method grants:
// pending runtime_policy and user-approval cards can be approved or denied,
// user-approval cards require bound passkey step-up, and active grants can be
// revoked from both window and rail views without inflating pending counts.
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";

const HOME_ORIGIN = "http://localhost:61180";
const HOME_TOKEN = "inbox-grant-test-token";

class FakeClassList {
  constructor(owner) {
    this.owner = owner;
  }

  add(name) {
    this.toggle(name, true);
  }

  remove(name) {
    this.toggle(name, false);
  }

  toggle(name, enabled) {
    const names = new Set(String(this.owner.className || "").split(/\s+/).filter(Boolean));
    if (enabled === undefined) {
      if (names.has(name)) names.delete(name);
      else names.add(name);
    } else if (enabled) {
      names.add(name);
    } else {
      names.delete(name);
    }
    this.owner.className = [...names].join(" ");
  }
}

class FakeElement {
  constructor(tagName) {
    this.tagName = String(tagName).toUpperCase();
    this.children = [];
    this.className = "";
    this.classList = new FakeClassList(this);
    this.dataset = {};
    this.hidden = false;
    this.open = false;
    this.textContent = "";
    this.attributes = new Map();
    this.listeners = new Map();
    this.disabled = false;
    this.type = "";
  }

  append(...children) {
    this.children.push(...children);
  }

  appendChild(child) {
    this.children.push(child);
    return child;
  }

  replaceChildren(...children) {
    this.children = [...children];
  }

  addEventListener(type, callback) {
    const list = this.listeners.get(type) || [];
    list.push(callback);
    this.listeners.set(type, list);
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  getAttribute(name) {
    return this.attributes.get(name) || null;
  }

  querySelectorAll(selector) {
    const nodes = descendants(this).slice(1);
    if (selector === "button") {
      return nodes.filter((node) => node.tagName === "BUTTON");
    }
    if (selector === ".entry-row") {
      return nodes.filter((node) => String(node.className || "").split(/\s+/).includes("entry-row"));
    }
    return [];
  }

  click() {
    for (const listener of this.listeners.get("click") || []) {
      listener();
    }
  }

  focus() {}

  scrollIntoView() {}
}

function descendants(node) {
  return [node, ...(node.children || []).flatMap(descendants)];
}

function jsonResponse(payload) {
  return {
    ok: true,
    status: 200,
    async json() {
      return structuredClone(payload);
    },
    async text() {
      return JSON.stringify(payload);
    },
  };
}

async function settle() {
  for (let i = 0; i < 10; i += 1) {
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

function loadShippedInboxScript() {
  const html = fs.readFileSync(new URL("./index.html", import.meta.url), "utf8");
  assert.match(
    html,
    /<script src="\.\/inbox\.js(?:\?[^"\s]*)?"><\/script>/,
    "index.html must load ./inbox.js",
  );
  return fs.readFileSync(new URL("./inbox.js", import.meta.url), "utf8");
}

function pendingGrantCard({
  requestId,
  method,
  operation,
  action,
  approval,
  reason,
}) {
  const resource = `elastos://standin-swap/${operation}`;
  return {
    id: `provider-grant-request:${requestId}`,
    source_app: "inbox",
    kind: "capability_request",
    title: action === "write" ? "Write access request" : "Read access request",
    body: `standin-swap-app-a asks standin-swap-provider to run ${operation} on ${resource} (${action} access).\nReason: ${reason}`,
    action_ref: {
      app: "inbox",
      action_id: `provider-grant-approve:${requestId}`,
    },
    request_binding: {
      request_id: requestId,
      app: "standin-swap-app-a",
      provider: "standin-swap-provider",
      provider_manifest_sha256: "a".repeat(64),
      app_manifest_sha256: "b".repeat(64),
      reason,
      claim_owner: "capsule:standin-swap-provider:bundle:fixture",
      requires_install_grant: true,
      interface: "standin.swap.v1",
      method,
      resource,
      operation,
      action,
      approval,
    },
    severity: "attention",
    read: false,
    created_at: 1_760_000_100,
  };
}

function activeGrantCard({ requestId, operation, action, reason }) {
  const resource = `elastos://standin-swap/${operation}`;
  return {
    id: `provider-grant:${requestId}`,
    source_app: "inbox",
    kind: "provider_grant",
    title: action === "write" ? "Write access granted" : "Read access granted",
    body: `standin-swap-app-a can run ${operation} on ${resource} via standin-swap-provider (${action} access).\nReason: ${reason}`,
    action_ref: {
      app: "inbox",
      action_id: `provider-grant-revoke:${requestId}`,
    },
    request_binding: null,
    severity: "info",
    read: true,
    created_at: 1_760_000_200,
  };
}

function mountInbox({ presentation = "window", initialEntries = [], onStepUp = null, inactiveRevoke = false, approvalError = null } = {}) {
  const inboxScript = loadShippedInboxScript();
  let entries = structuredClone(initialEntries);
  const actionCalls = [];
  const topMessages = [];
  const windowListeners = new Map();
  let uuidCounter = 0;
  let nextTimerId = 1;
  const timers = new Map();

  const nodes = new Map([
    ["locked-shell", new FakeElement("section")],
    ["inbox-shell", new FakeElement("section")],
    ["status-text", new FakeElement("p")],
    ["pending-count", new FakeElement("strong")],
    ["review-count", new FakeElement("strong")],
    ["refresh", new FakeElement("button")],
    ["entry-rows", new FakeElement("section")],
    ["entry-detail", new FakeElement("section")],
    ["entry-split", new FakeElement("div")],
    ["empty-state", new FakeElement("section")],
    ["empty-title", new FakeElement("h2")],
    ["list-title", new FakeElement("h1")],
  ]);
  const filterAll = new FakeElement("button");
  filterAll.className = "summary-card active";
  filterAll.dataset.filter = "all";
  const filterReview = new FakeElement("button");
  filterReview.className = "summary-card";
  filterReview.dataset.filter = "review";

  const topFrame = {
    postMessage(message, origin) {
      topMessages.push({ message: structuredClone(message), origin });
      if (message?.type === "elastos.home.passkey-step-up.request/v1" && onStepUp) {
        Promise.resolve(onStepUp(structuredClone(message))).then((reply) => {
          if (!reply) return;
          for (const listener of [...(windowListeners.get("message") || [])]) {
            listener({
              source: topFrame,
              origin: HOME_ORIGIN,
              data: reply,
            });
          }
        });
      }
    },
  };
  const parentFrame = { postMessage() {} };

  const document = {
    hidden: false,
    documentElement: { dataset: {} },
    getElementById(id) {
      return nodes.get(id) || null;
    },
    querySelectorAll(selector) {
      if (selector === ".summary-card[data-filter]") {
        return [filterAll, filterReview];
      }
      return [];
    },
    addEventListener() {},
    createElement(tagName) {
      return new FakeElement(tagName);
    },
  };

  const search = presentation === "rail"
    ? `?home_origin=${encodeURIComponent(HOME_ORIGIN)}&presentation=rail`
    : `?home_origin=${encodeURIComponent(HOME_ORIGIN)}`;

  const context = {
    console,
    document,
    window: {
      crypto: {
        randomUUID: () => `uuid-${++uuidCounter}`,
      },
      location: {
        search,
        hash: `#home_token=${HOME_TOKEN}`,
      },
      top: topFrame,
      parent: parentFrame,
      addEventListener(type, callback) {
        const list = windowListeners.get(type) || [];
        list.push(callback);
        windowListeners.set(type, list);
      },
      removeEventListener(type, callback) {
        const list = windowListeners.get(type) || [];
        windowListeners.set(
          type,
          list.filter((item) => item !== callback),
        );
      },
      setInterval() {
        return 1;
      },
      setTimeout(callback, delay) {
        const id = nextTimerId++;
        if (!delay) {
          callback();
        } else {
          timers.set(id, callback);
        }
        return id;
      },
      clearTimeout(id) {
        timers.delete(id);
      },
    },
    URLSearchParams,
    Intl,
    Date,
    Promise,
    setTimeout,
    clearTimeout,
    fetch: async (path, options = {}) => {
      if (path === "/api/apps/inbox/summary") {
        const unread = entries.filter((entry) => !entry.read).length;
        const attention = entries.filter((entry) => entry.severity === "attention").length;
        return jsonResponse({
          app: { id: "inbox", route: "/apps/inbox/" },
          notifications: {
            unread_count: unread,
            attention_count: attention,
            entries,
          },
        });
      }
      if (path === "/api/apps/inbox/actions") {
        const body = JSON.parse(options.body || "{}");
        const actionId = String(body.action_id || "");
        if (!actionId.startsWith("notification-read:")) {
          actionCalls.push(body);
        }
        if (actionId.startsWith("provider-grant-approve:")) {
          if (approvalError) return { ok: false, status: 400, async text() { return approvalError; } };
          const reqId = actionId.slice("provider-grant-approve:".length);
          const idx = entries.findIndex((item) => item.id === `provider-grant-request:${reqId}`);
          if (idx >= 0) {
            const approved = entries[idx];
            entries.splice(
              idx,
              1,
              activeGrantCard({
                requestId: reqId,
                operation: approved.request_binding.operation,
                action: approved.request_binding.action,
                reason: "Approved in test",
              }),
            );
          }
          return jsonResponse({ message: "Provider grant approved." });
        }
        if (actionId.startsWith("provider-grant-deny:")) {
          const reqId = actionId.slice("provider-grant-deny:".length);
          entries = entries.filter((item) => item.id !== `provider-grant-request:${reqId}`);
          return jsonResponse({ message: "Provider grant denied." });
        }
        if (actionId.startsWith("provider-grant-revoke:")) {
          const reqId = actionId.slice("provider-grant-revoke:".length);
          entries = entries.filter((item) => item.id !== `provider-grant:${reqId}`);
          if (inactiveRevoke) {
            return { ok: false, status: 409, async text() {
              return "provider_grant_inactive: This grant has ended. Ask the provider again.";
            } };
          }
          return jsonResponse({ message: "Provider grant revoked." });
        }
        return jsonResponse({ message: "OK" });
      }
      throw new Error(`Unexpected fetch path: ${path}`);
    },
  };

  vm.runInNewContext(inboxScript, context, {
    filename: "capsules/inbox/browser/inbox.js",
  });

  return {
    nodes,
    filterAll,
    filterReview,
    actionCalls,
    topMessages,
    detailButtons() {
      return nodes.get("entry-detail").querySelectorAll("button");
    },
    railButtons() {
      return nodes.get("entry-rows").querySelectorAll("button");
    },
    detailText() {
      return descendants(nodes.get("entry-detail"))
        .map((node) => node.textContent || "")
        .join(" ");
    },
  };
}

test("shipped Inbox UI approves runtime_policy grant and revokes active grant", async () => {
  const requestId = "pgrant-quote-1";
  const ui = mountInbox({
    initialEntries: [
      pendingGrantCard({
        requestId,
        method: "quote",
        operation: "quote",
        action: "read",
        approval: "runtime_policy",
        reason: "Fetch current ELA/USDC quote",
      }),
    ],
  });
  await settle();

  assert.equal(ui.nodes.get("pending-count").textContent, "1");
  assert.equal(ui.nodes.get("review-count").textContent, "1");
  assert.match(ui.detailText(), /standin-swap-app-a/);
  assert.match(ui.detailText(), /standin-swap-provider/);
  assert.match(ui.detailText(), /elastos:\/\/standin-swap\/quote/);
  assert.match(ui.detailText(), /Fetch current ELA\/USDC quote/);

  const pendingButtons = ui.detailButtons();
  assert.deepEqual(
    pendingButtons.map((btn) => btn.textContent),
    ["Approve", "Deny"],
  );

  // Approve runtime_policy request directly without passkey step-up, transitioning to active grant.
  pendingButtons[0].click();
  await settle();

  assert.equal(
    ui.topMessages.filter((entry) => entry.message?.type === "elastos.home.passkey-step-up.request/v1").length,
    0,
  );
  assert.deepEqual(ui.actionCalls, [
    { action_id: `provider-grant-approve:${requestId}` },
  ]);

  // Active grant does not count as a pending request, exposes Revoke access, and hides Dismiss.
  assert.equal(ui.nodes.get("pending-count").textContent, "0");
  assert.equal(ui.nodes.get("review-count").textContent, "0");
  assert.match(ui.detailText(), /Read access granted/);
  assert.match(ui.detailText(), /standin-swap-app-a can run quote/);
  const activeButtons = ui.detailButtons();
  assert.deepEqual(
    activeButtons.map((btn) => btn.textContent),
    ["Revoke access"],
  );

  // Needs Review filter hides active grants while All keeps them revocable.
  ui.filterReview.click();
  await settle();
  assert.equal(ui.nodes.get("entry-rows").children.length, 0);
  ui.filterAll.click();
  await settle();
  assert.equal(ui.nodes.get("entry-rows").children.length, 1);

  // Revoke removes the active grant card and notifies Home.
  ui.detailButtons()[0].click();
  await settle();

  assert.deepEqual(ui.actionCalls, [
    { action_id: `provider-grant-approve:${requestId}` },
    { action_id: `provider-grant-revoke:${requestId}` },
  ]);
  assert.equal(ui.nodes.get("entry-rows").children.length, 0);
  assert(
    ui.topMessages.some(
      (entry) => entry.origin === HOME_ORIGIN && entry.message?.type === "home:refresh-summary",
    ),
  );
});

test("shipped Inbox UI requires bound passkey step-up for user-approval grant and supports deny", async () => {
  const swapId = "pgrant-swap-1";
  const denyId = "pgrant-quote-deny-2";
  const swapCard = pendingGrantCard({
    requestId: swapId,
    method: "swap",
    operation: "swap",
    action: "write",
    approval: "user",
    reason: "Execute confirmed ELA/USDC swap",
  });
  const denyCard = pendingGrantCard({
    requestId: denyId,
    method: "quote",
    operation: "quote",
    action: "read",
    approval: "runtime_policy",
    reason: "Background quote polling",
  });
  denyCard.created_at = swapCard.created_at - 10;

  let allowStepUp = false;
  const ui = mountInbox({
    presentation: "rail",
    initialEntries: [swapCard, denyCard],
    onStepUp(requestMessage) {
      if (!allowStepUp) {
        return {
          type: "elastos.home.passkey-step-up.result/v1",
          requestId: requestMessage.requestId,
          error: "Passkey verification was cancelled.",
        };
      }
      return {
        type: "elastos.home.passkey-step-up.result/v1",
        requestId: requestMessage.requestId,
        stepUpToken: "step-up-token-swap-1",
      };
    },
  });
  await settle();

  assert.equal(ui.nodes.get("pending-count").textContent, "2");
  const firstAttemptButtons = ui.railButtons();
  assert.deepEqual(
    firstAttemptButtons.map((btn) => btn.textContent),
    ["Approve", "Deny", "Approve", "Deny"],
  );

  // Cancelled passkey step-up must not submit provider-grant-approve.
  firstAttemptButtons[0].click();
  await settle();

  const stepRequests = ui.topMessages.filter(
    (entry) => entry.message?.type === "elastos.home.passkey-step-up.request/v1",
  );
  assert.equal(stepRequests.length, 1);
  assert.equal(stepRequests[0].origin, HOME_ORIGIN);
  assert.equal(stepRequests[0].message.operation, "provider.grant.approve");
  assert.deepEqual(stepRequests[0].message.request, swapCard.request_binding);
  assert.equal(ui.actionCalls.length, 0);
  assert.equal(ui.nodes.get("status-text").textContent, "Passkey verification was cancelled.");

  // Completed passkey step-up submits step_up_token and approves swap.
  allowStepUp = true;
  ui.railButtons()[0].click();
  await settle();

  assert.deepEqual(ui.actionCalls, [
    {
      action_id: `provider-grant-approve:${swapId}`,
      step_up_token: "step-up-token-swap-1",
    },
  ]);

  // Deny remaining pending card in the rail; active swap grant remains revocable.
  const afterApproveButtons = ui.railButtons();
  assert.deepEqual(
    afterApproveButtons.map((btn) => btn.textContent),
    ["Revoke access", "Approve", "Deny"],
  );
  afterApproveButtons[2].click();
  await settle();

  assert.deepEqual(ui.actionCalls, [
    {
      action_id: `provider-grant-approve:${swapId}`,
      step_up_token: "step-up-token-swap-1",
    },
    {
      action_id: `provider-grant-deny:${denyId}`,
    },
  ]);
  assert.equal(ui.nodes.get("pending-count").textContent, "0");
  assert.deepEqual(
    ui.railButtons().map((btn) => btn.textContent),
    ["Revoke access"],
  );
});

for (const presentation of ["window", "rail"]) {
  test(`Inbox refreshes an inactive grant after 409 in ${presentation}`, async () => {
    const ui = mountInbox({
      presentation,
      inactiveRevoke: true,
      initialEntries: [activeGrantCard({ requestId: "ended", operation: "quote", action: "read", reason: "Ended" })],
    });
    await settle();
    const buttons = presentation === "rail" ? ui.railButtons() : ui.detailButtons();
    buttons[0].click();
    await settle();
    assert.equal(ui.nodes.get("status-text").textContent,
      "This access grant has ended. Ask for access again.");
    assert.equal(ui.nodes.get("entry-rows").children.length, 0);
  });
}

for (const [approval, action] of [["none", "read"], ["runtime_policy", "write"], ["runtime_policy", "unknown"]]) {
  test(`Runtime approval floor consumes passkey for ${approval}/${action}`, async () => {
    const card = pendingGrantCard({ requestId: "floor", method: "quote", operation: "quote", approval, action, reason: "Owner reason" });
    const ui = mountInbox({ initialEntries: [card], onStepUp(message) {
      assert.equal(message.request.app_manifest_sha256, "b".repeat(64));
      assert.equal(message.request.reason, "Owner reason");
      return { type: "elastos.home.passkey-step-up.result/v1", requestId: message.requestId, stepUpToken: "floor-token" };
    } });
    await settle();
    ui.detailButtons()[0].click();
    await settle();
    assert.equal(ui.topMessages.filter(e => e.message?.type === "elastos.home.passkey-step-up.request/v1").length, 1);
    assert.equal(ui.actionCalls[0]?.step_up_token, "floor-token");
  });
}

test("Inbox isolates the signed reason and maps stale ask errors", async () => {
  const ui = mountInbox({ initialEntries: [pendingGrantCard({ requestId: "stale", method: "quote", operation: "quote", action: "read", approval: "runtime_policy", reason: "Untrusted app reason" })], approvalError: "provider_grant_ask_invalid: pending grant ask reason changed before Inbox approval" });
  await settle();
  const labels = descendants(ui.nodes.get("entry-detail")).filter(n => n.className === "entry-fact-label");
  assert(labels.some(n => n.textContent === "Reason: "));
  const rail = mountInbox({ presentation: "rail", initialEntries: [pendingGrantCard({ requestId: "rail-reason", method: "quote", operation: "quote", action: "read", approval: "runtime_policy", reason: "The full app reason stays visible" })] });
  await settle();
  const railNodes = descendants(rail.nodes.get("entry-rows"));
  assert(railNodes.some(n => n.className === "entry-fact-label" && n.textContent === "Reason: "));
  assert(!railNodes.some(n => n.className === "entry-row-snippet"), "approval facts use the full body instead of the clamped preview");
  ui.detailButtons()[0].click();
  await settle();
  assert.equal(ui.nodes.get("status-text").textContent, "This access request has changed. Refresh Inbox and review the current request.");
});
