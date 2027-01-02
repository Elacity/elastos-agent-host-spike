import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";
import { bindWebAccess } from "../capsules/home/browser/settings/www-section.js";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { randomUUID } from "node:crypto";
import { test } from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

const source = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
const controller = source.slice(source.indexOf("function configureAiProvider() {"), source.indexOf("function configurePasskeyAccess() {"));
const keyCheckOutcomes = source.slice(source.indexOf("const HOSTED_KEY_CHECK_PENDING ="), source.indexOf("function showError("));
const homeRuntimeEvents = source.match(/^function homeRuntimeEventsFrom\([\s\S]*?^}$/m)?.[0] ?? "";
const HOME_ORIGIN = "https://home.example";

function fixture(connections = [], guest = false, staged = [], status = {}, policy = { enabled: true, allowed_hosts: null }) {
  const nodes = new Map();
  const element = () => ({
    value: "", hidden: false, disabled: false, dataset: {}, selectedOptions: [], options: [], children: [], handlers: {},
    returnValue: "", open: false,
    focus() {}, contains() { return false; },
    addEventListener(event, callback) { this.handlers[event] = callback; },
    append(...items) { this.children.push(...items); },
    after() {},
    replaceChildren(...items) { this.children = items; },
    querySelector() { return element(); },
    querySelectorAll() { return []; },
    showModal() { this.open = true; },
    close() { this.open = false; this.handlers.close?.(); },
  });
  const node = selector => {
    if (!nodes.has(selector)) nodes.set(selector, element());
    return nodes.get(selector);
  };
  const saved = new Map(), messages = [], attempts = [], discarded = [], reads = [], revoked = [], opened = [];
  const timers = new Map(), listeners = new Map(), top = {};
  let timerId = 0, gate = null;
  let stagedConnections = staged.slice();
  let rejectActivation = true;
  let consentPending = false, rejectKey = false, failDiscard = false, failReads = false, homeBusy = false;
  // Home's reply to a change: every connection as it is now, without what only a list read adds.
  const reply = () => structuredClone({ storage_home: "this Home",
    connections: connections.map(({ egress_state, egress_approval_state, approval_state, ...entry }) => entry) });
  const stateNode = element();
  const document = {
    hidden: false, querySelector: node, createElement: element,
    querySelectorAll: selector => selector === '[data-field="ai-provider-state"]' ? [stateNode] : [],
    addEventListener: (type, handler) => listeners.set(`document:${type}`, handler),
  };
  const context = vm.createContext({
    crypto: { randomUUID }, document, homeParentOrigin: HOME_ORIGIN,
    window: {
      top,
      addEventListener: (type, handler) => listeners.set(type, handler),
      setTimeout: handler => { timers.set(++timerId, handler); return timerId; },
    },
    hasShellAccess: () => true,
    readText: value => typeof value === "string" ? value.trim() : "",
    setTextFields: (field, message) => { if (field === "ai-provider-state") messages.push(message); },
    shellHeaders: extra => extra || {}, publicSystemError: (_, fallback) => fallback,
    openCapsuleTarget: (target, query) => opened.push([target, { ...query }]),
    fetchJson: async (_url, init = {}) => {
      if (init.method && gate) await gate.promise;
      if (_url.endsWith("/approval-lens/revoke")) {
        revoked.push(JSON.parse(init.body).id);
        return { approval: "ended" };
      }
      if (init.method === "DELETE" && _url.endsWith("/staged")) {
        if (failDiscard) throw new Error("request failed: 500 staged hosted connection unavailable");
        const { id } = JSON.parse(init.body);
        discarded.push(id);
        stagedConnections = stagedConnections.filter(entry => entry.id !== id);
        return { discarded: true };
      }
      if (init.method === "DELETE") {
        const { id } = JSON.parse(init.body);
        connections = connections.filter(entry => entry.id !== id);
        stagedConnections = stagedConnections.filter(entry => entry.id !== id);
        return reply();
      }
      if (init.method !== "POST") {
        reads.push(_url);
        if (guest) throw new Error("request failed: 403 admin passkey required");
        if (failReads) throw new Error("request failed: 503 service unavailable");
        if (_url === "/api/apps/system/www-policy") return typeof policy === "function" ? policy() : structuredClone(policy);
        // Each read is a fresh reply, as over HTTP.
        return structuredClone({ can_change: true, ...status, connections, staged_connections: stagedConnections });
      }
      const body = JSON.parse(init.body);
      if (_url === "/api/apps/system/www-policy") return body;
      attempts.push(body);
      if (_url.endsWith("/limit")) {
        connections.find(entry => entry.id === body.id).daily_requests = body.daily_requests;
        return body;
      }
      if (status.hosted_external_https === "paused") {
        throw new Error(`request failed: 400 ${status.hosted_external_https_reason}`);
      }
      if (_url.endsWith("/share")) {
        status.shared_models = [];
        return { connections };
      }
      if (rejectKey && _url.endsWith("/validate")) {
        // Runtime stages the checked key (typed, earlier staged, or saved) before the provider answers.
        if (!stagedConnections.some(entry => entry.id === body.id)) {
          stagedConnections.push({ id: body.id, provider: body.provider,
            has_saved_model: connections.some(entry => entry.id === body.id) });
        }
        throw new Error("request failed: 400 invalid OpenRouter key");
      }
      if (consentPending) {
        if (!stagedConnections.some(entry => entry.id === body.id)) {
          stagedConnections.push({ id: body.id, provider: body.provider, has_saved_model: false });
        }
        throw new Error("request failed: 400 Approve this hosted connection in Inbox, then check the key again.");
      }
      if (homeBusy) {
        // Home puts the earlier setting back and keeps the checked key apart.
        stagedConnections = [{ id: body.id, provider: body.provider, has_saved_model: connections.some(entry => entry.id === body.id) }];
        throw new Error("request failed: 409 model activation pending");
      }
      saved.set(body.id, body);
      stagedConnections = stagedConnections.filter(entry => entry.id !== body.id);
      const label = body.provider === "venice" ? "Venice" : "OpenRouter";
      const kept = { operation: "text.generate", id: body.id, name: body.name || label, provider: body.provider,
        connected: true, processor_label: label, processor_kind: "external", selected_model: body.model, key_present: true };
      connections = connections.some(entry => entry.id === body.id)
        ? connections.map(entry => entry.id === body.id ? { ...entry, ...kept } : entry) : [...connections, kept];
      if (rejectActivation) throw new Error("request failed: 409 provider error: selection_unavailable: model offer is not available");
      return reply();
    },
  });
  node("#www-open").hidden = node("#shared-models-section").hidden = true; // as in index.html
  Object.assign(node("#www"), { hidden: true, querySelector: node, scrollIntoView() {} });
  node("#www").dispatchEvent = event => node("#www").handlers[event.type]?.(event);
  context.loadWebAccess = bindWebAccess(document, context.fetchJson, context.shellHeaders, async () => "proof");
  vm.runInContext(`${keyCheckOutcomes}\n${homeRuntimeEvents}\n${controller}\nconfigureAiProvider();`, context);
  const runTimers = async () => {
    for (const [id, handler] of [...timers]) {
      timers.delete(id);
      await handler();
    }
    await new Promise(setImmediate);
  };
  const hold = () => {
    let release;
    gate = { promise: new Promise(resolve => { release = resolve; }) };
    return () => { gate = null; release(); };
  };
  return { node, saved, messages, attempts, discarded, stateNode, reads, revoked, opened, document, top, runTimers, hold,
    message: event => listeners.get("message")(event),
    shown: () => listeners.get("document:visibilitychange")(),
    activate: () => { rejectActivation = false; }, pending: () => { consentPending = true; },
    rejectKey: () => { rejectKey = true; }, failDiscard: () => { failDiscard = true; },
    failReads: (value = true) => { failReads = value; }, busy: value => { homeBusy = value; },
    staged: () => stagedConnections };
}

test("Web access opens and focuses the owner switch, then hides both controls on read-only refresh", async () => {
  const status = { can_change: true };
  const f = fixture([], false, [], status);
  const button = f.node("#www-open"), section = f.node("#www"), enabled = f.node("#www-enabled");
  let focused = false;
  enabled.focus = () => { focused = true; };
  await new Promise(setImmediate);
  assert.equal(button.hidden, false);
  assert.equal(section.hidden, true);
  assert.deepEqual(f.reads, ["/api/apps/system/ai-provider"]);

  await button.handlers.click();
  assert.deepEqual(f.reads, ["/api/apps/system/ai-provider", "/api/apps/system/www-policy"]);
  assert.equal(section.hidden, false);
  assert.equal(enabled.checked, true);
  assert.equal(focused, true);

  status.can_change = false;
  f.shown();
  await f.runTimers();
  assert.equal(button.hidden, true);
  assert.equal(section.hidden, true);
});

test("wallet admin sees hosted connections read-only and keeps Use in Assistant", async () => {
  const f = fixture([{
    id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", name: "Saved model",
    provider: "openrouter", processor_label: "OpenRouter", selected_model: "fixture/model",
    connected: true, operation: "text.generate", egress_state: "ready", egress_approval_state: "approved",
  }], false, [{ id: "model:hosted-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", provider: "openrouter" }], { can_change: false });
  await new Promise(setImmediate);
  assert.equal(f.node("#ai-provider-add").hidden, true);
  assert.equal(f.node("#ai-provider-form").hidden, true);
  const buttons = [];
  const collect = node => {
    if (node.textContent) buttons.push(node.textContent);
    for (const child of node.children) collect(child);
  };
  for (const card of f.node("#ai-provider-instances").children) collect(card);
  assert.ok(buttons.includes("Saved model"));
  assert.ok(buttons.includes("Use in Assistant"));
  for (const label of ["Edit", "Disconnect", "Share", "End hosted approval", "Continue setup", "Discard staged key"]) {
    assert.ok(!buttons.includes(label), label);
  }
  assert.equal(f.messages.at(-1), "Sign in with a passkey to change hosted AI.");
  assert.equal(f.node("#www-sign-in").hidden, false, "Models says how to reach Web access");
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  await f.node("#ai-provider-validate").handlers.click();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.node("#ai-provider-form").hidden, true);
  assert.equal(f.attempts.length, 0);
});

test("System tells an owner who signed in with a wallet to use the passkey", async () => {
  const index = spoken(readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  assert.match(index, /<p id="www-sign-in"[^>]* hidden>Web access: sign in with your passkey to change it\.<\/p>/);
  const passkey = fixture();
  await new Promise(setImmediate);
  assert.equal(passkey.node("#www-sign-in").hidden, true, "a passkey session has the button itself");
  const { agentReply } = await import("../capsules/home/browser/settings/agent-screen.js");
  const context = vm.createContext({ agentReply });
  const names = ["readText", "recoveryRefusal", "homeSentence", "publicSystemError"];
  vm.runInContext(names.map(name => source.match(new RegExp(`^function ${name}\\([\\s\\S]*?^}`, "m"))[0]).join("\n"), context);
  const shown = text => context.publicSystemError({ message: `request failed: 403 ${text}` }, "Community setting could not be changed.");
  const sentence = "Sign in with your passkey to do this.";
  assert.equal(shown(sentence), sentence, "leaving Community");
  assert.equal(shown(JSON.stringify({ error: sentence })), sentence, "the update switch");
  assert.equal(shown("admin passkey required"), "Community setting could not be changed.");
});

test("saved hosted connections keep management controls while Inbox owns access", async () => {
  const f = fixture([{
    id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", name: "My hosted model",
    provider: "openrouter", processor_label: "OpenRouter", selected_model: "fixture/model",
    connected: true, operation: "text.generate", egress_state: "consent_required",
  }], false, [], { hosted_external_https: "consent_required" });
  await new Promise(setImmediate);
  const card = f.node("#ai-provider-instances").children[0];
  const controls = [];
  const collect = element => {
    controls.push(element.textContent);
    for (const child of element.children) collect(child);
  };
  collect(card);
  assert.ok(controls.includes("My hosted model"));
  assert.ok(controls.includes("Needs Inbox review"));
  assert.ok(!controls.some(text => /^Instance: /.test(text || "")));
  assert.ok(controls.includes("Disconnect"));
  assert.ok(controls.includes("Edit"));
  assert.equal(f.node("#ai-provider-egress-note").hidden, true);
  assert.equal(f.node("#ai-provider-egress-note").textContent, "");
  assert.equal(f.attempts.length, 0);
});

const PAUSED = [
  "Online AI models are off because their service is not running. Restart Home to try again.",
  "Online AI models are off on this computer. Its system cannot close their service off from everything else. Linux 6.2 or later with Landlock switched on can.",
];

test("a Home that cannot use online models says why before a key check and on Save", async () => {
  for (const reason of PAUSED) {
    const f = fixture([], false, [], { hosted_external_https: "paused", hosted_external_https_reason: reason });
    await new Promise(setImmediate);
    assert.equal(f.node("#ai-provider-egress-note").textContent, reason);
    assert.equal(f.node("#ai-provider-egress-note").hidden, false);
    f.node("#ai-provider-add").handlers.click();
    for (const action of ["validate", "save"]) {
      await f.node(`#ai-provider-${action}`).handlers.click();
      assert.equal(f.messages.at(-1), reason);
    }
    assert.equal(f.saved.size, 0);
    // No word that a person would have to look up.
    assert.doesNotMatch(reason, /network|internet|carrier|\bDID\b|runtime/i);
  }
});

test("the daily limit of a hosted model is shown, reached and changed without its key", async () => {
  const id = `model:hosted-${"a".repeat(32)}`;
  const connection = { id, name: "My model", provider: "openrouter", processor_label: "OpenRouter",
    selected_model: "fixture/model", connected: true, operation: "text.generate", egress_state: "ready",
    egress_approval_state: "approved", daily_requests: 50, requests_today: 50, daily_limit_reached: true };
  const f = fixture([connection]);
  await new Promise(setImmediate);
  const card = () => f.node("#ai-provider-instances").children[0].children;
  const press = label => card()[2].children.find(button => button.textContent === label).handlers.click();
  assert.equal(card()[0].children[0].textContent, "Daily limit reached");
  assert.equal(card()[1].textContent, "OpenRouter · fixture/model · 50 of 50 requests today");

  press("Edit");
  assert.equal(f.node("#ai-provider-daily").value, "50");
  f.node("#ai-provider-daily").value = "2000";
  f.node("#ai-provider-model").value = "fixture/model"; // the browser selects the saved model
  connection.daily_limit_reached = false;
  await f.node("#ai-provider-save").handlers.click();
  assert.deepEqual(f.attempts, [{ id, daily_requests: 2000 }]);
  assert.equal(f.messages.at(-1), "The daily limit is saved.");
  assert.equal(card()[1].textContent, "OpenRouter · fixture/model · 50 of 2000 requests today");

  // Together with another change it goes with the whole form.
  f.activate();
  press("Edit");
  f.node("#ai-provider-daily").value = "0";
  f.node("#ai-provider-name").value = "Other name";
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.saved.get(id).daily_requests, 0);
  assert.equal(f.saved.get(id).name, "Other name");
});

test("a new hosted model starts with a daily limit, and an older one without says so in its form", async () => {
  const id = `model:hosted-${"a".repeat(32)}`;
  const f = fixture([{ id, name: "Older", provider: "openrouter", processor_label: "OpenRouter",
    selected_model: "fixture/model", connected: true, operation: "text.generate", egress_state: "ready", daily_requests: 0 }]);
  f.activate();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  assert.equal(f.node("#ai-provider-daily").value, "500");
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.attempts[0].daily_requests, 500);
  const [, detail, actions] = f.node("#ai-provider-instances").children[0].children;
  assert.equal(detail.textContent, "OpenRouter · fixture/model");
  actions.children.find(button => button.textContent === "Edit").handlers.click();
  assert.equal(f.node("#ai-provider-daily").value, "0");
});

test("saved hosted card labels only states that need attention", async () => {
  const card = (id, fields) => ({ id: `model:hosted-${id.repeat(32)}`, name: id, provider: "openrouter",
    processor_label: "OpenRouter", selected_model: "fixture/model", connected: true, operation: "text.generate", ...fields });
  const f = fixture([
    card("a", { egress_approval_state: "ended", egress_state: "consent_required" }),
    card("b", { egress_state: "paused" }),
    card("c", { egress_state: "ready", approval_state: "approved", share_enabled: true }),
    card("d", { egress_state: "web_access_required", egress_approval_state: "approved" }),
  ]);
  await new Promise(setImmediate);
  const labels = f.node("#ai-provider-instances").children
    .map(node => node.children[0].children.map(child => child.textContent));
  assert.deepEqual(labels, [["Hosted approval ended"], ["Does not work here yet"], [], ["Needs web access"]]);
  // Services is hidden, so a card shared by an earlier version offers no way into it.
  const shared = f.node("#ai-provider-instances").children[2];
  assert.deepEqual([...shared.children[2].children, ...shared.children[3].children[1].children].map(node => node.textContent),
    ["Use in Assistant", "Edit", "End hosted approval", "Disconnect"]);
});

test("a share from before the update is listed in Models and Stop sharing ends it", async () => {
  const status = {
    can_change: true,
    shared_models: [{ id: "local:provider:model", name: "AI model", people: 1, can_stop: true }],
  };
  const f = fixture([], false, [], status);
  await new Promise(setImmediate);
  assert.equal(f.node("#shared-models-section").hidden, false);
  const [line] = f.node("#shared-models").children;
  assert.equal(line.children[0].textContent, "AI model is shared with 1 person.");
  assert.equal(line.children[1].children[0].textContent, "Stop sharing");
  const dialog = f.node("#stop-sharing-dialog");
  const stop = line.children[1].children[0];
  const pending = stop.handlers.click();
  await new Promise(setImmediate);
  assert.equal(dialog.open, true);
  dialog.close();
  await pending;
  assert.equal(f.attempts.length, 0);
  const confirmed = stop.handlers.click();
  await new Promise(setImmediate);
  dialog.returnValue = "stop";
  dialog.close();
  await confirmed;
  assert.deepEqual(f.attempts, [{ id: "local:provider:model", enabled: false }]);
  assert.equal(f.node("#shared-models-section").hidden, true);
});

test("a person without the right sees no shared model and cannot stop one", async () => {
  const f = fixture([], true, [], {
    shared_models: [{ id: "local:provider:model", name: "AI model", people: 1, can_stop: true }],
  });
  await new Promise(setImmediate);
  assert.equal(f.node("#shared-models-section").hidden, true);
  assert.equal(f.node("#shared-models").children.length, 0);
  assert.equal(f.attempts.length, 0);
});

test("unreadable shared models are said and not shown as an empty list", async () => {
  const f = fixture([], false, [], {
    can_change: true,
    shared_models_error: "Home cannot read which models are shared.",
  });
  await new Promise(setImmediate);
  assert.equal(f.node("#shared-models-section").hidden, false);
  const [line] = f.node("#shared-models").children;
  assert.equal(line.children[0].textContent, "Home cannot read which models are shared.");
  assert.equal(line.children.length, 1);
  assert.equal(f.attempts.length, 0);
  assert.equal(String(line.children[0].textContent).includes("0 people"), false);
});

test("a model list Home cannot read is said and not hidden", async () => {
  for (const fault of ["request failed: 500 system request failed", "request failed: 400 missing field `provider`", "Failed to fetch"]) {
    const f = fixture([], false, [], {
      get shared_models() { throw new Error(fault); },
    });
    await new Promise(setImmediate);
    assert.equal(f.node("#shared-models-section").hidden, false, fault);
    const [line] = f.node("#shared-models").children;
    assert.equal(line.children[0].textContent, "Home cannot read which models are shared.");
    assert.equal(line.children.length, 1);
  }
  for (const refusal of ["request failed: 401 home launch token required", "request failed: 403 home launch token expired"]) {
    const f = fixture([], false, [], {
      get shared_models() { throw new Error(refusal); },
    });
    await new Promise(setImmediate);
    assert.equal(f.node("#shared-models-section").hidden, true, refusal);
  }
});

test("wallet admin sees a shared model and cannot stop it", async () => {
  const f = fixture([], false, [], {
    can_change: false,
    shared_models: [{ id: "local:provider:model", name: "AI model", people: 2, can_stop: false }],
  });
  await new Promise(setImmediate);
  const [line] = f.node("#shared-models").children;
  assert.equal(line.children[0].textContent, "AI model is shared with 2 people.");
  assert.equal(line.children.length, 1);
  assert.equal(f.attempts.length, 0);
});

test("a decision model saved by an earlier release is listed so it can be disconnected", async () => {
  const f = fixture([{
    id: "model:hosted-dddddddddddddddddddddddddddddddd", name: "Jev", provider: "openrouter",
    processor_label: "OpenRouter", selected_model: "typesafe/jev-1.13", connected: true,
    operation: "decision.evaluate", egress_state: "consent_required",
  }]);
  await new Promise(setImmediate);
  const [card] = f.node("#ai-provider-instances").children;
  assert.equal(card?.dataset.offerId, "model:hosted-dddddddddddddddddddddddddddddddd");
  // It cannot run Assistant prompts, so it offers no Use in Assistant.
  assert.deepEqual([...card.children[2].children, ...card.children[3].children[1].children].map(node => node.textContent),
    ["Edit", "Disconnect"]);
});

test("Inbox approval prompts are neutral; real failures are errors", async () => {
  const f = fixture();
  f.pending();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  await f.node("#ai-provider-validate").handlers.click();
  assert.equal(f.messages.at(-1), "Approve this connection in Inbox, then check the key again.");
  assert.equal(f.stateNode.dataset.tone, "");
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.messages.at(-1), "Approve this connection in Inbox, then select Save again.");
  assert.equal(f.stateNode.dataset.tone, "");
  const g = fixture();
  await new Promise(setImmediate);
  g.node("#ai-provider-add").handlers.click();
  await g.node("#ai-provider-validate").handlers.click();
  assert.equal(g.messages.at(-1), "This Home could not check the key. Try again.");
  assert.equal(g.stateNode.dataset.tone, "error");
});

test("guest setup does not keep an entered key or offer an unusable Add form", async () => {
  const f = fixture([], true);
  f.node("#ai-provider-key").value = "guest-key";
  await new Promise(setImmediate);
  assert.equal(f.node("#ai-provider-key").value, "");
  assert.equal(f.node("#ai-provider-add").hidden, true);
  assert.equal(f.node("#ai-provider-form").hidden, true);
  assert.match(f.messages.at(-1), /not available for this account/);
  assert.equal(f.attempts.length, 0);
});

test("System Models offers no Approval Lens evaluator choice", () => {
  const page = spoken(readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  const styles = spoken(readFileSync(new URL("../capsules/home/browser/settings/style.css", import.meta.url), "utf8"));
  for (const text of [page, source, styles]) {
    assert.doesNotMatch(text, /approval-lens(?!\/revoke)|Approval Lens|evaluator/i);
  }
  // Ending a hosted approval still uses the shared revoke route.
  assert.match(source, /\/api\/apps\/system\/approval-lens\/revoke/);
});

test("hosted Save keeps one identity and entered key across activation failure and retry", async () => {
  const f = fixture();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-name").value = "Chat";
  f.node("#ai-provider-model").value = "fixture/model";
  f.node("#ai-provider-key").value = "fixture-key";
  await f.node("#ai-provider-save").handlers.click();
  const first = f.attempts[0];
  assert.match(first.id, /^model:hosted-[a-f0-9]{32}$/);
  assert.equal(f.node("#ai-provider-key").value, "fixture-key");
  assert.equal(f.node("#ai-provider-form").hidden, false);
  assert.match(f.messages.at(-1), /saved.*waiting.*Select Save/);
  f.activate();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.saved.size, 1);
  assert.equal(f.attempts[1].id, first.id);
  assert.equal(f.node("#ai-provider-key").value, "");
  assert.equal(f.node("#ai-provider-form").hidden, true);
  assert.equal(f.messages.at(-1), "This hosted model is saved on this Home.");
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  await f.node("#ai-provider-save").handlers.click();
  assert.notEqual(f.attempts[2].id, first.id);
});

const UNCONFIRMED = "This Home could not confirm whether the change was saved. It may already be in use. Select Save again.";

test("a change that Home put back while a model was at work is not called saved", async () => {
  const card = { id: `model:hosted-${"c".repeat(32)}`, name: "Chat", provider: "openrouter", selected_model: "costly/model", connected: true };
  for (const unread of [false, true]) {
    const f = fixture([card]);
    await new Promise(setImmediate);
    f.activate(); f.busy(true);
    const edit = f.node("#ai-provider-instances").children[0].children.flatMap(child => [child, ...(child.children || [])])
      .find(node => node.textContent === "Edit");
    edit.handlers.click();
    f.node("#ai-provider-model").value = "cheap/model";
    if (unread) f.failReads();
    await f.node("#ai-provider-save").handlers.click();
    assert.equal(f.messages.at(-1), unread ? UNCONFIRMED
      : "Not saved yet. This Home is still at work with a reply or a model download. Select Save again when that has ended.");
    assert.equal(f.node("#ai-provider-form").hidden, false);
    assert.equal(f.saved.size, 0);
    f.busy(false);
    await f.node("#ai-provider-save").handlers.click();
    assert.equal(f.saved.get(card.id).model, "cheap/model");
    assert.equal(f.messages.at(-1), "This hosted model is saved on this Home.", "a list that cannot be read does not undo a Save");
    assert.equal(f.stateNode.dataset.tone, "success");
  }
});

test("a change that Home kept is not called unsaved when the list cannot be read", async () => {
  const card = { id: `model:hosted-${"c".repeat(32)}`, name: "Chat", provider: "openrouter", selected_model: "cheap/model", connected: true };
  const f = fixture([card]);
  await new Promise(setImmediate);
  f.node("#ai-provider-instances").children[0].children.flatMap(child => [child, ...(child.children || [])])
    .find(node => node.textContent === "Edit").handlers.click();
  f.node("#ai-provider-model").value = "costly/model";
  f.failReads();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.saved.get(card.id).model, "costly/model", "Home kept the change");
  assert.deepEqual(f.staged(), []);
  assert.equal(f.messages.at(-1), UNCONFIRMED);
  assert.equal(f.stateNode.dataset.tone, "error");
  assert.equal(f.node("#ai-provider-form").hidden, false, "Save can be selected again");
});

const chatCard = () => ({ id: `model:hosted-${"c".repeat(32)}`, name: "Chat", provider: "openrouter",
  processor_label: "OpenRouter", selected_model: "cheap/model", connected: true, operation: "text.generate",
  egress_state: "ready", egress_approval_state: "approved" });
const cards = f => f.node("#ai-provider-instances").children;
const onCard = node => [node, ...node.children.flatMap(onCard)];
const press = (card, label) => onCard(card).find(node => node.textContent === label).handlers.click();
const cardLines = f => cards(f).map(card => card.children[1].textContent);

test("Agents lets the owner choose the connected text model in Assistant before Start", async () => {
  const id = `model:hosted-${randomUUID().replaceAll("-", "")}`;
  const f = fixture([chatCard(), { ...chatCard(), id, name: "Writing", selected_model: "writer/pro" },
    { ...chatCard(), name: "Decision", operation: "decision.evaluate" },
    { ...chatCard(), name: "Paused", egress_state: "paused" }]);
  await new Promise(setImmediate);
  const choices = f.node("#agent-models").children;
  assert.equal(choices.length, 2);
  assert.match(choices[1].textContent, /Writing.*writer\/pro/);
  assert.deepEqual(f.opened, []);
  choices[1].handlers.click();
  assert.deepEqual(f.opened, [["assistant", { offer_id: id }]]);
  const html = readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8");
  assert.match(html, /data-settings="agents" hidden aria-labelledby="agents-title"[^]*?id="agent-models"[^]*?id="agents-list"/);
});

test("a Save that Home confirmed is on its card also when the list cannot be read", async () => {
  const f = fixture([chatCard()]);
  await new Promise(setImmediate);
  f.activate();
  press(cards(f)[0], "Edit");
  f.node("#ai-provider-model").value = "costly/model";
  f.failReads();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.messages.at(-1), "This hosted model is saved on this Home.");
  assert.equal(f.node("#ai-provider-form").hidden, true);
  assert.deepEqual(cardLines(f), ["OpenRouter · costly/model"]);
  const labels = onCard(cards(f)[0]).map(node => node.textContent);
  for (const label of ["Use in Assistant", "Edit", "End hosted approval", "Disconnect"]) assert.ok(labels.includes(label), label);
  assert.equal(f.node("#ai-provider-add").hidden, false, "the owner can still change hosted models");
  press(cards(f)[0], "Edit");
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.attempts.at(-1).model, "costly/model", "Edit starts from the saved model");
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-model").value = "other/model";
  await f.node("#ai-provider-save").handlers.click();
  assert.deepEqual(cardLines(f), ["OpenRouter · costly/model", "OpenRouter · other/model"]);
});

test("closing the form after a Save that could not be confirmed reads the list again", async () => {
  const f = fixture([chatCard()]);
  await new Promise(setImmediate);
  press(cards(f)[0], "Edit");
  f.node("#ai-provider-model").value = "costly/model";
  f.failReads();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.messages.at(-1), UNCONFIRMED);
  f.failReads(false);
  f.node("#ai-provider-cancel").handlers.click();
  await f.runTimers();
  assert.deepEqual(cardLines(f), ["OpenRouter · costly/model"]);
});

test("a Disconnect that Home confirmed takes the card away also when the list cannot be read", async () => {
  const other = { ...chatCard(), id: `model:hosted-${"e".repeat(32)}`, name: "Other", selected_model: "other/model" };
  const f = fixture([chatCard(), other]);
  await new Promise(setImmediate);
  f.failReads();
  await press(cards(f)[0], "Disconnect");
  assert.equal(f.messages.at(-1), "Chat is disconnected.");
  assert.deepEqual(cardLines(f), ["OpenRouter · other/model"]);
  assert.ok(onCard(cards(f)[0]).some(node => node.textContent === "Disconnect"), "the other connection keeps its controls");
});

const sharedChat = () => {
  const other = { ...chatCard(), id: `model:hosted-${"e".repeat(32)}`, name: "Other" };
  const line = (id, name) => ({ id, name, people: 1, can_stop: true });
  return fixture([chatCard(), other], false, [], { shared_models: [
    line("local:provider:model", "AI model"), line(chatCard().id, "Chat"), line(other.id, "Other")] });
};
const sharedLines = f => f.node("#shared-models").children.map(card => onCard(card).map(node => node.textContent).filter(Boolean));

test("a model that Home disconnected is gone from Shared also when the list cannot be read", async () => {
  const f = sharedChat();
  await new Promise(setImmediate);
  f.failReads();
  await press(cards(f)[0], "Disconnect");
  assert.equal(f.messages.at(-1), "Chat is disconnected.");
  assert.deepEqual(sharedLines(f), [["AI model is shared with 1 person.", "Stop sharing"],
    ["Other is shared with 1 person.", "Stop sharing"]], "what is still shared can still be stopped");
});

test("Shared names a model as Home saved it also when the list cannot be read", async () => {
  const f = sharedChat();
  await new Promise(setImmediate);
  f.activate();
  press(cards(f)[0], "Edit");
  f.node("#ai-provider-name").value = "Work";
  f.failReads();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.messages.at(-1), "This hosted model is saved on this Home.");
  assert.deepEqual(sharedLines(f), [["AI model is shared with 1 person.", "Stop sharing"],
    ["Work is shared with 1 person.", "Stop sharing"], ["Other is shared with 1 person.", "Stop sharing"]]);
});

test("the form for an online model says that Home sets no spending limit", () => {
  const page = spoken(readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  const form = page.slice(page.indexOf('id="ai-provider-form"'), page.indexOf('id="ai-provider-save"'));
  assert.match(form, />Home sets no spending limit\. Set one where you got the key\.</);
});

test("hosted key check names each known Runtime outcome and hides unknown detail", () => {
  const context = vm.createContext({ readText: value => typeof value === "string" ? value.trim() : "" });
  vm.runInContext(keyCheckOutcomes, context);
  const message = detail => vm.runInContext(
    `hostedProviderValidationError(new Error(${JSON.stringify(detail)}))`, context,
  );
  // Each Runtime response below is copied from elastos-server api/gateway_home_system_ai_provider.rs.
  const outcomes = [
    ...["www is off.", "This host is not allowed.", "The www policy is unavailable."].map(reason => {
      const fix = reason + " Open System > Models > Web access.";
      return ["request failed: 400 " + fix, fix];
    }),
    ["request failed: 400 Approve this hosted connection in Inbox, then check the key again.",
      "Approve this connection in Inbox, then check the key again."],
    ["request failed: 400 The hosted connection request was denied. Try again after the decision window.",
      "This connection was denied in Inbox. Try again later."],
    ["request failed: 400 Hosted access was denied or ended. Review Inbox.",
      "This connection was denied or ended. Review Inbox."],
    ["request failed: 400 Hosted HTTPS was ended on this Home. Start a new connection check in Inbox.",
      "Hosted access was ended. Check the key again to ask in Inbox."],
    ["request failed: 400 Runtime blocked this hosted route. Review the connection configuration.",
      "This Home blocked the route to the host."],
    ["request failed: 400 Hosted HTTPS could not reach the host. Check the network and try again.",
      "Could not reach the host. Check this computer's connection and try again."],
    ...PAUSED.map(reason => [`request failed: 400 ${reason}`, reason]),
    ["request failed: 400 invalid Venice key", "The provider rejected this key."],
    ["request failed: 400 invalid OpenRouter key", "The provider rejected this key."],
    ["request failed: 500 Venice validation unavailable", "The provider sent an unexpected response. Try again later."],
    ["request failed: 500 OpenRouter validation unavailable", "The provider sent an unexpected response. Try again later."],
    ["request failed: 403 admin passkey required", "Sign in with an admin passkey to check keys."],
    ["request failed: 403 proof-bound passkey session required", "Sign in with an admin passkey to check keys."],
    ["request failed: 400 Hosted external HTTPS is paused until Runtime network authority is available.",
      "Online AI models do not work on this Home yet."],
  ];
  for (const [detail, expected] of outcomes) assert.equal(message(detail), expected, detail);
  const generic = "This Home could not check the key. Try again.";
  for (const detail of [
    "request failed: 400 This Home could not check the hosted connection. Try again.",
    "request failed: 403 home launch token expired",
    "request failed: 502 Bad Gateway",
    "request failed: 500 OpenRouter validation transport unset",
    "request failed: 400 invalid AI provider",
    "request failed: 500 error sending request for url (https://api.venice.ai/api/v1/models?key=sk-secret)",
    "",
  ]) assert.equal(message(detail), generic, detail);
});

test("Cancel after a failed Add restores provider choice and gives the next form a new identity", async () => {
  const f = fixture();
  f.pending();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.node("#ai-provider-kind").disabled, true);
  const firstId = f.attempts[0].id;
  f.node("#ai-provider-cancel").handlers.click();
  assert.equal(f.node("#ai-provider-instances").children.length, 1);
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  assert.equal(f.node("#ai-provider-kind").disabled, false);
  f.node("#ai-provider-kind").value = "venice";
  await f.node("#ai-provider-save").handlers.click();
  assert.notEqual(f.attempts[1].id, firstId);
  assert.equal(f.attempts[1].provider, "venice");
  f.node("#ai-provider-cancel").handlers.click();
  const stagedCard = f.node("#ai-provider-instances").children[0];
  await stagedCard.children[2].handlers.click();
  assert.deepEqual(f.discarded, [firstId]);
});

test("staged key survives reload and Close; Discard clears only the staged setup", async () => {
  const id = `model:hosted-${"a".repeat(32)}`;
  const f = fixture([], false, [{ id, provider: "openrouter", has_saved_model: false }]);
  await new Promise(setImmediate);
  const card = f.node("#ai-provider-instances").children[0];
  card.children[1].handlers.click();
  assert.equal(f.node("#ai-provider-cancel").textContent, "Close");
  f.node("#ai-provider-cancel").handlers.click();
  assert.equal(f.discarded.length, 0);
  assert.equal(f.node("#ai-provider-instances").children.length, 1);
  await card.children[2].handlers.click();
  assert.deepEqual(f.discarded, [id]);
  assert.equal(f.node("#ai-provider-instances").children.length, 0);
});

test("discarding a staged key change keeps the saved model card", async () => {
  const id = `model:hosted-${"b".repeat(32)}`;
  const connection = { id, name: "Saved", provider: "openrouter", connected: true,
    selected_model: "fixture/model", operation: "text.generate" };
  const f = fixture([connection], false, [{ id, provider: "openrouter", has_saved_model: true }]);
  await new Promise(setImmediate);
  const stagedCard = f.node("#ai-provider-instances").children[1];
  await stagedCard.children[2].handlers.click();
  assert.deepEqual(f.discarded, [id]);
  assert.equal(f.node("#ai-provider-instances").children.length, 1);
  assert.equal(f.messages.at(-1), "Staged key removed.");
});

test("Edit uses the existing identity with a blank key and marks the key field as optional", async () => {
  const id = `model:hosted-${"a".repeat(32)}`;
  const f = fixture([{ id, name: "Text model", provider: "openrouter", connected: true,
    selected_model: "openai/gpt-4o-mini", operation: "text.generate" }]);
  await new Promise(setImmediate);
  const card = f.node("#ai-provider-instances").children[0];
  card.children[2].children.find(button => button.textContent === "Edit").handlers.click();
  assert.equal(f.messages.at(-1), "");
  assert.equal(f.node("#ai-provider-key").placeholder, "Leave blank to keep the stored key");
  assert.equal(f.node("#ai-provider-kind").disabled, true);
  assert.equal(f.node("#ai-provider-key").value, "");
  f.activate();
  await f.node("#ai-provider-save").handlers.click();
  assert.equal(f.attempts[0].id, id);
  assert.equal(f.attempts[0].api_key, "");
  assert.equal(f.attempts[0].model, "openai/gpt-4o-mini");
});

const veniceCard = () => ({ id: `model:hosted-${"c".repeat(32)}`, name: "Venice", provider: "venice",
  processor_label: "Venice", selected_model: "venice/model", connected: true, operation: "text.generate",
  egress_state: "consent_required", egress_approval_state: "none" });
const APPROVED = { egress_approval_state: "approved", egress_state: "ready" };
const ENDED = { egress_approval_state: "none", egress_state: "consent_required" };
const homeEvents = (...events) => ({ type: "elastos:runtime-events", schema: "elastos.home.runtime-events/v1", events });
const INBOX_CHANGED = homeEvents({ scope: "home", kind: "home.summary.changed" }, { scope: "inbox", kind: "inbox.changed" });
// Card children: title, detail, actions, "Details and access" (summary, access controls).
const accessControls = f => f.node("#ai-provider-instances").children[0].children[3].children[1].children;
const accessLabels = f => accessControls(f).map(node => node.textContent);

test("a Wallet change refreshes only an open, unchanged Web access form", async () => {
  const policy = { enabled: false, allowed_hosts: [] };
  const f = fixture([], false, [], {}, policy);
  const change = async () => {
    f.message({ source: f.top, origin: HOME_ORIGIN, data: homeEvents({ kind: "web-access.changed" }) });
    await f.runTimers();
  };
  await new Promise(setImmediate);
  await change();
  assert.equal(f.node("#www").hidden, true);
  assert.equal(f.reads.includes("/api/apps/system/www-policy"), false);
  await f.node("#www-open").handlers.click();
  assert.equal(f.node("#www-enabled").checked, false);
  Object.assign(policy, { enabled: true, allowed_hosts: ["wallet.example"] });
  await change();
  assert.equal(f.node("#www-enabled").checked, true);
  assert.equal(f.node("textarea").value, "wallet.example");
  assert.equal(f.reads.filter(path => path.endsWith("/www-policy")).length, 2);
  await f.node("button").onclick();
  await change();
  assert.equal(f.node("[role=status]").textContent, "Web access saved.");
  const reads = f.reads.filter(path => path.endsWith("/www-policy")).length;
  f.node("textarea").value = "draft.example";
  f.node("#www").oninput();
  await change();
  assert.equal(f.node("textarea").value, "draft.example");
  assert.equal(f.reads.filter(path => path.endsWith("/www-policy")).length, reads);
});

async function openWebAccess() {
  const policy = host => ({ enabled: true, allowed_hosts: [host] });
  let reply = () => policy("first.example");
  const f = fixture([], false, [], {}, () => reply());
  await new Promise(setImmediate);
  await f.node("#www-open").handlers.click();
  const change = (next = () => policy("first.example")) => {
    const read = Promise.withResolvers();
    reply = () => read.promise;
    f.message({ source: f.top, origin: HOME_ORIGIN, data: homeEvents({ kind: "web-access.changed" }) });
    reply = next;
    return host => read.resolve(policy(host));
  };
  return { f, change };
}

for (const code of [200, 503]) test(`Web access opens during a refresh (HTTP ${code})`, async () => {
  const { f, change } = await openWebAccess();
  const refresh = change(() => {
    if (code === 503) throw Object.assign(new Error("Unavailable"), { status: 503 });
    return { enabled: true, allowed_hosts: ["open.example"] };
  });
  const open = f.node("#www-open").handlers.click();
  refresh("old.example");
  await open;
  await f.runTimers();
  assert.equal(f.node("#www").hidden, false);
  if (code === 503) assert.match(f.node("[role=status]").textContent, /Home cannot read the www policy/);
  else assert.equal(f.node("textarea").value, "open.example");
});

test("a Web access reply respects later changes, edits and navigation", async () => {
  const { f, change } = await openWebAccess();
  const first = change();
  const last = change();
  last("last.example");
  await f.runTimers();
  assert.equal(f.node("textarea").value, "last.example");
  first("first.example");
  await f.runTimers();
  assert.equal(f.node("textarea").value, "last.example");
  const hidden = change();
  f.node("#www").hidden = true;
  hidden("hidden.example");
  await f.runTimers();
  assert.equal(f.node("#www").hidden, true);
  await f.node("#www-open").handlers.click();
  const edited = change();
  f.node("textarea").value = "draft.example";
  f.node("#www").oninput();
  edited("edited.example");
  await f.runTimers();
  assert.equal(f.node("textarea").value, "draft.example");
});

for (const when of ["during", "after"]) test(`a Web access refresh arriving ${when} Save leaves the form alone`, async () => {
  const { f, change } = await openWebAccess();
  const refresh = change();
  const release = f.hold();
  const save = f.node("button").onclick();
  if (when === "after") {
    release();
    await save;
  }
  refresh("late.example");
  await f.runTimers();
  assert.equal(f.node("textarea").value, "first.example");
  if (when === "during") {
    assert.equal(f.node("button").disabled, true);
    assert.equal(f.node("[role=status]").textContent, "Confirm the change with your passkey.");
    release();
    await save;
  }
  assert.equal(f.node("[role=status]").textContent, "Web access saved.");
});

for (const change of ["save", "event"]) test(`Web access ${change} refreshes open model cards`, async () => {
  const venice = { ...veniceCard(), ...APPROVED };
  const f = fixture([venice]);
  const status = () => f.node("#ai-provider-instances").children[0].children[0].children[0]?.textContent;
  await new Promise(setImmediate);
  assert.equal(status(), undefined);
  venice.egress_state = "web_access_required";
  if (change === "save") {
    await f.node("#www-open").handlers.click();
    f.node("#www-enabled").checked = false;
    await f.node("button").onclick();
    assert.equal(f.node("[role=status]").textContent, "Web access saved.");
  } else {
    f.message({ source: f.top, origin: HOME_ORIGIN,
      data: homeEvents({ scope: "web-access", kind: "web-access.changed" }) });
  }
  await f.runTimers();
  assert.equal(status(), "Needs web access");
});

test("an Inbox decision reaches open System through Home's inbox event or System being shown again", async () => {
  const venice = veniceCard();
  const f = fixture([venice]);
  await new Promise(setImmediate);
  assert.deepEqual(accessLabels(f), ["Disconnect"]);
  const reads = f.reads.length;
  Object.assign(venice, APPROVED); // The person approves the new request in Inbox.
  f.message({ source: f.top, origin: "https://foreign.example", data: INBOX_CHANGED });
  f.message({ source: {}, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  f.message({ source: f.top, origin: HOME_ORIGIN, data: { ...INBOX_CHANGED, schema: "elastos.other/v1" } });
  f.message({ source: f.top, origin: HOME_ORIGIN,
    data: homeEvents({ scope: "chat-room", kind: "chat-room.changed" }, { scope: "people", kind: "people.changed" }) });
  await f.runTimers();
  assert.equal(f.reads.length, reads, "foreign, framed-sibling, malformed and unrelated messages do not read");
  assert.deepEqual(accessLabels(f), ["Disconnect"]);
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  f.message({ source: f.top, origin: HOME_ORIGIN, data: homeEvents({ scope: "inbox", kind: "inbox.changed" }) });
  await f.runTimers();
  assert.equal(f.reads.length, reads + 1, "a burst of Inbox events shares one read");
  assert.deepEqual(accessLabels(f), ["End hosted approval", "Disconnect"]);
  Object.assign(venice, ENDED); // Ended in another window while System was hidden.
  f.document.hidden = true;
  f.shown();
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  await f.runTimers();
  assert.equal(f.reads.length, reads + 1, "a hidden System does not read");
  f.document.hidden = false;
  f.shown();
  await f.runTimers();
  assert.equal(f.reads.length, reads + 2);
  assert.deepEqual(accessLabels(f), ["Disconnect"]);
});

test("a live refresh waits for the person's open form and for the page's own request", async () => {
  const venice = veniceCard();
  const f = fixture([venice]);
  await new Promise(setImmediate);
  const reads = f.reads.length;
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-name").value = "Typed name";
  f.node("#ai-provider-key").value = "typed-key";
  Object.assign(venice, APPROVED);
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  f.shown();
  await f.runTimers();
  assert.equal(f.reads.length, reads, "nothing is read or rebuilt under the open form");
  assert.equal(f.node("#ai-provider-form").hidden, false);
  assert.equal(f.node("#ai-provider-name").value, "Typed name");
  assert.equal(f.node("#ai-provider-key").value, "typed-key");
  f.node("#ai-provider-cancel").handlers.click();
  await f.runTimers();
  assert.equal(f.reads.length, reads + 1, "closing the form catches up once");
  assert.deepEqual(accessLabels(f), ["End hosted approval", "Disconnect"]);

  const card = f.node("#ai-provider-instances").children[0];
  const end = accessControls(f).find(node => node.textContent === "End hosted approval");
  const release = f.hold();
  const ending = end.handlers.click();
  Object.assign(venice, ENDED);
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  await f.runTimers();
  assert.equal(f.reads.length, reads + 1, "no read while End is in flight");
  assert.equal(f.node("#ai-provider-instances").children[0], card, "the card End acts on is not rebuilt");
  assert.equal(end.disabled, true);
  release();
  await ending;
  await f.runTimers();
  assert.deepEqual(f.revoked, [venice.id]);
  assert.equal(f.reads.length, reads + 3, "End reads once, then the held Inbox event reads once");
  assert.deepEqual(accessLabels(f), ["Disconnect"]);
});

test("a key the provider rejects is not kept staged; a check waiting for Inbox keeps its key behind Close", async () => {
  const f = fixture();
  f.rejectKey();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-key").value = "test";
  await f.node("#ai-provider-validate").handlers.click();
  assert.equal(f.messages.at(-1), "The provider rejected this key.");
  assert.equal(f.stateNode.dataset.tone, "error");
  assert.deepEqual(f.discarded, [f.attempts[0].id], "the rejected key is discarded through the staged-key path");
  assert.equal(f.node("#ai-provider-form").hidden, false, "the form stays open for another key");
  assert.equal(f.node("#ai-provider-cancel").textContent, "Cancel");
  assert.equal(f.node("#ai-provider-kind").disabled, false, "the next key check starts a new connection");
  await f.node("#ai-provider-validate").handlers.click();
  assert.notEqual(f.attempts[1].id, f.attempts[0].id);

  const g = fixture();
  g.pending();
  await new Promise(setImmediate);
  g.node("#ai-provider-add").handlers.click();
  await g.node("#ai-provider-validate").handlers.click();
  assert.equal(g.messages.at(-1), "Approve this connection in Inbox, then check the key again.");
  assert.deepEqual(g.discarded, []);
  assert.equal(g.node("#ai-provider-cancel").textContent, "Close");
});

test("a key the provider rejects while editing a saved connection is discarded; Save with a blank field cannot send it", async () => {
  const saved = { ...veniceCard(), ...APPROVED, provider: "openrouter", processor_label: "OpenRouter" };
  const f = fixture([saved]);
  await new Promise(setImmediate);
  f.node("#ai-provider-instances").children[0].children[2].children.find(node => node.textContent === "Edit").handlers.click();
  f.rejectKey();
  f.node("#ai-provider-key").value = "rejected-key";
  await f.node("#ai-provider-validate").handlers.click();
  assert.equal(f.messages.at(-1), "The provider rejected this key.");
  assert.deepEqual(f.discarded, [saved.id]);
  assert.deepEqual(f.staged(), []);
  assert.equal(f.node("#ai-provider-cancel").textContent, "Cancel");
  f.node("#ai-provider-key").value = "";
  f.activate();
  await f.node("#ai-provider-save").handlers.click();
  const save = f.attempts.at(-1);
  assert.equal(save.id, saved.id, "Edit keeps its saved connection");
  assert.equal(save.api_key, "");
  assert.deepEqual(f.staged(), [], "no rejected key is left for a blank-field Save to send");
});

test("a blank-field check of the saved key that the provider rejects removes nothing", async () => {
  const saved = { ...veniceCard(), ...APPROVED, provider: "openrouter", processor_label: "OpenRouter" };
  const f = fixture([saved]);
  await new Promise(setImmediate);
  f.node("#ai-provider-instances").children[0].children[2].children.find(node => node.textContent === "Edit").handlers.click();
  f.rejectKey();
  await f.node("#ai-provider-validate").handlers.click();
  assert.deepEqual(f.discarded, []);
  assert.equal(f.messages.at(-1), "The provider rejected this key.");
  assert.equal(f.stateNode.dataset.tone, "error");
});

test("a rejected key that cannot be removed is reported and stays on its card", async () => {
  const f = fixture();
  f.rejectKey();
  f.failDiscard();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-key").value = "test";
  await f.node("#ai-provider-validate").handlers.click();
  const id = f.attempts[0].id;
  assert.equal(f.messages.at(-1), "The rejected key could not be removed. Select Close, then Discard staged key on its card.");
  assert.equal(f.stateNode.dataset.tone, "error");
  assert.equal(f.node("#ai-provider-cancel").textContent, "Close", "the form keeps the staged connection");
  assert.equal(f.node("#ai-provider-kind").disabled, true);
  f.node("#ai-provider-cancel").handlers.click();
  const card = f.node("#ai-provider-instances").children[0];
  assert.equal(card.children[0].textContent, "openrouter · Key check needed");
  assert.equal(card.children[2].textContent, "Discard staged key");
  assert.deepEqual(f.staged().map(entry => entry.id), [id]);
});

test("a rejected key that cannot be removed while status cannot load points to a Home reload", async () => {
  const f = fixture();
  await new Promise(setImmediate);
  f.rejectKey();
  f.failDiscard();
  await new Promise(setImmediate);
  f.node("#ai-provider-add").handlers.click();
  f.node("#ai-provider-key").value = "test";
  f.failReads();
  await f.node("#ai-provider-validate").handlers.click();
  assert.equal(f.messages.at(-1), "The rejected key could not be removed. Reload Home, then select Discard staged key on its card.");
  assert.equal(f.stateNode.dataset.tone, "error");
  assert.equal(f.node("#ai-provider-cancel").textContent, "Cancel", "the shown status has no staged card yet");
  assert.deepEqual(f.staged().map(entry => entry.id), [f.attempts[0].id]);
});

test("a live refresh that changes the cards clears an earlier success line; a neutral line stays", async () => {
  const venice = veniceCard();
  const stagedId = `model:hosted-${"d".repeat(32)}`;
  const f = fixture([venice], false, [{ id: stagedId, provider: "openrouter", has_saved_model: false }]);
  await new Promise(setImmediate);
  const stagedCard = f.node("#ai-provider-instances").children[1];
  await stagedCard.children[2].handlers.click();
  assert.equal(f.messages.at(-1), "Staged key removed.");
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  await f.runTimers();
  assert.equal(f.messages.at(-1), "Staged key removed.", "an unchanged card list keeps the line");
  Object.assign(venice, APPROVED);
  f.message({ source: f.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  await f.runTimers();
  assert.deepEqual(accessLabels(f), ["End hosted approval", "Disconnect"]);
  assert.equal(f.messages.at(-1), "", "the success line no longer describes the cards");

  const other = { ...veniceCard(), ...APPROVED };
  const g = fixture([other]);
  await new Promise(setImmediate);
  await accessControls(g).find(node => node.textContent === "End hosted approval").handlers.click();
  const ended = "Hosted approval ended. A later request needs Inbox review again.";
  assert.equal(g.messages.at(-1), ended);
  Object.assign(other, ENDED, { egress_approval_state: "pending" });
  g.message({ source: g.top, origin: HOME_ORIGIN, data: INBOX_CHANGED });
  await g.runTimers();
  assert.equal(g.reads.length, 3, "the Inbox request changed the card");
  assert.deepEqual(accessLabels(g), ["End hosted approval", "Disconnect"]);
  assert.equal(g.messages.at(-1), ended, "a neutral line stays");
});

test("hosted handoff replaces the previous selection with the exact requested offer", () => {
  const entry = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/assistant/browser/home-agent.js", import.meta.url), "utf8"));
  const apply = entry.slice(entry.indexOf("function applyLaunchQuery("), entry.indexOf("function raiseRoom("));
  let selected = "model:previous";
  let saves = 0;
  const context = vm.createContext({
    validModelCid: () => false,
    selectLiveOffer: id => { selected = id; },
    scheduleAgentWorkspacePersist: () => saves++,
    selectSession: () => {}, window: {},
  });
  vm.runInContext(`${apply}\napplyLaunchQuery({ offer_id: "model:requested" });`, context);
  assert.equal(selected, "model:requested");
  assert.equal(saves, 1);
  vm.runInContext('applyLaunchQuery({ offer_id: "model:unavailable" });', context);
  assert.equal(selected, "model:unavailable");
});

const updateFunctions = source.slice(source.indexOf("function configureRuntimeUpdate() {"), source.indexOf("function readQueryParam("));
const settleUpdateTasks = () => new Promise(resolve => setImmediate(resolve));

function updateFixture(overrides = {}) {
  const fields = new Map(), hiddenFields = new Map(), timers = new Map(), listeners = new Map();
  const posts = [], approvals = [];
  let timerId = 0, now = 0;
  const button = { hidden: true, disabled: true, addEventListener(type, handler) { this[type] = handler; } };
  const panel = { hidden: true }, status = { textContent: "" }, top = {};
  const context = vm.createContext({
    AbortController,
    runtimeUpdateNode: panel, runtimeUpdateButton: button, runtimeUpdateStatusNode: status, runtimeUpdateProgressNode: null,
    runtimeUpdate: undefined, runtimeUpdatePending: null, runtimeUpdateBusy: false, sourceChannelBusy: false, sourceChannelChoice: null,
    runtimeUpdateActive: true, runtimeUpdateTimer: 0, runtimeUpdateReconnects: 0,
    runtimeUpdateRequests: new Set(), runtimeUpdateInProgressSeen: false, runtimeUpdateReleasedRequestIds: [], runtimeUpdateFeedback: "", runtimeUpdateSilent: "", offerRetry() {},
    RUNTIME_UPDATE_RESTART_TEXT: source.match(/RUNTIME_UPDATE_RESTART_TEXT = "([^"]+)"/)?.[1],
    RUNTIME_UPDATE_RESTART_POLLS: Number(source.match(/RUNTIME_UPDATE_RESTART_POLLS = (\d+)/)?.[1]),
    systemSummaryInFlight: null, choices: 0, currentAppearance: null, homeParentOrigin: "https://home.example",
    document: { hidden: false, addEventListener: (type, handler) => listeners.set(`document:${type}`, handler) },
    window: {
      top, crypto: { randomUUID },
      addEventListener: (type, handler) => listeners.set(type, handler),
      setTimeout: (handler, delay) => { timers.set(++timerId, { handler, delay, due: now + delay }); return timerId; },
      clearTimeout: id => timers.delete(id),
      location: { reloads: 0, reload() { this.reloads += 1; } },
      performance: overrides.performance,
    },
    readText: value => typeof value === "string" ? value.trim() : "",
    setTextFields: (field, value) => fields.set(field, value),
    setHiddenFields: (field, value) => hiddenFields.set(field, value),
    setUpdateNotes: items => fields.set("update-changes", items.map(item => item.text).join("\n")),
    shellHeaders: extra => ({ "x-elastos-home-token": "system-token", ...extra }),
    requestPasskeyStepUp: async (operation, intent) => { approvals.push({ operation, intent: JSON.parse(JSON.stringify(intent)) }); return "approved-exact-choice"; },
    fetchJson: async (url, init) => {
      posts.push({ url, ...init });
      return init.method === "POST" ? { id: JSON.parse(init.body).request_id, phase: "queued" } : {};
    },
    refreshSystemSummary: async () => {},
    ...overrides,
  });
  vm.runInContext(updateFunctions, context);
  const offer = {
    configured: true, available: true, can_apply: true, source_name: "publisher",
    channel: "stable", publisher: "did:key:verified", publisher_did: "did:key:verified",
    current_version: "1.0.0", new_version: "1.1.0", head_cid: "head-exact", release_cid: "release-exact",
    changes: ["A signed change.", "Another signed change."], controller: { phase: "ready", id: null },
  };
  context.configureRuntimeUpdate();
  context.renderRuntimeUpdate(offer);
  const advance = async ms => {
    const target = now + ms;
    for (;;) {
      const next = [...timers].filter(([, timer]) => timer.due <= target).sort((a, b) => a[1].due - b[1].due)[0];
      if (!next) break;
      timers.delete(next[0]);
      now = next[1].due;
      await next[1].handler();
      await Promise.resolve();
    }
    now = target;
  };
  return { context, offer, button, panel, status, fields, hiddenFields, timers, listeners, posts, approvals, top, advance };
}

test("Home update requires a verified complete offer and a controller that can apply", () => {
  const f = updateFixture();
  assert.equal(f.button.hidden, false);
  assert.equal(f.fields.get("update-heading"), "Update to ElastOS 1.1.0");
  assert.equal(f.fields.get("update-publisher"), "did:key:verified");
  assert.equal(f.fields.get("update-changes"), "A signed change.\nAnother signed change.");
  for (const refusal of [null, { configured: false }, { available: false }, { can_apply: false },
    { configured: "true" }, { publisher_did: "" }, { release_cid: "" }, { controller: null }, { controller: { phase: "restarting" } }]) {
    f.context.renderRuntimeUpdate(refusal === null ? null : { ...f.offer, ...refusal });
    assert.equal(f.button.hidden, true, JSON.stringify(refusal));
    assert.equal(f.button.disabled, true);
  }
  for (const phase of ["ready", "updated", "restored", "failed"]) {
    f.context.renderRuntimeUpdate({ ...f.offer, controller: { phase } });
    assert.equal(f.button.hidden, false, phase);
  }
  f.context.renderRuntimeUpdate({ ...f.offer, changes: [] });
  assert.equal(f.fields.get("update-changes"), "");
  f.context.renderRuntimeUpdate({ ...f.offer, available: false, message: "Home is up to date." });
  assert.equal(f.hiddenFields.get("update-changes"), true);
  assert.equal(f.status.textContent, "Home is up to date.");
  f.context.renderRuntimeUpdate({ configured: true, available: false, can_apply: false,
    controller: { phase: "restarting", current_version: "1.0.0", new_version: "1.1.0" } });
  assert.equal(f.hiddenFields.get("update-offer"), false, "reopened System keeps durable progress versions");
  assert.equal(f.fields.get("update-heading"), "Updating to ElastOS 1.1.0");
  assert.equal(f.hiddenFields.get("update-publisher-row"), true, "progress does not invent a publisher");
  f.context.renderRuntimeUpdate(null);
  assert.equal(f.timers.size, 0, "source Home without an installed controller has no update polling");
});

test("Home update heading follows the real target through active and inactive states", () => {
  const f = updateFixture();
  for (const phase of ["staging", "downloading", "verifying", "restarting"]) {
    f.context.renderRuntimeUpdate({ configured: true, available: false,
      controller: { phase, new_version: "2.0.2" } });
    assert.equal(f.fields.get("update-heading"), "Updating to ElastOS 2.0.2", phase);
  }
  f.context.renderRuntimeUpdate({ ...f.offer, new_version: "2.1.0",
    controller: { phase: "downloading", new_version: "2.0.2" } });
  assert.equal(f.fields.get("update-heading"), "Updating to ElastOS 2.0.2", "active controller owns the target");
  f.context.renderRuntimeUpdate({ ...f.offer, new_version: "2.1.0-rc.3" });
  assert.equal(f.fields.get("update-heading"), "Update to ElastOS 2.1.0-rc.3");
  for (const phase of ["ready", "updated", "restored", "failed"]) {
    const inactive = updateFixture();
    inactive.context.renderRuntimeUpdate({ configured: true, available: false, controller: { phase } });
    assert.equal(inactive.fields.get("update-heading"), "ElastOS update", phase);
  }
});

test("update notes draw as text lists under headings without Markdown marks", () => {
  const f = updateFixture();
  const items = f.context.updateNoteItems([
    "### Security", "- Run `elastos update` from **System**.", "See [the guide](https://example.com/a_(b)).",
    "*Also* _this_ keeps snake_case and 2 * 3.", "", "  ", 7, "# ", "Plain line.", "### Fixed", "Another line.",
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(items)), [
    { heading: true, text: "Security" },
    { heading: false, text: "Run elastos update from System." },
    { heading: false, text: "See the guide." },
    { heading: false, text: "Also this keeps snake_case and 2 * 3." },
    { heading: false, text: "Plain line." },
    { heading: true, text: "Fixed" },
    { heading: false, text: "Another line." },
  ]);
  assert.equal(f.context.updateNoteItems(Array(40).fill("Note.")).length, 32);
  assert.deepEqual(JSON.parse(JSON.stringify(f.context.updateNoteItems("Not a list."))), []);

  const element = tag => ({ tag, className: "", children: [], text: "",
    set textContent(value) { this.children = []; this.text = value; },
    get textContent() { return this.text + this.children.map(child => child.textContent).join(""); },
    append(child) { this.children.push(child); },
    replaceChildren() { this.children = []; this.text = ""; } });
  const node = element("div");
  const draw = vm.createContext({ document: { querySelectorAll: () => [node], createElement: element } });
  vm.runInContext(source.slice(source.indexOf("function setUpdateNotes("), source.indexOf("function setHiddenFields(")), draw);
  draw.setUpdateNotes(items);
  const shape = child => child.tag === "ul" ? { ul: child.children.map(entry => entry.textContent) }
    : { [child.tag]: child.textContent, className: child.className };
  assert.deepEqual(node.children.map(shape), [
    { h4: "Security", className: "runtime-update-changes-heading" },
    { ul: ["Run elastos update from System.", "See the guide.", "Also this keeps snake_case and 2 * 3.", "Plain line."] },
    { h4: "Fixed", className: "runtime-update-changes-heading" },
    { ul: ["Another line."] },
  ]);
  draw.setUpdateNotes([]);
  assert.equal(node.textContent, "Publisher has not supplied change notes.");
  assert.equal(node.children.length, 0);
});

test("guest System summary keeps update controls and discovery polling hidden", async () => {
  const f = updateFixture();
  f.context.renderRuntimeUpdate(null);
  assert.equal(f.panel.hidden, true);
  assert.equal(f.button.hidden, true);
  assert.equal(f.button.disabled, true);
  await f.context.onRuntimeUpdateApply();
  await f.advance(60_000);
  assert.equal(f.approvals.length, 0);
  assert.equal(f.posts.length, 0);
  assert.equal(f.timers.size, 0);
});

test("Home update heading waits for passkey approval and stays an offer after cancellation", async () => {
  for (const approved of [false, true]) {
    let resolveApproval, rejectApproval;
    const f = updateFixture({ requestPasskeyStepUp: () => new Promise((resolve, reject) => {
      resolveApproval = resolve; rejectApproval = reject;
    }) });
    const applying = f.context.onRuntimeUpdateApply();
    assert.equal(f.fields.get("update-heading"), "Update to ElastOS 1.1.0", "passkey prompt is an offer");
    f.context.renderRuntimeUpdate({ ...f.offer, controller: { phase: "downloading", id: "another-page", new_version: "9.0.0" } });
    assert.equal(f.fields.get("update-heading"), "Update to ElastOS 1.1.0", "polling cannot approve this page's choice");
    f.context.renderRuntimeUpdate(f.offer);
    if (approved) resolveApproval("approved");
    else rejectApproval(new Error("passkey cancelled"));
    await applying;
    assert.equal(f.fields.get("update-heading"), approved ? "Updating to ElastOS 1.1.0" : "Update to ElastOS 1.1.0");
    assert.equal(f.posts.length, approved ? 1 : 0);
  }
});

test("Home update keeps the last good progress through transient and older polls", () => {
  const f = updateFixture();
  const active = { ...f.offer, controller: { id: "one", phase: "downloading",
    completed_bytes: 750, total_bytes: 1000 } };
  f.context.renderRuntimeUpdate(active);
  for (const counters of [{ completed_bytes: 0, total_bytes: null }, { completed_bytes: 250, total_bytes: 1000 }]) {
    f.context.renderRuntimeUpdate({ ...active, controller: { ...active.controller, ...counters } });
    assert.equal(f.context.runtimeUpdate.controller.completed_bytes, 750);
    assert.equal(f.context.runtimeUpdate.controller.total_bytes, counters.total_bytes);
  }
  f.context.renderRuntimeUpdate({ ...active, controller: { ...active.controller, completed_bytes: 800 } });
  assert.equal(f.context.runtimeUpdate.controller.completed_bytes, 800);
  f.context.renderRuntimeUpdate({ ...active, controller: { ...active.controller, id: "two", completed_bytes: 0, total_bytes: null } });
  assert.equal(f.context.runtimeUpdate.controller.completed_bytes, 0, "a different request starts fresh");
  assert.equal(f.context.runtimeUpdate.controller.total_bytes, null);
});

test("Home update freezes one exact passkey intent and retries a lost response with identical bytes", async () => {
  let approve;
  let attempt = 0;
  const f = updateFixture({ requestPasskeyStepUp: (operation, intent) => {
    f.approvals.push({ operation, intent: JSON.parse(JSON.stringify(intent)) });
    return new Promise(resolve => { approve = resolve; });
  } });
  f.context.fetchJson = async (url, init) => {
    f.posts.push({ url, ...init });
    if (++attempt === 1) throw new TypeError("response lost");
    return { id: JSON.parse(init.body).request_id, phase: "queued" };
  };
  const apply = f.context.onRuntimeUpdateApply();
  await f.context.onRuntimeUpdateApply();
  assert.equal(f.approvals.length, 1);
  assert.equal(f.posts.length, 0, "approval precedes mutation");
  assert.equal(f.button.disabled, true);
  f.context.renderRuntimeUpdate({ ...f.offer, new_version: "1.2.0", release_cid: "later-release" });
  approve("approved-exact-choice");
  await apply;
  assert.equal(f.posts.length, 2);
  assert.equal(f.posts[0].url, "/api/apps/system/summary");
  assert.equal(f.posts[0].method, "POST");
  assert.equal(f.posts[0].body, f.posts[1].body);
  assert.equal(f.approvals[0].operation, "system.update.apply");
  const intent = f.approvals[0].intent;
  assert.match(intent.request_id, /^[a-f0-9]{32}$/);
  assert.deepEqual(Object.keys(intent).sort(), ["action", "request_id", "source_name", "channel", "publisher_did", "current_version", "new_version", "head_cid", "release_cid"].sort());
  assert.deepEqual(JSON.parse(f.posts[0].body), { ...intent, step_up_token: "approved-exact-choice" });
  assert.equal(intent.release_cid, "release-exact");
  assert.equal(intent.new_version, "1.1.0");
  assert.equal(f.fields.get("update-heading"), "Updating to ElastOS 1.1.0", "progress retains the approved choice");
  await f.context.onRuntimeUpdateApply();
  assert.equal(f.approvals.length, 1, "queued choice has one action");
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { phase: "updated", id: "another-choice", message: "Other result" } });
  assert(f.context.runtimeUpdatePending, "another request result cannot retire this choice");
  f.context.renderRuntimeUpdate({ ...f.offer, available: false, controller: { phase: "updated", id: intent.request_id, message: "Home is up to date." } });
  assert.equal(f.context.runtimeUpdatePending, null);
  assert.equal(f.status.textContent, "Home is up to date.");
  assert.equal(f.context.window.location.reloads, 1, "the finished update loads the new System");
});

test("System reloaded by its update says to reload Home; opened again it does not", () => {
  const navigation = type => ({ performance: { getEntriesByType: kind => kind === "navigation" ? [{ type }] : [] } });
  const updated = { phase: "updated", id: "a".repeat(32), new_version: "1.1.0", message: "Home is up to date." };
  const reloaded = updateFixture(navigation("reload"));
  reloaded.context.renderRuntimeUpdate({ ...reloaded.offer, available: false, current_version: "1.1.0", controller: updated });
  assert.equal(reloaded.status.textContent, "Updated to 1.1.0. Reload Home to finish.");
  assert.equal(reloaded.context.window.location.reloads, 0, "System never reloads Home or itself for it");
  for (const [overrides, controller, text] of [
    [navigation("navigate"), updated, "Home is up to date."],
    [{}, updated, "Home is up to date."],
    [navigation("reload"), { ...updated, phase: "restored", message: "The previous Runtime is ready." }, "The previous Runtime is ready."],
    [navigation("reload"), { ...updated, phase: "failed", message: "The update failed." }, "The update failed."],
  ]) {
    const f = updateFixture(overrides);
    f.context.renderRuntimeUpdate({ ...f.offer, available: false, message: "Home is up to date.", controller });
    assert.equal(f.status.textContent, text, controller.phase);
  }
});

test("the card says what Home finds now, and why an update did not work only for that release", () => {
  const offered = "An update is available. Home will restart after your approval.";
  const refused = "The downloaded update did not match what the publisher signed. Your current version is unchanged. Select Update again.";
  const failed = "Could not check for updates. Check that the computer that runs Home is online.";
  const [worked, stopped, back] = [["updated", "Home is up to date."], ["failed", refused], ["restored", "The previous Runtime is ready."]];
  for (const [[phase, ended], version, now, text] of [
    // Home has been running since an update that worked. How that one ended is no news.
    [worked, "1.0.0", { message: offered }, offered], [worked, "1.0.0", { can_apply: false, message: failed }, failed], [worked, "1.0.0", {}, offered],
    [worked, "1.0.0", { available: false, message: "Checking for updates." }, "Checking for updates."],
    [worked, "1.0.0", { available: false, message: failed }, failed],
    [worked, "1.0.0", { available: false, message: "Home is up to date." }, "Home is up to date."],
    // Another release than the one that did not work.
    [stopped, "1.0.1", { message: offered }, offered], [back, "1.0.1", { message: offered }, offered],
    // The same release, or an updater that does not say which one it was.
    [stopped, "1.1.0", { message: offered }, refused], [back, "1.1.0", { message: offered }, "The previous Runtime is ready."],
    [stopped, undefined, { message: offered }, refused], [stopped, "1.1.0", { available: false, message: "Checking for updates." }, refused],
  ]) {
    const f = updateFixture();
    f.context.renderRuntimeUpdate({ ...f.offer, ...now, controller: { phase, new_version: version, id: "a".repeat(32), message: ended } });
    assert.equal(f.fields.get("update-heading"), now.available === false ? "ElastOS update" : "Update to ElastOS 1.1.0");
    assert.equal(f.status.textContent, text, `${phase} ${version}, ${JSON.stringify(now)}`);
    assert.equal(f.button.hidden, now.available === false || now.can_apply === false, "a known offer waits for an answer");
  }
});

test("why an update did not work goes when another release of the same version is offered", () => {
  const offered = "An update is available. Home will restart after your approval.";
  const ended = "ElastOS 1.1.0 needs the install command once; this Home cannot apply it itself.";
  const id = "a".repeat(32), later = "b".repeat(32);
  for (const phase of ["failed", "restored"]) {
    for (const [last_approved, now, text] of [
      [{ id, release_cid: "release-exact" }, {}, ended],
      [{ id, release_cid: "release-before" }, {}, offered],
      // The publisher signed the same release again.
      [{ id, release_cid: "release-exact" }, { head_cid: "head-later" }, ended],
      // The owner approved an update after that one, and it did not begin.
      [{ id: later, release_cid: "release-exact" }, {}, offered],
      // Home does not know which release it was, or offers nothing now.
      [null, {}, ended], [{ id }, {}, ended],
      [{ id, release_cid: "release-before" }, { available: false, message: "Checking for updates." }, ended],
    ]) {
      const f = updateFixture();
      f.context.renderRuntimeUpdate({ ...f.offer, message: offered, ...now, last_approved,
        controller: { phase, new_version: "1.1.0", id, message: ended } });
      assert.equal(f.status.textContent, text, `${phase}, ${JSON.stringify([last_approved, now])}`);
    }
  }
});

test("Home update releases an ambiguous submission after bounded progress recovery", async () => {
  for (const status of [undefined, 503]) {
    const f = updateFixture();
    const bodies = [];
    f.context.fetchJson = async (_url, init) => {
      bodies.push(init.body);
      const error = new TypeError("connection closed"); error.status = status; throw error;
    };
    await f.context.onRuntimeUpdateApply();
    assert.equal(f.context.runtimeUpdatePending, null, "a POST without queue confirmation releases its local choice");
    assert.equal(bodies.length, 2);
    assert.equal(bodies[0], bodies[1]);
    assert.equal(f.button.disabled, false);
    assert.match(f.status.textContent, /did not confirm/);
    assert.match(f.status.textContent, /Select Update and restart Home again/);
    assert(!f.status.textContent.includes("restarting"));
    assert.equal(f.context.runtimeUpdateReleasedRequestIds.length, 1);
    const releasedId = f.context.runtimeUpdateReleasedRequestIds[0];
    f.context.renderRuntimeUpdate({
      ...f.offer,
      controller: { phase: "updated", id: "an-earlier-update", message: "Earlier update result." },
    });
    assert.equal(f.context.window.location.reloads, 0);
    assert.match(f.status.textContent, /did not confirm/);
    f.context.renderRuntimeUpdate({
      ...f.offer,
      available: false,
      controller: { phase: "updated", id: releasedId, message: "The released update finished." },
    });
    assert.equal(f.context.runtimeUpdateReleasedRequestIds.length, 0);
    assert.equal(f.context.window.location.reloads, 1);
  }
  const gaveUp = updateFixture();
  await gaveUp.context.onRuntimeUpdateApply();
  assert.equal(gaveUp.context.runtimeUpdatePending.dispatched, true);
  gaveUp.context.runtimeUpdatePending.polls = gaveUp.context.runtimeUpdatePollLimit() - 1;
  const before = gaveUp.timers.size;
  await gaveUp.context.pollRuntimeUpdate();
  assert.equal(gaveUp.timers.size, before, "GaveUp returns to normal offer polling");
  assert.equal(gaveUp.context.runtimeUpdatePending, null, "GaveUp no longer blocks a new update");
  assert.equal(gaveUp.button.disabled, false);
  assert.match(gaveUp.status.textContent, /has not completed/);
  assert.match(gaveUp.status.textContent, /Open This Home from Search again/);
  for (const phase of ["updated", "restored"]) {
    const stale = updateFixture();
    await stale.context.onRuntimeUpdateApply();
    stale.context.renderRuntimeUpdate({
      ...stale.offer,
      controller: { phase, id: "an-earlier-update", message: "Earlier update result." },
    });
    assert.equal(stale.context.window.location.reloads, 0);
    stale.context.runtimeUpdatePending.polls = stale.context.runtimeUpdatePollLimit() - 1;
    await stale.context.pollRuntimeUpdate();
    assert.equal(stale.context.runtimeUpdatePending, null, phase);
    assert.equal(stale.context.runtimeUpdateInProgressSeen, false, phase);
    assert.equal(stale.context.runtimeUpdateReleasedRequestIds.length, 1, phase);
    assert.match(stale.context.runtimeUpdateReleasedRequestIds[0], /^[a-f0-9]{32}$/, phase);
    assert.equal(stale.context.window.location.reloads, 0, `${phase} from an earlier request cannot reload System after GaveUp`);
    assert.equal(stale.button.disabled, false, phase);
    assert.match(stale.status.textContent, /has not completed/, phase);
    const releasedId = stale.context.runtimeUpdateReleasedRequestIds[0];
    stale.context.renderRuntimeUpdate({
      ...stale.offer,
      available: false,
      controller: { phase, id: releasedId, message: "The released update finished." },
    });
    assert.equal(stale.context.runtimeUpdateReleasedRequestIds.length, 0, phase);
    assert.equal(stale.context.window.location.reloads, 1, `${phase} for the released request reloads System`);
  }
});

test("Home update cancellation and definitive refusal each allow a fresh approved choice", async () => {
  const f = updateFixture({ requestPasskeyStepUp: async () => { throw new Error("passkey cancelled"); } });
  await f.context.onRuntimeUpdateApply();
  assert.equal(f.posts.length, 0);
  assert.equal(f.context.runtimeUpdatePending, null);
  f.context.requestPasskeyStepUp = async (operation, intent) => { f.approvals.push({ operation, intent }); return "approved"; };
  f.context.fetchJson = async () => { const error = new Error("private failure detail"); error.status = 409; throw error; };
  await f.context.onRuntimeUpdateApply();
  const first = f.approvals[0].intent.request_id;
  assert.equal(f.context.runtimeUpdatePending, null);
  assert(!f.status.textContent.includes("private"));
  await f.context.onRuntimeUpdateApply();
  assert.notEqual(f.approvals[1].intent.request_id, first);
});

test("slow Carrier admission stays neutral beyond thirty seconds and can still refuse the choice", async () => {
  const f = updateFixture();
  let refuse;
  f.context.fetchJson = (_url, init) => {
    f.posts.push(init);
    return new Promise((_resolve, reject) => { refuse = reject; });
  };
  const applying = f.context.onRuntimeUpdateApply();
  await Promise.resolve();
  await f.advance(35_000);
  assert.equal(f.posts.length, 1, "slow admission retains one submission");
  assert.equal(f.posts[0].signal.aborted, false);
  assert([...f.timers.values()].some(timer => timer.delay === 60_000));
  assert.equal(f.context.runtimeUpdatePending.dispatched, false);
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { id: "another-request", phase: "restarting" } });
  assert.match(f.status.textContent, /Checking the update with Home/);
  assert(!f.status.textContent.includes("restarting"), "another controller request cannot prove this restart");
  const error = new Error("signed choice refused"); error.status = 409;
  refuse(error);
  await applying;
  assert.equal(f.posts.length, 1, "a definite refusal does not replay");
  assert.equal(f.context.runtimeUpdatePending, null);
  assert.equal(f.context.runtimeUpdateRequests.size, 0);
  assert.match(f.status.textContent, /could not start/);
  assert.equal(f.button.disabled, true, "the other active request controls action availability");
});

test("matching queue confirmation and controller state prove progress after slow admission", async () => {
  const f = updateFixture();
  let confirm;
  f.context.fetchJson = (_url, init) => {
    f.posts.push(init);
    return new Promise(resolve => { confirm = resolve; });
  };
  const applying = f.context.onRuntimeUpdateApply();
  await Promise.resolve();
  await f.advance(35_000);
  const id = f.context.runtimeUpdatePending.intent.request_id;
  confirm({ id, phase: "queued" });
  await applying;
  assert.equal(f.context.runtimeUpdatePending.dispatched, true);
  assert.match(f.status.textContent, /update is queued/);
  assert(!f.status.textContent.includes("restarting"));
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "staging" } });
  assert.match(f.status.textContent, /Checking the signed update/);
  f.context.refreshSystemSummary = async () => { throw new TypeError("response lost"); };
  await f.context.pollRuntimeUpdate();
  assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "restarting" } });
  assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
  await f.context.pollRuntimeUpdate();
  assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
});

test("only a matching queue reply confirms dispatch and an ambiguous deadline releases the exact retry", async () => {
  const f = updateFixture();
  f.context.fetchJson = async (_url, init) => {
    f.posts.push(init);
    return { id: "unrelated-request", phase: "queued" };
  };
  await f.context.onRuntimeUpdateApply();
  assert.equal(f.posts.length, 2);
  assert.equal(f.posts[0].body, f.posts[1].body);
  assert.equal(f.context.runtimeUpdatePending, null);
  assert.equal(f.button.disabled, false);
  assert.match(f.status.textContent, /did not confirm/);
  const g = updateFixture();
  g.context.fetchJson = (_url, init) => {
    g.posts.push(init);
    return new Promise((_resolve, reject) => {
      init.signal.addEventListener("abort", () => reject(new Error("admission deadline")));
    });
  };
  const applying = g.context.onRuntimeUpdateApply();
  await settleUpdateTasks();
  for (let attempt = 0; attempt < 2; attempt++) {
    const deadline = [...g.timers.values()].find(timer => timer.delay === 60_000);
    assert(deadline, "each exact submission has a sixty-second deadline");
    deadline.handler();
    await settleUpdateTasks();
  }
  await applying;
  assert.equal(g.posts.length, 2);
  assert.equal(g.posts[0].body, g.posts[1].body);
  assert.equal(g.approvals.length, 1);
  assert.equal(g.context.runtimeUpdateRequests.size, 0);
  assert.equal(g.context.runtimeUpdatePending, null);
  assert.equal(g.button.disabled, false);
  assert.match(g.status.textContent, /did not confirm/);
});

test("closing System aborts its owned submission and summary requests without a replay", async () => {
  const f = updateFixture();
  f.context.fetchJson = (_url, init) => {
    f.posts.push(init);
    return new Promise((_resolve, reject) => {
      init.signal.addEventListener("abort", () => reject(new Error("document closed")));
    });
  };
  const applying = f.context.onRuntimeUpdateApply();
  await settleUpdateTasks();
  const reading = f.context.fetchRuntimeUpdateJson({ headers: {} });
  const readClosed = assert.rejects(reading, /document closed/);
  assert.equal(f.context.runtimeUpdateRequests.size, 2);
  f.listeners.get("pagehide")();
  await Promise.all([applying, readClosed]);
  assert.equal(f.posts.length, 2, "one POST and one GET stop with their document");
  assert(f.posts.every(request => request.signal.aborted));
  assert.equal(f.context.runtimeUpdateRequests.size, 0);
  assert.equal(f.timers.size, 0, "request deadlines and polling timers are released");
  await f.context.pollRuntimeUpdate();
  assert.equal(f.posts.length, 2, "a stale poll cannot restart a closed document");
  const g = updateFixture({ requestPasskeyStepUp: () => new Promise(resolve => { g.approve = resolve; }) });
  const approving = g.context.onRuntimeUpdateApply();
  g.listeners.get("pagehide")();
  g.approve("approved");
  await approving;
  assert.equal(g.posts.length, 0, "late passkey approval cannot submit after page close");
});

test("Home update polling binds host messages, stops at auth refusal, and closes with its document", async () => {
  const f = updateFixture();
  const message = { type: "elastos:runtime-events", schema: "elastos.home.runtime-events/v1", events: [] };
  const timer = f.context.runtimeUpdateTimer;
  f.listeners.get("message")({ source: {}, origin: "https://home.example", data: message });
  assert.equal(f.context.runtimeUpdateTimer, timer);
  f.listeners.get("message")({ source: f.top, origin: "https://foreign.example", data: message });
  assert.equal(f.context.runtimeUpdateTimer, timer);
  f.listeners.get("message")({ source: f.top, origin: "https://home.example", data: message });
  assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 0);
  f.context.renderRuntimeUpdate({ ...f.offer, can_apply: false, controller: { phase: "ready" } });
  assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 5000);
  f.context.refreshSystemSummary = async () => { const error = new Error("expired"); error.status = 403; throw error; };
  f.timers.clear();
  await f.context.pollRuntimeUpdate();
  assert.equal(f.timers.size, 0);
  assert.match(f.status.textContent, /access has changed/);
  assert.equal(f.button.hidden, true);
  f.listeners.get("pagehide")();
  f.context.scheduleRuntimeUpdateRefresh();
  assert.equal(f.timers.size, 0);
});

test("System explains the restart wait, outlasts the controller restart budget, and reloads once when Home is back", async () => {
  for (const back of ["updated", "restored"]) {
    const f = updateFixture();
    await f.context.onRuntimeUpdateApply();
    const id = f.context.runtimeUpdatePending.intent.request_id;
    f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "restarting" } });
    assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
    assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 2000);
    f.context.refreshSystemSummary = async () => { throw new TypeError("connection refused"); };
    await f.advance(130_000);
    assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
    assert(f.timers.size > 0, "System still polls after the 120 s controller restart budget");
    assert.equal(f.context.window.location.reloads, 0);
    f.context.refreshSystemSummary = async () => f.context.renderRuntimeUpdate(
      { ...f.offer, available: false, controller: { id, phase: back, message: "Home is up to date." } });
    await f.advance(2_000);
    assert.equal(f.context.window.location.reloads, 1);
    assert.equal(f.timers.size, 0, "the reloading page stops polling");
    const fresh = updateFixture();
    fresh.context.renderRuntimeUpdate({ ...fresh.offer, controller: { id, phase: back, message: "Home is up to date." } });
    assert.equal(fresh.context.window.location.reloads, 0, "the reloaded page does not reload again");
  }
  const failed = updateFixture();
  await failed.context.onRuntimeUpdateApply();
  const id = failed.context.runtimeUpdatePending.intent.request_id;
  failed.context.renderRuntimeUpdate({ ...failed.offer, controller: { id, phase: "restarting" } });
  failed.context.renderRuntimeUpdate({ ...failed.offer, controller: { id, phase: "failed", message: "The update failed." } });
  assert.equal(failed.context.window.location.reloads, 0, "a failed update keeps the current page");
  assert.equal(failed.status.textContent, "The update failed.");
});

test("the restart gets the full polling budget however long the download took", async () => {
  const f = updateFixture();
  await f.context.onRuntimeUpdateApply();
  const id = f.context.runtimeUpdatePending.intent.request_id;
  f.context.refreshSystemSummary = async () => f.context.renderRuntimeUpdate(
    { ...f.offer, controller: { id, phase: "downloading", message: "Downloading the update." } });
  await f.advance(600_000);
  f.context.refreshSystemSummary = async () => { throw new TypeError("connection refused"); };
  await f.advance(130_000);
  assert(f.timers.size > 0, "a long download does not shorten the restart wait");
  assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.");
});

test("once an update is in progress, the update finishing or a session refusal reloads once; failed never does", async () => {
  const refused = () => { throw new TypeError("connection refused"); };
  const status = code => () => { const error = new Error("session"); error.status = code; throw error; };
  const back = (f, id, phase) => () => f.context.renderRuntimeUpdate(
    { ...f.offer, available: false, controller: { id, phase, message: "Home is up to date." } });
  for (const own of [true, false]) {
    for (const [seen, steps, reloads] of [
      ["downloading", f => [status(401)], 1],
      ["downloading", f => [status(403)], 1],
      ["verifying", (f, id) => [back(f, id, "updated")], 1],
      ["downloading", f => [refused, refused, status(401)], 1],
      ["restarting", (f, id) => [refused, back(f, id, "restored")], 1],
      ["staging", (f, id) => [back(f, id, "failed"), status(401)], 0],
    ]) {
      const f = updateFixture();
      let id = "another-tab-request";
      if (own) {
        await f.context.onRuntimeUpdateApply();
        id = f.context.runtimeUpdatePending.intent.request_id;
      }
      f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: seen } });
      const label = `${own ? "own" : "seen"} ${seen} -> ${steps(f, id).length} steps -> ${reloads}`;
      for (const step of steps(f, id)) {
        f.context.refreshSystemSummary = async () => step();
        f.timers.clear();
        await f.context.pollRuntimeUpdate();
        if (step === refused) assert.equal(f.status.textContent, "Restarting to finish the update. Home is usually back within two minutes.", label);
        if (step === refused) assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 2000, label);
      }
      assert.equal(f.context.window.location.reloads, reloads, label);
      if (reloads) assert.equal(f.timers.size, 0, label);
      f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "updated" } });
      await f.context.pollRuntimeUpdate();
      assert.equal(f.context.window.location.reloads, reloads, `at most one reload: ${label}`);
      assert.equal(f.posts.filter(post => post.method === "POST").length, own ? 1 : 0, `no resend: ${label}`);
    }
  }
  const fresh = updateFixture();
  fresh.context.refreshSystemSummary = async () => status(401)();
  await fresh.context.pollRuntimeUpdate();
  assert.match(fresh.status.textContent, /access has changed/, "a page that saw no update in progress keeps the dead-end message");
  fresh.context.renderRuntimeUpdate({ ...fresh.offer, controller: { id: "earlier", phase: "updated" } });
  assert.equal(fresh.context.window.location.reloads, 0, "nor does an earlier update's result reload it");
  const queued = updateFixture();
  await queued.context.onRuntimeUpdateApply();
  queued.context.renderRuntimeUpdate({ ...queued.offer, controller: { id: "earlier-update", phase: "updated" } });
  assert.equal(queued.context.window.location.reloads, 0, "an earlier update's result does not reload a queued request");
});

test("an auth refusal right after a restart reloads once instead of a dead end", async () => {
  const f = updateFixture();
  await f.context.onRuntimeUpdateApply();
  const id = f.context.runtimeUpdatePending.intent.request_id;
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "restarting" } });
  f.context.refreshSystemSummary = async () => { const error = new Error("session"); error.status = 401; throw error; };
  f.timers.clear();
  await f.context.pollRuntimeUpdate();
  assert.equal(f.context.window.location.reloads, 1);
  assert.equal(f.timers.size, 0);
  assert.equal(f.posts.filter(post => post.method === "POST").length, 1, "the reload replays no update request");
});

test("Home update summary refreshes share one bounded request", async () => {
  const f = updateFixture();
  let finish, reads = 0, communityReads = 0, presenceReads = 0;
  f.context.fetchJson = () => { reads++; return new Promise(resolve => { finish = resolve; }); };
  f.context.refreshCommunityMembership = async () => { communityReads++; };
  f.context.refreshCommunityPresence = async () => { presenceReads++; };
  const unavailable = [];
  f.context.showCommunityUnavailable = error => unavailable.push(error.message);
  f.context.renderSystemSummary = value => { f.context.renderRuntimeUpdate(value.runtime_update); };
  const refresh = source.slice(source.indexOf("async function refreshSystemSummary() {"), source.indexOf("async function fetchJson("));
  vm.runInContext(refresh, f.context);
  const first = f.context.refreshSystemSummary();
  const second = f.context.refreshSystemSummary();
  assert.equal(reads, 1);
  assert([...f.timers.values()].some(timer => timer.delay === 10_000));
  finish({ runtime_update: f.offer });
  await Promise.all([first, second]);
  assert.equal(communityReads, 1, "one shared summary refresh also reads current Community membership once");
  assert.equal(presenceReads, 1, "and the person's own Community choice once");
  assert.equal(f.context.systemSummaryInFlight, null);
  assert(![...f.timers.values()].some(timer => timer.delay === 10_000));
  f.context.fetchJson = (_url, init) => new Promise((_resolve, reject) => {
    init.signal.addEventListener("abort", () => reject(new Error("request deadline")));
  });
  const hung = f.context.refreshSystemSummary();
  const deadline = [...f.timers.values()].find(timer => timer.delay === 10_000);
  deadline.handler();
  await assert.rejects(hung, /request deadline/);
  assert.deepEqual(unavailable, ["request deadline"], "a failed summary shows Community as unavailable instead of hiding it");
  assert.equal(f.context.systemSummaryInFlight, null, "timed-out request releases the next refresh");
  assert(![...f.timers.values()].some(timer => timer.delay === 10_000));
});

test("System startup and recovery stay ready while the background Carrier check is pending or offline", async () => {
  const boot = source.slice(source.indexOf("async function boot() {"), source.indexOf("function configureHomeRecoverySave() {"));
  for (const checking of [true, false]) {
    const calls = [];
    const top = {};
    const context = vm.createContext({
      hasShellAccess: () => true,
      requestedSettingsTab: "account", readQueryParam: () => "", initialRecoveryState: null,
      signal: undefined, window: { parent: top, top, addEventListener() {} }, homeClipboard: { start: () => false },
      refreshSystemSummary: async () => {
        calls.push(checking ? "summary-checking" : "summary-offline");
      },
      refreshActiveShell: async () => calls.push("shell"),
      refreshAccountList: async () => calls.push("accounts"),
      refreshRecoveryStatus: async () => calls.push("recovery"),
      showChainNetworks: async () => calls.push("chains"),
    });
    for (const name of ["configureSettingsTabs", "configureSettingsSearch", "activateSettingsTab",
      "configureAppearanceEditor", "configureLanguageChoice", "configureGuestAccess", "configureCommunityMembership", "configureCommunityPresence",
      "configureAiProvider", "configurePasskeyAccess", "configureRecoveryAccess", "configurePassphrase", "configureChainAccess",
      "configureActiveShell", "configureTechnicalDetails", "configureDeviceDidCopy",
      "configureRuntimeUpdate", "configureHomeRecoverySave", "settingsAnswered"]) context[name] = () => {};
    let agentsBound = 0;
    context.document = {
      querySelector(selector) {
        assert.equal(selector, '.settings-content[data-settings="agents"].active');
        return null;
      },
    };
    context.bindAgents = (doc, request) => {
      agentsBound += 1;
      assert.equal(doc, context.document);
      assert.equal(typeof request, "function");
      return { load: async () => { calls.push("agents"); } };
    };
    context.fetchJson = () => { throw new Error("boot reached fetchJson"); };
    context.shellHeaders = () => { throw new Error("boot reached shellHeaders"); };
    context.requestPasskeyStepUp = () => { throw new Error("boot reached requestPasskeyStepUp"); };
    vm.runInContext(boot, context);
    await context.boot();
    await context.initialRecoveryState;
    assert.equal(agentsBound, 1);
    assert.equal(calls[0], "agents", "startup probes the agent list and does not wait on it");
    assert.deepEqual(calls, ["agents", checking ? "summary-checking" : "summary-offline",
      "shell", "accounts", "recovery", "chains"]);
  }
});

test("System shows matching download and verification progress while Home stays connected", async () => {
  const f = updateFixture();
  await f.context.onRuntimeUpdateApply();
  const id = f.context.runtimeUpdatePending.intent.request_id;
  for (const [phase, message] of [
    ["downloading", "Downloading the update. Home restarts when the update is ready."],
    ["verifying", "Verifying the update. Home restarts when the update is ready."],
  ]) {
    f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase, message } });
    assert.equal(f.status.textContent, message);
    assert.equal(f.context.runtimeUpdatePending.phase, phase);
    assert.equal(f.button.disabled, true);
    const reopened = updateFixture();
    reopened.context.renderRuntimeUpdate({ ...reopened.offer, controller: { id, phase, message } });
    assert.equal(reopened.status.textContent, message);
    assert.equal(reopened.button.disabled, true);
  }
  const message = "Home could not reach the update source. Your current version is unchanged. Check that the computer that runs Home is online, then select Update again.";
  f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "failed", message } });
  assert.equal(f.status.textContent, message);
  assert.equal(f.context.runtimeUpdatePending, null);
  assert.equal(f.button.disabled, false);
});

test("System cancellation explains the unchanged Home and keeps private errors out of update copy", async () => {
  for (const error of [Object.assign(new Error("private detail"), { name: "NotAllowedError" }),
    new Error("Passkey verification was cancelled."), new Error("The operation timed out or was not allowed."),
    new Error("You did not confirm with your passkey, so Home did not go on.")]) {
    const f = updateFixture({ requestPasskeyStepUp: async () => { throw error; } });
    await f.context.onRuntimeUpdateApply();
    assert.equal(f.status.textContent, "You cancelled the update. Home is unchanged.");
    assert.equal(f.posts.length, 0);
    assert.equal(f.button.disabled, false);
    // The next refresh (#392) keeps it readable; only the next Update replaces it.
    f.context.renderRuntimeUpdate(f.offer);
    assert.equal(f.status.textContent, "You cancelled the update. Home is unchanged.");
    f.context.requestPasskeyStepUp = () => new Promise(() => {});
    f.context.onRuntimeUpdateApply();
    assert.equal(f.status.textContent, "Verify your passkey to start the update.");
  }
  const f = updateFixture({ requestPasskeyStepUp: async () => { throw new Error("private signing path"); } });
  await f.context.onRuntimeUpdateApply();
  assert.match(f.status.textContent, /^Home could not start the update\./);
  assert.doesNotMatch(f.status.textContent, /refused|verification/);
  assert(!f.status.textContent.includes("private"));
});

test("System explains an unreachable source or another tab's update before queueing and allows a new choice", async () => {
  for (const [status, text] of [
    [424, "Home could not reach the update source. Your current version is unchanged. Check that the computer that runs Home is online, then select Update again."],
    [423, "Another update was started on this Home. Wait for it to finish, then check the update again."],
    [410, "This approval is no longer valid. Check for the update again and approve it once more."],
    [412, "Home has a passphrase now, so its updater needs a fresh start. Stop Home and start it again, then select Update."],
    [422, "The update could not start: the release was refused or verification failed. Select Update again."],
    // The cause is unknown, so no release and no signature is blamed.
    [409, "Home could not start the update. Your current version is unchanged. Check that the computer that runs Home has free disk space, then select Update again. Home's log has the reason."],
  ]) {
    const f = updateFixture();
    f.context.fetchJson = async (_url, init) => {
      f.posts.push(init);
      const error = new Error("private server detail"); error.status = status; throw error;
    };
    await f.context.onRuntimeUpdateApply();
    assert.equal(f.status.textContent, text);
    assert.equal(f.posts.length, 1, "a definite refusal is not resubmitted");
    assert.equal(f.context.runtimeUpdatePending, null);
    assert.equal(f.button.disabled, false);
    assert.equal(f.approvals.length, 1);
  }
});

test("version checks keep the restart wait intact and a timeout allows another try", async () => {
  const words = JSON.parse(readFileSync(new URL("../words/en/cli.json", import.meta.url), "utf8"));
  const f = updateFixture();
  await f.context.onRuntimeUpdateApply();
  const id = f.context.runtimeUpdatePending.intent.request_id;
  const checking = { id, phase: "verifying", message: words["cli.version_check_in_progress"] };
  const update = { ...f.offer, controller: checking };
  f.context.refreshSystemSummary = async () => f.context.renderRuntimeUpdate(update);
  for (let poll = 0; poll < 151; poll += 1) await f.context.pollRuntimeUpdate();
  assert.equal(f.context.runtimeUpdatePending.polls, 0);
  assert.equal(f.status.textContent, checking.message);
  assert.equal(f.button.disabled, true);
  const reopened = updateFixture();
  reopened.context.renderRuntimeUpdate(update);
  assert.equal(reopened.status.textContent, checking.message);
  const failed = { id, phase: "failed", message: words["cli.version_check_timed_out"] };
  for (const view of [f, reopened]) {
    view.context.renderRuntimeUpdate({ ...view.offer, controller: failed });
    assert.equal(view.status.textContent, failed.message);
    assert.equal(view.button.disabled, false);
  }
});

test("a slow update keeps polling while Home reports the approved download", async () => {
  const f = updateFixture();
  await f.context.onRuntimeUpdateApply();
  const id = f.context.runtimeUpdatePending.intent.request_id;
  const message = "Downloading the update. Home restarts when the update is ready.";
  f.context.refreshSystemSummary = async () => f.context.renderRuntimeUpdate({ ...f.offer, controller: { id, phase: "downloading", message } });
  for (let poll = 0; poll < 100; poll += 1) await f.context.pollRuntimeUpdate();
  assert.equal(f.status.textContent, message);
  assert.equal(f.context.runtimeUpdatePending.polls, 0);
  assert.equal(f.button.disabled, true);
});

function communityFixture(role = "admin") {
  const section = { hidden: true }, button = { disabled: true, textContent: "" };
  const fields = new Map(), hidden = new Map(), requests = [], timers = new Map();
  let nextTimer = 0;
  const context = vm.createContext({
    communitySection: section, communityButton: button,
    currentAccess: { role }, hasShellAccess: () => true,
    readText: value => typeof value === "string" ? value.trim() : "",
    setTextFields: (key, value) => fields.set(key, value),
    setHiddenFields: (key, value) => hidden.set(key, value),
    shellHeaders: value => value || {}, publicSystemError: (_, fallback) => fallback,
    AbortController, runtimeUpdateRequests: new Set(),
    window: { setTimeout: (handler, delay) => { const id = ++nextTimer; timers.set(id, { handler, delay }); return id; }, clearTimeout: id => timers.delete(id) },
    fetchJson: async (path, init) => {
      requests.push({ path, ...init });
      return { schema: "elastos.community-membership/v1", configured: true, joined: false, detail: "Left" };
    },
  });
  const start = source.indexOf("function renderCommunityMembership(");
  const end = source.indexOf("async function onGuestRegistrationChange", start);
  const fetchStart = source.indexOf("async function fetchRuntimeUpdateJson(");
  const fetchEnd = source.indexOf("async function onRuntimeUpdateApply(", fetchStart);
  vm.runInContext(`let communityMembership = null; let communityBusy = false; let choices = 0; let currentAppearance = null; ${source.slice(start, end)} ${source.slice(fetchStart, fetchEnd)}`, context);
  context.renderCommunityMembership({ schema: "elastos.community-membership/v1", configured: true, joined: true, detail: "Joined" });
  return { context, section, button, fields, hidden, requests, timers };
}

test("Community uses one owner request and a visible Rejoin control", async () => {
  const f = communityFixture();
  let finish;
  f.context.fetchJson = async (path, init) => {
    f.requests.push({ path, ...init });
    return new Promise(resolve => { finish = resolve; });
  };
  const pending = f.context.updateCommunityMembership();
  assert.equal(f.button.disabled, true);
  await f.context.updateCommunityMembership();
  assert.equal(f.requests.length, 1);
  assert.equal(f.requests[0].path, "/api/apps/system/community");
  assert.equal(JSON.parse(f.requests[0].body).joined, false);
  assert.equal([...f.timers.values()][0].delay, 10_000, "the local owner choice has a bounded response wait");
  finish({ schema: "elastos.community-membership/v1", configured: true, joined: false, detail: "Left" });
  await pending;
  assert.equal(f.button.textContent, "Rejoin Community");
  assert.equal(f.button.disabled, false);
  assert.equal(f.fields.get("community-detail"), "Left");
  assert.equal(f.section.hidden, false);
  assert.equal(f.timers.size, 0);
});

test("Community guests cannot dispatch and refused owner changes retain the last accepted state", async () => {
  const guest = communityFixture("guest");
  await guest.context.updateCommunityMembership();
  assert.equal(guest.requests.length, 0);
  assert.equal(guest.button.disabled, true);
  const owner = communityFixture();
  owner.context.fetchJson = async () => { throw new Error("request failed: 401"); };
  await owner.context.updateCommunityMembership();
  assert.equal(owner.button.textContent, "Leave Community");
  assert.equal(owner.button.disabled, false);
  assert.equal(owner.fields.get("community-detail"), "Joined");
  assert.equal(owner.hidden.get("community-status"), false);
});

test("Community load failure is visible when configured and stays hidden on a Home without Community", async () => {
  const none = communityFixture();
  none.context.renderCommunityMembership({ schema: "elastos.community-membership/v1", configured: false, joined: false });
  none.context.fetchJson = async () => { throw new Error("request failed: 500"); };
  await none.context.refreshCommunityMembership();
  none.context.showCommunityUnavailable(new Error("summary failed"));
  assert.equal(none.section.hidden, true, "a confirmed unconfigured Home stays hidden after a later failure");
  assert.equal(none.hidden.get("community-status"), undefined);

  const f = communityFixture();
  f.context.fetchJson = async () => { throw new Error("request failed: 500"); };
  await f.context.refreshCommunityMembership();
  assert.equal(f.section.hidden, false);
  assert.equal(f.hidden.get("community-status"), false);
  assert.equal(f.fields.get("community-status"), "Community setting is unavailable.");
  assert.equal(f.button.disabled, true);
});

test("Community missing configuration stays hidden and malformed state cannot enable its control", () => {
  const f = communityFixture();
  f.context.renderCommunityMembership({ schema: "elastos.community-membership/v1", configured: false, joined: false });
  assert.equal(f.section.hidden, true);
  assert.equal(f.button.disabled, true);
  assert.throws(() => f.context.renderCommunityMembership({ schema: "foreign", configured: true, joined: true }));
  assert.equal(f.button.disabled, true);
});

test("Show me in Community offers three modes, sets only the caller's own and reverts on refusal", async () => {
  let configured = true, joined = true, mode = "requested", refuse = false, unavailable = false, presenceReads = 0;
  const requests = [];
  const server = await startSystemFixtureServer({
    title: "Community presence",
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") { jsonResponse(response, makeSystemSummary(makeAppearanceRecord())); return true; }
      if (url.pathname === "/api/apps/system/community") { jsonResponse(response, { schema:"elastos.community-membership/v1", configured, joined }); return true; }
      if (url.pathname !== "/api/apps/system/community/presence") return false;
      presenceReads++;
      if (unavailable) { jsonResponse(response, {error:"Unavailable"}, 503); return true; }
      if (request.method === "POST") {
        let raw = ""; for await (const chunk of request) raw += chunk;
        requests.push({path:url.pathname, body:JSON.parse(raw)});
        if (refuse) { jsonResponse(response, {error:"Changed"}, 409); return true; }
        mode = JSON.parse(raw).mode;
      }
      jsonResponse(response, {schema:"elastos.community-presence/v1", configured, joined, community_presence:mode}); return true;
    },
  });
  const browser = await chromium.launch({headless:true});
  try {
    const page = await browser.newPage(); page.setDefaultTimeout(5000);
    async function open() {
      await page.goto(`${server.baseUrl}/fixture?settings=security`);
      const frame = await page.locator("#system-frame").elementHandle().then(h => h.contentFrame());
      await frame.waitForFunction(() => document.querySelector('[data-field="source-installed-version"]').textContent.length > 0);
      return frame;
    }
    let frame = await open();
    const checked = () => frame.locator('#community-presence [aria-checked="true"]').evaluateAll(nodes => nodes.map(node => node.dataset.presenceMode));
    await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="always"]').disabled);
    assert.deepEqual(await checked(), [], "an open request shows no choice");
    await frame.locator('[data-presence-mode="while_open"]').click();
    await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="while_open"]').disabled);
    assert.deepEqual(requests.at(-1), {path:"/api/apps/system/community/presence", body:{mode:"while_open"}});
    assert.deepEqual(await checked(), ["while_open"]);
    refuse = true; await frame.locator('[data-presence-mode="always"]').click();
    await frame.locator('[data-field="community-presence-status"]').waitFor({state:"visible"});
    assert.deepEqual(await checked(), ["while_open"], "refusal keeps the saved choice");
    refuse = false; mode = "refused"; frame = await open();
    await frame.waitForFunction(() => document.querySelector('[data-presence-mode="hidden"]').getAttribute("aria-checked") === "true");
    assert.deepEqual(await checked(), ["hidden"]);
    joined = false; mode = "always"; frame = await open();
    await frame.waitForFunction(() => document.querySelector('[data-presence-mode="always"]').getAttribute("aria-checked") === "true");
    assert.equal(await frame.locator('#community-presence button:enabled').count(), 0);
    configured = false; frame = await open();
    assert.equal(await frame.locator('#community-presence-row').isVisible(), false);
    configured = true; joined = true; unavailable = true; frame = await open();
    await frame.locator('[data-field="community-presence-status"]').waitFor({state:"visible"});
    assert.equal(await frame.locator('#community-presence-row').isVisible(), true);
    assert.equal(await frame.locator('#community-presence button:enabled').count(), 0);
    configured = false; const before = presenceReads; frame = await open();
    assert.equal(await frame.locator('#community-membership').isVisible(), false);
    assert.equal(presenceReads, before, "unconfigured Home leaves presence unread");
    assert.deepEqual(server.requestFailures, []);
  } finally { await browser.close(); await server.close(); }
});

test("System refreshes an active update each second and slows down when hidden", () => {
  const f = updateFixture();
  for (const phase of ["staging", "downloading", "verifying"]) {
    f.context.renderRuntimeUpdate({ ...f.offer, controller: { phase, completed_bytes: 250, total_bytes: 1000 } });
    assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 1000, phase);
  }
  f.context.document.hidden = true;
  f.context.scheduleRuntimeUpdateRefresh();
  assert.equal(f.timers.get(f.context.runtimeUpdateTimer).delay, 30000);
});

test("an update that Home did not answer for long can be asked about again", () => {
  const part = (name) => { const from = source.search(new RegExp(`(?:async )?function ${name}\\(`)); return source.slice(from, source.indexOf("\n}\n", from) + 3); };
  const status = { textContent: "", parts: [], append(...parts) { this.parts.push(...parts); } };
  let asked = 0;
  const context = vm.createContext({
    runtimeUpdateStatusNode: status, runtimeUpdate: null, backgroundSaveError: "", say: Object.assign((key) => key, { again: (words) => words }),
    document: { createElement: () => ({}) }, pollRuntimeUpdate: async () => { asked += 1; },
    runtimeUpdateFeedback: "nobody answers", runtimeUpdateSilent: "nobody answers", runtimeUpdateReconnects: 90,
  });
  vm.runInContext(`${part("offerRetry")}${part("showRuntimeUpdateStatus")}`, context);
  context.showRuntimeUpdateStatus("something else");
  assert.deepEqual(status.parts, [], "other words need no button");
  context.showRuntimeUpdateStatus("nobody answers");
  assert.equal(status.parts[1].textContent, "Retry");
  status.parts[1].onclick();
  assert.deepEqual([asked, context.runtimeUpdateFeedback, context.runtimeUpdateReconnects], [1, "", 0]);
  assert.equal(status.textContent, "Waiting for Home to report update progress. Reconnecting\u2026");
});
