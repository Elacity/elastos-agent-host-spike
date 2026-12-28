import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { bindWebAccess } from "../capsules/system/browser/www-section.js";

const source = app => readFileSync(new URL(`../capsules/${app}/browser/${app}.js`, import.meta.url), "utf8");

function panel() {
  const enabled = { focus() { this.focused = true; } };
  const mode = {}, hosts = {}, save = {}, status = {};
  const fields = { "#www-enabled": enabled, select: mode, textarea: hosts, button: save, "[role=status]": status };
  const section = {
    hidden: true, querySelector: key => fields[key],
    scrollIntoView() { this.scrolled = true; },
  };
  const document = { querySelector: key => key === "#www" ? section : null, querySelectorAll: () => [] };
  const approvals = [], posts = [];
  const api = { reads: 0, policy: { enabled: true, allowed_hosts: null } };
  const load = bindWebAccess(document, async (path, init) => {
    assert.equal(path, "/api/apps/system/www-policy");
    assert.equal(init.headers["x-elastos-home-token"], "system");
    if (init.method === "POST") {
      posts.push(JSON.parse(init.body));
      if (api.saveError) throw Object.assign(new Error(), { status: api.saveError });
      return posts.at(-1);
    }
    api.reads++;
    if (api.readError) throw Object.assign(new Error(), { status: api.readError });
    return api.policy;
  }, extra => ({ ...extra, "x-elastos-home-token": "system" }), async (op, intent) => {
    approvals.push([op, intent]);
    return "proof";
  });
  return { document, section, enabled, mode, hosts, save, status, api, approvals, posts, load };
}

test("the owner confirms the switch and exact hosts, including empty and unrestricted lists", async () => {
  const { section, enabled, mode, hosts, save, status, approvals, posts, load } = panel();
  await load();
  assert.equal(section.hidden, false);
  assert.equal(enabled.checked, true);
  assert.equal(mode.value, "all");
  assert.equal(hosts.disabled, true);
  mode.value = "listed";
  mode.onchange();
  assert.equal(hosts.disabled, false);
  enabled.checked = false;
  hosts.value = " a.example, b.example\n c.example ";
  section.oninput();
  await load();
  await save.onclick();
  const intent = { enabled: false, allowed_hosts: ["a.example", "b.example", "c.example"] };
  assert.deepEqual(approvals, [["system.www.set", intent]]);
  assert.deepEqual(posts, [{ ...intent, shown: { enabled: true, allowed_hosts: null }, step_up_token: "proof" }]);
  assert.equal(hosts.value, intent.allowed_hosts.join("\n"));
  assert.equal(status.textContent, "Web access saved.");
  enabled.checked = true;
  hosts.value = "";
  await save.onclick();
  assert.deepEqual(posts[1].allowed_hosts, []);
  mode.value = "all";
  mode.onchange();
  await save.onclick();
  assert.deepEqual(posts[2], { enabled: true, allowed_hosts: null, shown: { enabled: true, allowed_hosts: [] }, step_up_token: "proof" });
});

test("a list that changed meanwhile is shown again and not written over", async () => {
  const { section, enabled, hosts, save, status, api, posts, load } = panel();
  api.policy = { enabled: true, allowed_hosts: ["a.example"] };
  await load();
  hosts.value = "a.example\nb.example";
  section.oninput();
  // Wallet allowed an address in the meantime.
  api.policy = { enabled: true, allowed_hosts: ["a.example", "wallet.example"] };
  api.saveError = 409;
  await save.onclick();
  assert.deepEqual(posts[0].shown, { enabled: true, allowed_hosts: ["a.example"] });
  assert.equal(section.hidden, false);
  assert.equal(enabled.checked, true);
  assert.equal(hosts.value, "a.example\nwallet.example");
  assert.match(status.textContent, /The list changed/);
  api.saveError = 0;
  hosts.value += "\nb.example";
  section.oninput();
  await save.onclick();
  assert.deepEqual(posts[1], { enabled: true, allowed_hosts: ["a.example", "wallet.example", "b.example"], shown: api.policy, step_up_token: "proof" });
  assert.equal(status.textContent, "Web access saved.");

  // A list that Home cannot read has nothing to compare: new settings replace it.
  api.readError = 503;
  await load();
  await save.onclick();
  assert.equal("shown" in posts[2], false);
});

test("Web access stays hidden for a non-admin and explains storage failures on read and save", async () => {
  const { section, enabled, hosts, save, status, api, load } = panel();
  api.readError = 403;
  await load(true);
  assert.equal(section.hidden, true);
  assert.equal(enabled.focused, undefined);
  api.readError = 503;
  await load();
  assert.equal(section.hidden, false);
  assert.equal(enabled.checked, false);
  assert.match(status.textContent, /cannot read/);
  hosts.value = "provider.example";
  section.oninput();
  api.saveError = 400;
  await save.onclick();
  assert.match(status.textContent, /exact host names/);
  api.saveError = 503;
  await save.onclick();
  assert.match(status.textContent, /storage/i);
  assert.equal(save.disabled, false);
  assert.equal(hosts.value, "provider.example");
  api.saveError = 0;
  await save.onclick();
  assert.equal(status.textContent, "Web access saved.");
});

test("Inbox renders the host refusal as information and Open System focuses the www switch", async () => {
  const nodes = new Map(), messages = [];
  const element = tag => ({
    tagName: tag.toUpperCase(), children: [], dataset: {}, classList: { add() {}, remove() {}, toggle() {} },
    setAttribute() {}, addEventListener(type, fn) { this[type] = fn; },
    replaceChildren(...items) { this.children = items; },
    append(...items) { this.children.push(...items); }, appendChild(item) { this.append(item); },
  });
  const node = id => {
    if (!nodes.has(id)) nodes.set(id, element("div"));
    return nodes.get(id);
  };
  const top = { postMessage: (data, origin) => messages.push([structuredClone(data), origin]) };
  const location = { search: "?home_origin=https://home.example", hash: "#home_token=inbox" };
  const body = "The host provider.example is not allowed. Open System > Models > Web access.";
  const entry = { id: "refusal", kind: "carrier_www_refusal", source_app: "system", read: true,
    severity: "info", title: "Web access refused", body };
  // The page loads the shared sheet helper before Inbox.
  const sheet = readFileSync(new URL("../capsules/inbox/browser/yes-no-sheet.js", import.meta.url), "utf8");
  await vm.runInNewContext(sheet + "\n" + source("inbox") + "\nstate.refreshInFlight", {
    URLSearchParams, AbortController, window: { location, parent: top, top, addEventListener() {}, setInterval() {} },
    document: { documentElement: { dataset: {} }, getElementById: node, createElement: element,
      querySelectorAll: () => [], addEventListener() {} },
    fetch: async () => ({ ok: true, json: async () => ({ notifications: { entries: [entry] } }) }),
  });
  assert.equal(node("pending-count").textContent, "0");
  const detail = node("entry-detail").children;
  assert.equal(detail.find(el => el.tagName === "P").textContent, body);
  const actions = detail.find(el => el.className === "entry-actions").children;
  assert.deepEqual(actions.map(el => el.textContent), ["Open System"]);
  actions[0].click();
  const [request, origin] = messages.at(-1);
  assert.equal(origin, "https://home.example");
  assert.deepEqual(request, { type: "home:open-target", target: "system", homeToken: "inbox",
    query: { settings: "models", focus: "www" } });

  const system = source("system");
  const handlers = ["configureHomeRecoverySave", "activateSettingsTab", "normalizedRequestedSettingsTab",
    "readText", "hasExactKeys"].map(name => system.match(new RegExp(`^function ${name}\\([\\s\\S]*?^}`, "m"))[0]);
  const { document, section, enabled, load, api } = panel();
  const parent = { postMessage() {} }, events = {};
  const page = vm.createContext({
    settingsTypedLast: true, document, window: { parent, top, addEventListener(type, fn) { events[type] = fn; } },
    frameHomeToken: "system", apiHomeToken: "system", initialRecoveryState: Promise.resolve(),
    recoveryDocumentNonce: "nonce", ALLOWED_SETTINGS_TABS: new Set(["models"]),
    models: { setVisible() {} }, syncSearchHit() {}, loadWebAccess: load, showChainNetworks() {},
  });
  vm.runInContext(handlers.join("\n") + "\nconfigureHomeRecoverySave()", page);
  await events.message({ source: parent, origin: "null", data: { type: "elastos.system.window.request/v1",
    homeToken: "system", requestId: "open", documentNonce: "nonce", sequence: 1,
    action: "navigate", query: request.query } });
  assert.equal(page.settingsTypedLast, false, "a section that Home was asked for is the person's choice");
  assert.equal(section.scrolled, true);
  assert.equal(enabled.focused, true);
  assert.equal(section.hidden, false);
  assert.equal(api.reads, 1);

  // Assistant's Manage models action reuses the same window without Inbox focus.
  await events.message({ source: parent, origin: "null", data: { type: "elastos.system.window.request/v1",
    homeToken: "system", requestId: "models", documentNonce: "nonce", sequence: 2,
    action: "navigate", query: { settings: "models" } } });
  assert.equal(section.hidden, true);
  assert.equal(api.reads, 1, "ordinary Models navigation leaves the policy unread");
});
