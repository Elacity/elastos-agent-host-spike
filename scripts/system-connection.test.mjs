import assert from "node:assert/strict";
import test from "node:test";
import { bindConnection } from "../capsules/home/browser/settings/connection-section.js";

const MODULE = { bundle_cid: "bafy-one", name: "Quiet Line", publisher_did: "did:key:z6MkpublisherOfTheModule" };
const VIEW = { supported: true, in_use: null, chosen: null, restart_needed: false, problem: null, modules: [MODULE] };

function panel(view, showAddresses) {
  const choice = { options: [], replaceChildren(...options) { this.options = options; } };
  const save = {}, remove = {}, forget = {}, now = {}, problem = {}, warning = {}, pass = {}, status = {};
  const fields = { select: choice, "[data-connection=save]": save, "[data-connection=remove]": remove, "[data-connection=now]": now, "[data-connection=forget]": forget, "[data-connection=problem]": problem,
    "[data-connection=warning]": warning, "[data-connection=pass]": pass, "[role=status]": status };
  const section = { hidden: true, querySelector: (key) => fields[key] };
  const document = { querySelector: () => section, createElement: () => ({}) };
  const api = { view, posts: [], approvals: [] };
  const load = bindConnection(document, async (path, init) => {
    if (api.error) throw Object.assign(new Error(), api.error);
    if (path === "/api/apps/system/connection/remove") {
      const { bundle_cid } = JSON.parse(init.body);
      return { ...api.view, chosen: null, modules: api.view.modules.filter((entry) => entry.bundle_cid !== bundle_cid) };
    }
    if (path === "/api/apps/system/connection/addresses/forget") {
      return { ...api.view, addresses_unread: false, problem: "The list of addresses is empty now.", restart_needed: true };
    }
    assert.equal(path, "/api/apps/system/connection");
    if (init.method === "POST") {
      const change = JSON.parse(init.body);
      api.posts.push(change);
      api.view = { ...api.view, chosen: change.bundle_cid, restart_needed: change.bundle_cid !== view.chosen };
    }
    const answer = api.view;
    if (api.hold) await api.hold;
    return answer;
  }, (extra) => ({ ...extra }), async (operation, intent) => {
    api.approvals.push([operation, intent]);
    return "proof";
  }, undefined, showAddresses);
  return { document, section, choice, save, remove, forget, now, problem, warning, pass, status, api, load };
}

test("an early Save leaves the first connection read and the next choice intact", async () => {
  const { choice, save, api, load } = panel({ ...VIEW, chosen: MODULE.bundle_cid });
  const first = Promise.withResolvers();
  api.hold = first.promise;
  const loading = load();
  api.error = { status: 503 };
  await save.onclick();
  first.resolve();
  await loading;
  assert.equal(choice.value, MODULE.bundle_cid);
  assert.equal(save.disabled, true);
  assert.deepEqual(api.posts, []);

  api.error = null;
  choice.value = "";
  choice.onchange();
  assert.equal(save.disabled, false);
  await save.onclick();
  assert.equal(api.view.chosen, null);
  assert.equal(save.disabled, true);
});

test("Connection follows a background stop only while visible and keeps the unsaved choice", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tick = async () => {
    t.mock.timers.tick(4000);
    await new Promise((resolve) => setImmediate(resolve));
  };
  const running = { ...VIEW, chosen: MODULE.bundle_cid, in_use: MODULE.bundle_cid };
  const { document, section, choice, save, now, problem, status, api, load } = panel(running);
  section.isConnected = true;
  section.offsetParent = {};
  await load();
  choice.value = "";
  choice.onchange();
  const options = choice.options;
  await tick();
  assert.equal(choice.options, options, "an unchanged view leaves the selector in place");
  api.view = { ...running, in_use: null, problem: "Home stopped the module." };
  document.hidden = true;
  await tick();
  assert.match(now.textContent, /^Quiet Line/);
  document.hidden = false;
  await tick();
  assert.equal(now.textContent, "Not connected");
  assert.match(problem.textContent, /^Home stopped the module\./);
  assert.equal(choice.value, "");
  assert.equal(save.disabled, false);
  assert.deepEqual(api.posts, []);
  api.error = { status: 503 };
  await tick();
  assert.match(status.textContent, /could not look just now/);
  api.error = null;
  await tick();
  assert.equal(status.textContent, "");
  assert.equal(choice.value, "");
  section.offsetParent = null;
  api.view = running;
  await tick();
  assert.equal(now.textContent, "Not connected");
});

test("the owner chooses a module with the passkey and goes back without one", async () => {
  const { section, choice, save, now, warning, status, api, load } = panel(VIEW);
  await load();
  assert.equal(section.hidden, false);
  assert.equal(now.textContent, "Built-in connection");
  assert.deepEqual(choice.options.map((option) => option.textContent),
    ["Built-in connection", "Quiet Line (publisher z6MkpublisherOfT…)"]);
  assert.equal(save.disabled, true);
  assert.equal(warning.hidden, true);
  choice.value = MODULE.bundle_cid;
  choice.onchange();
  assert.equal(save.disabled, false);
  assert.equal(warning.hidden, false);
  await save.onclick();
  assert.deepEqual(api.approvals, [["system.connection.set", { bundle_cid: MODULE.bundle_cid }]]);
  assert.deepEqual(api.posts, [{ bundle_cid: MODULE.bundle_cid, step_up_token: "proof" }]);
  assert.equal(status.textContent, "Restart Home to use your choice.");
  assert.equal(now.textContent, "Built-in connection");
  choice.value = "";
  choice.onchange();
  await save.onclick();
  assert.equal(status.textContent, "");
  assert.equal(api.approvals.length, 1);
  assert.deepEqual(api.posts[1], { bundle_cid: null, step_up_token: "" });
});

test("a module that is not in use is named with its reason, and the way back is open", async () => {
  const view = { ...VIEW, chosen: "bafy-gone", problem: "The file changed.", modules: [] };
  const { choice, save, now, problem, api, load } = panel(view);
  await load();
  assert.equal(now.textContent, "Not connected");
  assert.equal(problem.hidden, false);
  assert.match(problem.textContent, /^The file changed\. .*choose the built-in connection and restart Home\.$/);
  assert.equal(choice.options[1].textContent, "A module that is no longer approved");
  choice.value = "";
  choice.onchange();
  assert.equal(save.disabled, false);
  await save.onclick();
  assert.equal(api.posts[0].bundle_cid, null);
  assert.doesNotMatch(problem.textContent, /choose the built-in/);
});

test("the pass of the module that is selected is told, and what Home does not know it does not say", async () => {
  const [held, gone, unknown] = [true, false, null].map((held, index) =>
    ({ ...MODULE, bundle_cid: `bafy-${index}`, pass: { held, block: held === null ? null : 7 } }));
  const { choice, pass, load } = panel({ ...VIEW, chosen: held.bundle_cid, modules: [MODULE, held, gone, unknown] });
  await load();
  assert.deepEqual([pass.hidden, pass.textContent], [false, "Its pass is in your wallet."]);
  for (const [cid, words] of [[gone.bundle_cid, "Its pass is not in your wallet."],
    [unknown.bundle_cid, "Home does not know whether its pass is in your wallet."], [MODULE.bundle_cid, ""], ["", ""]]) {
    choice.value = cid;
    choice.onchange();
    assert.deepEqual([pass.hidden, pass.textContent], [!words, words]);
  }
});

test("with two connections, the words about the first one promise no second one and do not say that Home is cut off", async () => {
  const view = { ...VIEW, chosen: "bafy-gone", problem: "The module was withdrawn, so Home stopped it.", several: true };
  const { problem, api, load } = panel(view);
  await load();
  const alone = `${view.problem} Your Home reaches nobody by this connection, and files need it.`;
  assert.equal(problem.textContent, `${alone} To replace it, choose the built-in connection and restart Home.`);
  api.view = { ...view, restart_needed: true };
  await load();
  assert.equal(problem.textContent, alone);
});

test("the owner removes a module, which needs no passkey", async () => {
  const { choice, remove, now, api, load } = panel({ ...VIEW, chosen: MODULE.bundle_cid, in_use: MODULE.bundle_cid });
  await load();
  assert.equal(remove.hidden, false);
  assert.match(now.textContent, /^Quiet Line/);
  await remove.onclick();
  assert.deepEqual(choice.options.map((option) => option.value), [""]);
  assert.equal(remove.hidden, true);
  assert.equal(api.approvals.length, 0);
});

test("the section stays away from people who may not choose, and shows Home's own refusal", async () => {
  const shown = panel(VIEW);
  shown.api.error = { status: 403, detail: "" };
  await shown.load();
  assert.equal(shown.section.hidden, true);
  shown.api.error = null;
  await shown.load();
  shown.choice.value = MODULE.bundle_cid;
  shown.api.error = { status: 409, detail: '{"error":"Approve this module in Inbox first."}' };
  await shown.save.onclick();
  assert.equal(shown.status.textContent, "Approve this module in Inbox first.");
  assert.equal(shown.save.disabled, false);
});

test("a program that cannot load modules offers none and says what the owner can do", async () => {
  const unsupported = "The ElastOS program on this computer cannot load connection modules. Run the installer again.";
  const { choice, status, load } = panel({ ...VIEW, supported: false, unsupported });
  await load();
  assert.equal(choice.options.length, 1);
  assert.equal(status.textContent, unsupported);
});

test("the module that comes with ElastOS says so, and it is chosen but not removed", async () => {
  const own = { bundle_cid: "release:direct-line", name: "Direct line", publisher_did: "" };
  const { choice, remove, warning, api, load } = panel({ ...VIEW, modules: [own, MODULE] });
  await load();
  assert.equal(choice.options[1].textContent, "Direct line (comes with ElastOS)");
  choice.value = own.bundle_cid;
  choice.onchange();
  assert.deepEqual([remove.hidden, warning.hidden], [true, false]);
  choice.value = MODULE.bundle_cid;
  choice.onchange();
  assert.equal(remove.hidden, false);
  assert.deepEqual(api.approvals, []);
});

test("a saved Direct line on static Linux keeps its name and offers only the way back", async () => {
  const unsupported = "This program cannot load connection modules.";
  const { choice, remove, save, status, load, api } = panel({
    ...VIEW, supported: false, unsupported, chosen: "release:direct-line", problem: unsupported,
  });
  await load();
  assert.deepEqual(choice.options.map((option) => option.textContent),
    ["Built-in connection", "Direct line (comes with ElastOS)"]);
  assert.equal(choice.value, "release:direct-line");
  assert.equal(remove.hidden, true);
  assert.equal(save.disabled, true);
  assert.equal(status.textContent, unsupported);
  choice.value = "";
  choice.onchange();
  assert.equal(save.disabled, false);
  await save.onclick();
  assert.equal(api.view.chosen, null);
  assert.deepEqual(choice.options.map((option) => option.value), [""]);
});

test("addresses that cannot be read have a way out, and only then", async () => {
  const usual = panel(VIEW);
  await usual.load();
  assert.equal(usual.forget.hidden, true);
  const { forget, problem, status, load } = panel({ ...VIEW, chosen: MODULE.bundle_cid, problem: "Home cannot read them.", addresses_unread: true });
  await load();
  assert.equal(forget.hidden, false);
  await forget.onclick();
  assert.equal(forget.hidden, true);
  assert.match(problem.textContent, /^The list of addresses is empty now\./);
  assert.equal(status.textContent, "Restart Home to use your choice.");
});

test("a look that fails keeps what is shown and says so", async () => {
  const { section, choice, now, status, api, load } = panel({ ...VIEW, chosen: MODULE.bundle_cid, in_use: MODULE.bundle_cid });
  await load();
  for (const error of [{}, { status: 500, detail: "" }, { status: 503, detail: "" }]) {
    api.error = error;
    await load();
    assert.equal(section.hidden, false);
    assert.match(now.textContent, /^Quiet Line/);
    assert.equal(choice.value, MODULE.bundle_cid);
    assert.match(status.textContent, /could not look just now/);
  }
  const first = panel(VIEW);
  first.api.error = {};
  await first.load();
  assert.equal(first.section.hidden, false, "a look that failed is not a no");
  assert.match(first.status.textContent, /could not look just now/);
});

test("a choice that is not saved yet stays, and an older list does not undo a saved one", async () => {
  const { choice, save, warning, status, api, load } = panel(VIEW);
  await load();
  choice.value = MODULE.bundle_cid;
  choice.onchange();
  await load();
  assert.deepEqual([choice.value, save.disabled, warning.hidden], [MODULE.bundle_cid, false, false]);
  let answer;
  api.hold = new Promise((resolve) => { answer = resolve; });
  const older = load();
  api.hold = null;
  await save.onclick();
  answer();
  await older;
  assert.deepEqual([choice.value, save.disabled, status.textContent], [MODULE.bundle_cid, true, "Restart Home to use your choice."]);
});

test("the instructions lead from System to the Connection selector on About", async () => {
  const { readFile } = await import("node:fs/promises");
  const read = (path) => readFile(new URL("../" + path, import.meta.url), "utf8");
  const doc = await read("docs/CONNECTION_MODULE.md");
  const system = await read("capsules/system/src/app.rs");
  const page = await read("capsules/home/browser/settings/index.html");
  const [, screen] = system.match(/Device => "(About this Home)"/);
  const [, about] = page.match(/data-say="system.about">([^<]+)/);
  assert.match(page.split('data-settings="about" aria-labelledby="device-title"')[1], /id="connection-choice"/);
  assert.ok(doc.includes(screen) && doc.includes("Choose the connection") && doc.includes(about + " → Connection"));
  assert.doesNotMatch(doc, /This Device/);
});

test("versions from one publisher have distinct names in the list and in use", async () => {
  const modules = ["1.0.0", "2.0.0", "2.0.0"].map((version, index) => ({
    ...MODULE, version, bundle_cid: "bafysharedprefix000000000" + index,
  }));
  const { choice, now, load } = panel({ ...VIEW, modules, in_use: modules[1].bundle_cid });
  await load();
  for (const [i, entry] of modules.entries()) {
    const item = choice.options[i + 1];
    assert.equal(item.value, entry.bundle_cid);
    assert.ok(item.textContent.includes(entry.version), item.textContent);
    assert.ok(item.textContent.includes(entry.bundle_cid.slice(-8)), item.textContent);
    assert.match(item.textContent, /publisher z6MkpublisherOfT/);
    assert.ok(!item.textContent.includes(entry.bundle_cid));
  }
  assert.equal(now.textContent, choice.options[2].textContent);
});

test("a saved retry keeps the failure visible and asks for one restart", async () => {
  const failed = { ...VIEW, chosen: MODULE.bundle_cid, problem: "Home could not open the connection." };
  const { choice, save, now, status, problem, load, api } = panel(failed);
  await load();
  assert.equal(choice.value, MODULE.bundle_cid);
  assert.equal(save.disabled, false);
  api.view = { ...failed, restart_needed: true };
  await load();
  assert.equal(status.textContent, "Restart Home to use your choice.");
  assert.equal(now.textContent, "Not connected");
  assert.ok(problem.textContent.startsWith(failed.problem));
  assert.equal(save.disabled, true);
  choice.value = "";
  choice.onchange();
  assert.equal(save.disabled, false);
});

test("a failed save identifies the confirmed restart choice and keeps the draft for retry", async () => {
  const { choice, save, now, status, load, api } = panel({ ...VIEW, chosen: MODULE.bundle_cid, restart_needed: true });
  await load();
  choice.value = "";
  choice.onchange();
  api.error = { status: 503 };
  await save.onclick();
  assert.equal(now.textContent, "Built-in connection");
  assert.match(status.textContent, /Home did not save the change\. Try again\./);
  assert.match(status.textContent, /After the next restart.*Quiet Line/);
  assert.equal(choice.value, "");
  assert.equal(save.disabled, false);
  api.error = null;
  await save.onclick();
  assert.equal(api.view.chosen, null);
  assert.equal(save.disabled, true);
  assert.doesNotMatch(status.textContent, /Quiet Line/);
});

test("a slow address list leaves the main connection refresh running", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const list = Promise.withResolvers();
  const { section, now, api, load } = panel({ ...VIEW, addresses: true }, () => list.promise);
  section.isConnected = true;
  section.offsetParent = {};
  const first = load();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(now.textContent, "Built-in connection");
  api.view = { ...api.view, in_use: MODULE.bundle_cid };
  t.mock.timers.tick(4000);
  await new Promise((resolve) => setImmediate(resolve));
  assert.match(now.textContent, /^Quiet Line/);
  list.resolve();
  await first;
});
