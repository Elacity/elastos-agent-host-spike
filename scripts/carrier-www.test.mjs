import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { bindWebAccess } from "../capsules/home/browser/settings/www-section.js";
import { spoken } from "./words.mjs";
import { pageFolder } from "./lib/app-page-folder.mjs";

const source = app => spoken(readFileSync(new URL(`../${pageFolder(app)}/${app}.js`, import.meta.url), "utf8"));

function panel() {
  const enabled = { focus() { this.focused = true; } };
  const mode = {}, hosts = {}, save = {}, status = {};
  const fields = { "#www-enabled": enabled, select: mode, textarea: hosts, button: save, "[role=status]": status };
  const section = Object.assign(new EventTarget(), {
    hidden: true, querySelector: key => fields[key],
    scrollIntoView() { this.scrolled = true; },
  });
  const document = { querySelector: key => key === "#www" ? section : null, querySelectorAll: () => [] };
  const approvals = [], posts = [];
  const api = { reads: 0, policy: { enabled: true, allowed_hosts: null } };
  const load = bindWebAccess(document, async (path, init) => {
    assert.equal(path, "/api/apps/system/www-policy");
    assert.equal(init.headers["x-elastos-home-token"], "system");
    if (init.method === "POST") {
      posts.push(JSON.parse(init.body));
      if (api.pendingPost) return api.pendingPost;
      if (api.saveError) throw Object.assign(new Error(), { status: api.saveError });
      return { ...posts.at(-1), ...api.saveResult };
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

test("System distinguishes a saved setting from a skipped publisher update", async () => {
  const { api, save, status, load, enabled, posts } = panel();
  await load();
  api.saveResult = { publisher_list_skipped: true };
  await save.onclick();
  assert.equal(status.textContent, "Web access saved. Home could not update the publisher list. Try saving again.");
  assert.equal(enabled.checked, true);
  assert.equal(save.disabled, false);
  api.saveResult = {};
  await save.onclick();
  assert.deepEqual(posts[1].shown, api.policy);
  assert.equal(status.textContent, "Web access saved.");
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

test("a conflict restores the saved list even if it changed back during the read", async () => {
  const { api, section, hosts, save, status, load } = panel();
  api.policy = { enabled: true, allowed_hosts: ["old.example"] };
  await load();
  hosts.value = "unsaved.example";
  section.oninput();
  api.saveError = 409;
  await save.onclick();
  assert.match(status.textContent, /The list changed/);
  assert.equal(hosts.value, "old.example");
  api.policy = { enabled: true, allowed_hosts: ["later.example"] };
  await load();
  assert.equal(hosts.value, "later.example");
  assert.equal(status.textContent, "");
});

test("a 409 after the owner hides Web access leaves it closed until the next open", async () => {
  const { api, section, hosts, save, status, posts, load } = panel();
  api.policy = { enabled: true, allowed_hosts: ["old.example"] };
  await load();
  hosts.value = "draft.example";
  section.oninput();
  const pending = Promise.withResolvers();
  api.pendingPost = pending.promise;
  api.policy = { enabled: true, allowed_hosts: ["current.example"] };
  const saving = save.onclick();
  await new Promise(setImmediate);
  assert.equal(posts.length, 1);
  assert.equal(save.disabled, true);
  section.hidden = true;
  pending.reject(Object.assign(new Error(), { status: 409 }));
  await saving;
  assert.equal(section.hidden, true);
  assert.equal(api.reads, 1);
  assert.equal(hosts.value, "draft.example");
  assert.equal(save.disabled, false);
  assert.equal(status.textContent, "");
  await load(true);
  assert.equal(section.hidden, false);
  assert.equal(hosts.value, "current.example");
  assert.equal(status.textContent, "");
});

for (const hidden of [false, true]) {
  test(hidden ? "reopening before the conflict read finishes clears the warning"
    : "clicking Web access twice during the conflict read keeps the warning", async () => {
    const { api, section, hosts, save, status, load } = panel();
    await load();
    const pending = Promise.withResolvers();
    api.policy = pending.promise;
    api.saveError = 409;
    const saving = save.onclick();
    await new Promise(setImmediate);
    assert.equal(api.reads, 2);
    if (hidden) section.hidden = true;
    const opening = load(true);
    api.policy = { enabled: true, allowed_hosts: ["current.example"] };
    await load(true);
    pending.resolve({ enabled: true, allowed_hosts: ["stale.example"] });
    await Promise.all([saving, opening]);
    assert.equal(section.hidden, false);
    assert.equal(hosts.value, "current.example");
    if (hidden) assert.equal(status.textContent, "");
    else assert.match(status.textContent, /The list changed/);
  });
}

test("reopening Web access after hiding a pending conflict read starts without a warning", async () => {
  const { api, section, hosts, save, status, load } = panel();
  await load();
  const pending = Promise.withResolvers();
  api.policy = pending.promise;
  api.saveError = 409;
  const saving = save.onclick();
  await new Promise(setImmediate);
  assert.equal(api.reads, 2);
  assert.equal(status.textContent, "Loading…");
  section.hidden = true;
  pending.resolve({ enabled: true, allowed_hosts: ["stale.example"] });
  await saving;
  assert.equal(section.hidden, true);
  api.policy = { enabled: true, allowed_hosts: ["current.example"] };
  await load(true);
  assert.equal(section.hidden, false);
  assert.equal(hosts.value, "current.example");
  assert.equal(status.textContent, "");
});

for (const code of [503, 403]) {
  test(`a failed conflict read (${code}) leaves no warning on the next successful read`, async () => {
    const { api, section, hosts, save, status, load } = panel();
    await load();
    api.saveError = 409;
    api.readError = code;
    await save.onclick();
    assert.equal(section.hidden, code !== 503);
    if (code === 503) assert.match(status.textContent, /cannot read/);
    api.readError = 0;
    api.policy = { enabled: true, allowed_hosts: ["current.example"] };
    await load(section.hidden);
    assert.equal(section.hidden, false);
    assert.equal(hosts.value, "current.example");
    assert.equal(status.textContent, "");
  });
}

for (const host of ["old.example", "new.example"]) {
  test(`a web access change during conflict recovery restores ${host} and explains why`, async () => {
    const { api, section, hosts, save, status, load } = panel();
    api.policy = { enabled: true, allowed_hosts: ["old.example"] };
    await load();
    hosts.value = "unsaved.example";
    section.oninput();
    const pending = Promise.withResolvers();
    api.policy = pending.promise;
    api.saveError = 409;
    const saving = save.onclick();
    await new Promise(setImmediate);
    assert.equal(api.reads, 2);
    assert.doesNotMatch(status.textContent, /passkey/i);
    api.policy = { enabled: true, allowed_hosts: [host] };
    await load(); // web-access.changed while the conflict read is pending
    pending.resolve({ enabled: true, allowed_hosts: ["stale.example"] });
    await saving;
    assert.equal(hosts.value, host);
    assert.match(status.textContent, /The list changed/);
  });
}

test("a second edit during conflict recovery still names the last list the owner saw", async () => {
  const { api, section, hosts, save, posts, status, load } = panel();
  const shown = { enabled: true, allowed_hosts: ["old.example"] };
  api.policy = shown;
  await load();
  hosts.value = "first.example";
  section.oninput();
  const pending = Promise.withResolvers();
  api.policy = pending.promise;
  api.saveError = 409;
  const first = save.onclick();
  await new Promise(setImmediate);
  assert.equal(api.reads, 2);
  hosts.value = "second.example";
  section.oninput();
  api.saveError = 0;
  await save.onclick();
  pending.resolve(shown);
  await first;
  assert.deepEqual(posts[1].shown, shown);
  assert.equal(hosts.value, "second.example");
  assert.equal(status.textContent, "Web access saved.");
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
  const sheet = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/inbox/browser/yes-no-sheet.js", import.meta.url), "utf8"));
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
    models: { setVisible() {} }, agents: null, syncSearchHit() {}, loadWebAccess: load, showChainNetworks() {},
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
